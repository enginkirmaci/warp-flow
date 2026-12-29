use super::*;

use std::fs;
use std::path::{Path, PathBuf};

use crate::graph::Workflow;
use crate::harness::{FakeHarness, Scripted};
use crate::test_support::TempDir;
use crate::worktree::Repo;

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

use crate::run::merge::tests::CommittingHarness;
use crate::run::merge::tests::MERGE_WORKFLOW;
use crate::run::merge::tests::issue_in;
use crate::run::merge::tests::repository;
use crate::run::merge::tests::run_git;
use crate::run::state::tests::two_gate_resume;
use crate::run::state::tests::two_gate_runner;

#[test]
fn a_gate_failure_writes_the_findings_the_target_reads() {
    // A gate's tail used to be dropped when its edge sent the work back:
    // `code` restarted with no idea which check had failed.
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

[[step]]
id = "test"
kind = "gate"
command = "echo boom >&2; exit 1"
cwd = "."
timeout_secs = 5
depends_on = ["code"]
edges = [{ to = "code", when = "gate_failed", max = 2 }]
"#,
    );
    let mut harness = FakeHarness::new();
    for _ in 0..3 {
        harness.script(
            "code",
            Scripted::Done {
                files: Vec::new(),
                text: "coded".to_owned(),
            },
        );
    }
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = dir.path().to_path_buf();
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let calls = runner.harness().calls();
    assert_eq!(calls.len(), 3, "one code session per gate round");
    assert!(
        calls[1].prompt.contains("repairs/01.md"),
        "the second code session is told where the gate's findings are: {}",
        calls[1].prompt
    );
    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
    assert!(repair.contains("boom"), "{repair}");
    assert!(
        calls[2].prompt.contains("repairs/02.md"),
        "each round names its own findings: {}",
        calls[2].prompt
    );
}

#[test]
fn a_gate_that_passes_may_send_the_work_on_its_gate_passed_edge() {
    // The other half of the exit code was validated but never fired: a
    // green gate could not route. `gate_passed` now reads the zero exit.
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

[[step]]
id = "test"
kind = "gate"
command = "exit 0"
cwd = "."
timeout_secs = 5
depends_on = ["code"]
edges = [{ to = "code", when = "gate_passed", max = 1, on_exhausted = "continue" }]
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
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = dir.path().to_path_buf();
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    assert_eq!(
        run_rows(&issue, &["code", "test"]),
        vec![
            "code - 1 done",
            "test - 1 sent-back:code:gate_passed",
            "code - 2 done",
            "test - 2 passed",
        ],
        "the pass is a row, then the budget is spent and `continue` keeps the gate's \
             own outcome: {}",
        run_md(&issue).body
    );
}

#[test]
fn a_ready_verdict_may_still_complete_when_its_edge_is_spent_with_continue() {
    // A success trigger is the other half of D1: `verdict_ready` spent with
    // `continue` still lets the step finish as the success it is.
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

[[step]]
id = "review"
kind = "harness"
skill = "review"
produces = "review.md"
depends_on = ["code"]
edges = [{ to = "code", when = "verdict_ready", max = 1, on_exhausted = "continue" }]
"#,
    );
    let mut harness = FakeHarness::new();
    for _ in 0..2 {
        harness.script("code", done("coded"));
    }
    for _ in 0..2 {
        harness.script(
            "review",
            writes(&issue, "review.md", verdict_document("ready")),
        );
    }
    let mut runner = rework_runner(workflow, &issue, harness);

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    assert_eq!(
        run_rows(&issue, &["code", "review"]),
        vec![
            "code - 1 done",
            "review - 1 sent-back:code:verdict_ready",
            "code - 2 done",
            "review - 2 done",
        ]
    );
}

#[test]
fn a_stalled_run_names_every_unresolved_task_and_its_status() {
    // The join waits for every task to be resolved. A plan may leave
    // `needs-info` or `needs-triage` behind, and the run cannot finish them by
    // itself: the sentence a person reads names all of them, with the
    // status that says why each one is still open.
    let dir = TempDir::new();
    let issue = issue(&dir);
    fs::write(
        issue.join("issues/01-first.md"),
        task_text(1, "First task", "needs-info"),
    )
    .expect("first task");
    fs::write(
        issue.join("issues/02-second.md"),
        task_text(2, "Second task", "needs-triage"),
    )
    .expect("second task");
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
"#,
    );
    let mut harness = FakeHarness::new();
    harness.script("analyze", writes(&issue, "spec.md", "# Plan\n".to_owned()));
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let document = run_md(&issue);
    let note = document
        .body
        .lines()
        .find_map(|line| line.trim().strip_prefix("**Run stopped:**"))
        .expect("the blocked run carries its sentence");
    assert!(note.contains("01 `First task` (needs-info)"), "{note}");
    assert!(note.contains("02 `Second task` (needs-triage)"), "{note}");
}

#[test]
fn a_retry_resets_the_edge_window() {
    // The run blocked after spending its edge budget. A person's retry
    // opens a new attempt window, and the edge rounds belong to it too:
    // The run blocked after spending its edge budget. A person's retry
    // opens a new attempt window, and the edge rounds belong to it too:
    // the first gate failure after the retry must be able to send the work
    // back once more.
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

[[step]]
id = "test"
kind = "gate"
command = "false"
cwd = "."
timeout_secs = 5
depends_on = ["code"]
edges = [{ to = "code", when = "gate_failed", max = 1 }]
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
| code | - | 1 | done | 2026-11-23T10:00:01Z |
| test | - | 1 | failed | 2026-11-23T10:00:02Z |
| test | - | 1 | sent-back:code:gate_failed | 2026-11-23T10:00:03Z |
"#,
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
    harness.script(
        "code",
        Scripted::Done {
            files: Vec::new(),
            text: "coded again".to_owned(),
        },
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = dir.path().to_path_buf();
    config.log = Box::new(MemoryLog::new());
    // a person pressed Retry: the resume that reopens the attempt and edge
    // windows alike
    config.resume = ResumeReason::Retry;
    let mut runner = Runner::resume(config).expect("resume");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let document = run_md(&issue);
    assert_eq!(
        document.body.matches("sent-back:code:gate_failed").count(),
        2,
        "the retry opened a new edge window: {}",
        document.body
    );
}

/// A control that hands out scripted signals, then keeps going.
pub(crate) struct ScriptedControl {
    signals: std::collections::VecDeque<Signal>,
}

impl ScriptedControl {
    pub(crate) fn new(signals: impl IntoIterator<Item = Signal>) -> Self {
        Self {
            signals: signals.into_iter().collect(),
        }
    }
}

impl Control for ScriptedControl {
    fn check(&mut self) -> Signal {
        self.signals.pop_front().unwrap_or(Signal::Continue)
    }
}

/// Two sequential gate steps that both pass, so a run that is not
/// interrupted finishes.
pub(crate) const TWO_GATES: &str = r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "first"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 5

[[step]]
id = "second"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 5
depends_on = ["first"]
"#;

#[test]
fn a_pause_stops_before_the_next_step_and_is_recorded() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let mut runner = two_gate_runner(
        &issue,
        Box::new(ScriptedControl::new([Signal::Continue, Signal::Pause])),
    );

    assert_eq!(runner.run().expect("run"), RunStatus::Paused);
    assert_eq!(runner.status(), RunStatus::Paused);

    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("paused"));
    assert!(
        document.body.contains("| first | - | 1 | passed |"),
        "the step before the boundary ran: {}",
        document.body
    );
    assert!(
        !document.body.contains("| second |"),
        "the step after the boundary did not run: {}",
        document.body
    );
    assert!(
        !document.body.contains("Run stopped:"),
        "a pause is a status, not a stop note: {}",
        document.body
    );
    let log = runner.harness().calls();
    assert!(log.is_empty(), "gate steps open no harness session");
    assert!(
        !issue.join("questions").exists() && !issue.join("repairs").exists(),
        "a pause writes nothing but the status"
    );
}

#[test]
fn a_pause_logs_the_step_it_stopped_before() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(TWO_GATES);
    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.control = Box::new(ScriptedControl::new([Signal::Continue, Signal::Pause]));
    let log = MemoryLog::new();
    config.log = Box::new(log.clone());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Paused);
    assert!(
        log.lines()
            .iter()
            .any(|line| line == "run paused at second"),
        "{:?}",
        log.lines()
    );
}

#[test]
fn an_abandon_stops_the_run_and_is_recorded() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let log = MemoryLog::new();
    let workflow = workflow(TWO_GATES);
    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.control = Box::new(ScriptedControl::new([Signal::Abandon]));
    config.log = Box::new(log.clone());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Abandoned);
    assert_eq!(runner.status(), RunStatus::Abandoned);

    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("abandoned"));
    assert!(
        !document.body.contains("| first |") && !document.body.contains("| second |"),
        "no step ran: {}",
        document.body
    );
    assert!(
        !issue.join("questions").exists() && !issue.join("repairs").exists(),
        "an abandon writes nothing but the status"
    );
    assert!(
        log.lines()
            .iter()
            .any(|line| line == "run abandoned at first"),
        "{:?}",
        log.lines()
    );
}

#[test]
fn a_paused_run_resumes_like_one_waiting_on_a_question() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let mut runner = two_gate_runner(
        &issue,
        Box::new(ScriptedControl::new([Signal::Continue, Signal::Pause])),
    );
    assert_eq!(runner.run().expect("run"), RunStatus::Paused);
    // the record's own start time, not the runner's construction: the two
    // can straddle a second boundary, and what the resume must preserve is
    // what `run.md` said
    let started = run_md(&issue)
        .front
        .get("started")
        .map(str::to_owned)
        .expect("the pause recorded a start time");

    drop(runner);
    let mut resumed = two_gate_resume(&issue, Box::new(KeepGoing));
    assert_eq!(resumed.run().expect("resumed run"), RunStatus::Done);

    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("done"));
    assert_eq!(
        document.front.get("started"),
        Some(started.as_str()),
        "the original start time survives the resume"
    );
    assert_eq!(
        document.body.matches("| first | - |").count(),
        1,
        "the step before the pause was not run again: {}",
        document.body
    );
    assert!(
        document.body.contains("| second | - | 1 | passed |"),
        "{}",
        document.body
    );
    assert_eq!(
        resumed.harness().calls().len(),
        0,
        "gate steps open no harness session"
    );
}

#[test]
fn a_disabled_step_is_never_called() {
    // `off` sits between `analyze` and `code` and is switched off: it is
    // not dispatched, and it does not hold `code` back either.
    let dir = TempDir::new();
    let issue = issue(&dir);
    let mut harness = FakeHarness::new();
    harness.script(
        "analyze",
        Scripted::Done {
            files: Vec::new(),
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
id = "off"
kind = "harness"
skill = "code"
enabled = false
depends_on = ["analyze"]

[[step]]
id = "code"
kind = "harness"
skill = "code"
depends_on = ["off"]
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = dir.path().to_path_buf();
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    let called: Vec<String> = runner
        .harness()
        .calls()
        .iter()
        .map(|call| call.step.id.clone())
        .collect();
    assert_eq!(
        called,
        vec!["analyze".to_owned(), "code".to_owned()],
        "a disabled step is never handed to a harness"
    );
    let document = run_md(&issue);
    assert_eq!(
        document.body.matches("| off |").count(),
        1,
        "the only row for a disabled step is its skipped row: {}",
        document.body
    );
    assert!(
        !document.body.contains("| off | - | 1 |"),
        "{}",
        document.body
    );
}

#[test]
fn a_disabled_steps_dependent_waits_on_what_the_disabled_step_waited_for() {
    // `code` depends only on `off`, which is disabled and depended on
    // `prepare`. Waiting for `off` would wait forever, so `code` waits for
    // what `off` waited for: it runs, and only after `prepare`.
    let dir = TempDir::new();
    let issue = issue(&dir);
    let mut harness = FakeHarness::new();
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
id = "prepare"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 5

[[step]]
id = "off"
kind = "harness"
skill = "code"
enabled = false
depends_on = ["prepare"]

[[step]]
id = "code"
kind = "harness"
skill = "code"
depends_on = ["off"]
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = dir.path().to_path_buf();
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    let calls = runner.harness().calls();
    assert_eq!(
        calls.len(),
        1,
        "only the dependent opened a session: {:?}",
        calls.iter().map(|call| &call.step.id).collect::<Vec<_>>()
    );
    assert_eq!(calls[0].step.id, "code");
    let document = run_md(&issue);
    let prepare = document
        .body
        .find("| prepare | - | 1 | passed |")
        .expect("the gate ran");
    let code = document
        .body
        .find("| code | - | 1 | done |")
        .expect("the dependent ran");
    assert!(
        prepare < code,
        "the dependent inherits the disabled step's dependencies: {}",
        document.body
    );
}

#[test]
fn a_disabled_merge_step_does_not_merge() {
    // The task's branch has a commit to land, and the merge step that would
    // land it is switched off: nothing may merge, and the run still ends
    // rather than waiting for a step that will never run.
    let dir = TempDir::new();
    let root = repository(&dir);
    let issue = issue_in(&root);
    let mut graph = Workflow::parse(MERGE_WORKFLOW).expect("workflow parses");
    // `CommittingHarness` writes the task's file and no plan artifact; this
    // test is about the disabled merge, so the plan step declares no artifact.
    if let Some(analyze) = graph.steps.iter_mut().find(|step| step.id == "analyze") {
        analyze.produces = None;
    }
    let merge = graph
        .steps
        .iter_mut()
        .find(|step| step.kind == StepKind::Merge)
        .expect("the workflow names a merge step");
    merge.enabled = false;
    graph
        .validate()
        .expect("a disabled merge step still validates");

    let mut config = RunnerConfig::new(&issue, graph, CommittingHarness::default());
    config.workdir = root.clone();
    config.repo = Some(Repo::open(&root).expect("repo opens"));
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    let document = run_md(&issue);
    assert!(
        document.body.contains("| merge | - | 0 | skipped |"),
        "{}",
        document.body
    );
    assert!(
        !document.body.contains("| merge | 01 |"),
        "a disabled merge step does not merge: {}",
        document.body
    );
    assert_eq!(
        run_git(&root, &["log", "--merges", "--format=%s", "main"]),
        "",
        "no merge commit was made"
    );
    assert!(!root.join("feature.txt").exists(), "nothing landed on main");
    assert_eq!(
        Issue::open(&issue)
            .expect("issue reopens")
            .task(1)
            .expect("task 1")
            .status,
        Status::ReadyForAgent,
        "only a merge step resolves a task"
    );
}

#[test]
fn a_disabled_question_step_does_not_ask() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let mut harness = FakeHarness::new();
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
id = "ask"
kind = "question"
enabled = false

[[step]]
id = "code"
kind = "harness"
skill = "code"
depends_on = ["ask"]
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = dir.path().to_path_buf();
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    assert!(
        !issue.join("questions").exists(),
        "a disabled question step asks nothing"
    );
    let called: Vec<String> = runner
        .harness()
        .calls()
        .iter()
        .map(|call| call.step.id.clone())
        .collect();
    assert_eq!(called, vec!["code".to_owned()]);
    assert!(
        run_md(&issue).body.contains("| ask | - | 0 | skipped |"),
        "{}",
        run_md(&issue).body
    );
}

#[test]
fn a_fresh_run_records_a_disabled_step_as_skipped_once() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let graph = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"

[[step]]
id = "off"
kind = "harness"
skill = "code"
enabled = false
depends_on = ["analyze"]

[[step]]
id = "code"
kind = "harness"
skill = "code"
depends_on = ["off"]
"#,
    );
    let mut harness = FakeHarness::new();
    harness.script(
        "analyze",
        Scripted::Done {
            files: Vec::new(),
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
    let mut config = RunnerConfig::new(&issue, graph.clone(), harness);
    config.workdir = dir.path().to_path_buf();
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    let document = run_md(&issue);
    let skipped = document
        .body
        .find("| off | - | 0 | skipped |")
        .expect("a disabled step is recorded as skipped");
    let analyze = document
        .body
        .find("| analyze | - | 1 | done |")
        .expect("the first step ran");
    assert!(
        skipped < analyze,
        "the skipped rows are written before the first step runs: {}",
        document.body
    );
    assert_eq!(document.body.matches("| off |").count(), 1);

    // A resume replays `run.md`: the row is kept, and not written again.
    drop(runner);
    let mut resumed =
        Runner::resume(RunnerConfig::new(&issue, graph, FakeHarness::new())).expect("resume");
    assert_eq!(resumed.run().expect("resumed run"), RunStatus::Done);
    let document = run_md(&issue);
    assert_eq!(
        document.body.matches("| off |").count(),
        1,
        "a skipped row is not appended again on resume: {}",
        document.body
    );
    assert!(
        resumed.harness().calls().is_empty(),
        "a skipped row must not resurrect a disabled step into the work list"
    );
}

/// A `code` step and a `review` that may send it back.
///
/// `budget` is the edge's `max`; `None` leaves the file without one, so the
/// graph's default of one round applies. With `per_task`, both steps and
/// the review artifact are per task; `code` writes no artifact of its own.
fn rework_workflow(budget: Option<u32>, per_task: bool) -> Workflow {
    let budget = budget
        .map(|max| format!(", max = {max}"))
        .unwrap_or_default();
    let per_task = if per_task { "per_task = true\n" } else { "" };
    workflow(&format!(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
{per_task}
[[step]]
id = "review"
kind = "harness"
skill = "review"
produces = "review.md"
depends_on = ["code"]
edges = [{{ to = "code", when = "verdict_changes"{budget} }}]
{per_task}"#
    ))
}

/// A review artifact with a verdict in its front matter.
fn verdict_document(verdict: &str) -> String {
    format!("---\nverdict: {verdict}\n---\n\n# Review\n\nOne finding.\n")
}

/// A scripted `done` that writes no file.
fn done(text: &str) -> Scripted {
    Scripted::Done {
        files: Vec::new(),
        text: text.to_owned(),
    }
}

/// A scripted `analyze` that writes the plan artifact it declares.
fn planned(issue: &Path) -> Scripted {
    writes(issue, "spec.md", "# Plan\n".to_owned())
}

/// A scripted `done` that writes `contents` into the issue folder.
pub(crate) fn writes(issue: &Path, name: &str, contents: String) -> Scripted {
    Scripted::Done {
        files: vec![(issue.join(name), contents)],
        text: "written".to_owned(),
    }
}

/// A runner over a rework workflow with `max_attempts`, logging in memory.
fn rework_runner_with(
    workflow: Workflow,
    issue: &Path,
    harness: FakeHarness,
    max_attempts: u32,
) -> Runner<FakeHarness> {
    let mut config = RunnerConfig::new(issue, workflow, harness);
    config.max_attempts = max_attempts;
    config.log = Box::new(MemoryLog::new());
    Runner::new(config).expect("runner")
}

/// A runner over a rework workflow with the default attempt budget.
fn rework_runner(workflow: Workflow, issue: &Path, harness: FakeHarness) -> Runner<FakeHarness> {
    rework_runner_with(workflow, issue, harness, DEFAULT_MAX_ATTEMPTS)
}

/// The log rows for `ids`, as `step task attempt outcome`, in file order.
fn run_rows(issue: &Path, ids: &[&str]) -> Vec<String> {
    run_md(issue)
        .body
        .lines()
        .filter(|line| line.starts_with('|'))
        .map(|line| line.split('|').map(str::trim).collect::<Vec<_>>())
        .filter(|cells| cells.len() == 7 && ids.contains(&cells[1]))
        .map(|cells| format!("{} {} {} {}", cells[1], cells[2], cells[3], cells[4]))
        .collect()
}

#[test]
fn a_changes_verdict_sends_the_work_back_and_code_runs_again() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let mut harness = FakeHarness::new();
    harness.script("code", done("coded"));
    harness.script(
        "review",
        writes(&issue, "review.md", verdict_document("changes")),
    );
    harness.script("code", done("coded again"));
    harness.script(
        "review",
        writes(&issue, "review.md", verdict_document("ready")),
    );
    let mut runner = rework_runner(rework_workflow(None, false), &issue, harness);

    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    assert_eq!(
        run_rows(&issue, &["code", "review"]),
        vec![
            "code - 1 done",
            "review - 1 sent-back:code:verdict_changes",
            "code - 2 done",
            "review - 2 done"
        ],
        "`changes` is a row, not a done: the run walks back to code, and review's \
             attempt number is not charged"
    );
}

#[test]
fn a_rework_round_is_not_charged_to_the_reworking_steps_attempts() {
    // Two returns, then a blocked attempt. Had the rounds spent `review`'s
    // attempts, that block would be its third and last; it is attempt 1 of
    // 3, so the run repairs it and retries.
    let dir = TempDir::new();
    let issue = issue(&dir);
    let mut harness = FakeHarness::new();
    for _ in 0..3 {
        harness.script("code", done("coded"));
    }
    for _ in 0..2 {
        harness.script(
            "review",
            writes(&issue, "review.md", verdict_document("changes")),
        );
    }
    harness.script(
        "review",
        Scripted::Blocked {
            reason: "the branch does not build".to_owned(),
        },
    );
    harness.script(
        "review",
        writes(&issue, "review.md", verdict_document("ready")),
    );
    let mut runner = rework_runner(rework_workflow(Some(2), false), &issue, harness);

    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    let repair = Document::read(issue.join("repairs/01.md")).expect("repair parses");
    assert_eq!(repair.front.get("step"), Some("review"));
    assert_eq!(
        repair.front.get("attempt"),
        Some("1"),
        "two rounds later the step still has its whole attempt budget"
    );
    assert_eq!(repair.front.get("of"), Some("3"));
    assert_eq!(
        run_rows(&issue, &["code", "review"]),
        vec![
            "code - 1 done",
            "review - 1 sent-back:code:verdict_changes",
            "code - 2 done",
            "review - 2 sent-back:code:verdict_changes",
            "code - 3 done",
            "review - 3 blocked",
            "review - 4 done"
        ]
    );
}

#[test]
fn an_approved_question_is_consumed_and_asked_again_after_a_rewind() {
    // A rework edge that clears the human gate must make the next round ask
    // the person again. Reusing the same `state: answered` yes file would let
    // the gate pass silently on the second round.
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
produces = "spec.md"

[[step]]
id = "approve-plan"
kind = "question"
depends_on = ["analyze"]

[[step]]
id = "code"
kind = "harness"
skill = "code"
produces = "code.md"
depends_on = ["approve-plan"]
edges = [{ to = "analyze", when = "verdict_changes", max = 1 }]
"#,
    );
    let mut harness = FakeHarness::new();
    for _ in 0..2 {
        harness.script("analyze", planned(&issue));
    }
    harness.script(
        "code",
        writes(&issue, "code.md", verdict_document("changes")),
    );
    let mut config = RunnerConfig::new(&issue, workflow.clone(), harness);
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("first run"), RunStatus::Waiting);

    let first = issue.join("questions/01.md");
    let mut question = Document::read(&first).expect("question parses");
    question.front.set("answer", "yes");
    question.front.set("state", "answered");
    question.write_atomic(&first).expect("answer is written");
    drop(runner);

    let mut harness = FakeHarness::new();
    harness.script("analyze", planned(&issue));
    harness.script(
        "code",
        writes(&issue, "code.md", verdict_document("changes")),
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.log = Box::new(MemoryLog::new());
    let mut resumed = Runner::resume(config).expect("resume");
    assert_eq!(
        resumed.run().expect("rework run"),
        RunStatus::Waiting,
        "the rework round asks the person again"
    );
    assert!(
        issue.join("questions/02.md").is_file(),
        "a fresh question file was written after the rewind"
    );
    assert_eq!(
        Document::read(&first)
            .expect("first question")
            .front
            .get("state"),
        Some("consumed"),
        "the approved file is not reusable"
    );
}

#[test]
fn a_changes_verdict_without_a_matching_edge_blocks_instead_of_passing() {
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

[[step]]
id = "review"
kind = "harness"
skill = "review"
produces = "review.md"
depends_on = ["code"]
edges = [{ to = "code", when = "verdict_ready", max = 1 }]
"#,
    );
    let mut harness = FakeHarness::new();
    harness.script("code", done("coded"));
    harness.script(
        "review",
        writes(&issue, "review.md", verdict_document("changes")),
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = dir.path().to_path_buf();
    config.max_attempts = 1;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("blocked"));
    assert!(
        !document.body.contains("| review | - | 1 | done |"),
        "a changes verdict cannot pass without an edge:\n{}",
        document.body
    );
    let repair = Document::read(issue.join("repairs/01.md")).expect("repair parses");
    assert!(
        repair.body.contains("no `verdict_changes` edge"),
        "{}",
        repair.body
    );
}

#[test]
fn the_third_changes_blocks_the_run_with_the_rework_budget() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let mut harness = FakeHarness::new();
    for _ in 0..3 {
        harness.script("code", done("coded"));
    }
    for _ in 0..3 {
        harness.script(
            "review",
            writes(&issue, "review.md", verdict_document("changes")),
        );
    }
    let log = MemoryLog::new();
    let mut config = RunnerConfig::new(&issue, rework_workflow(Some(2), false), harness);
    config.log = Box::new(log.clone());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);

    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("blocked"));
    assert_eq!(
        run_rows(&issue, &["review"]),
        vec![
            "review - 1 sent-back:code:verdict_changes",
            "review - 2 sent-back:code:verdict_changes",
            "review - 3 blocked"
        ],
        "a round over budget is a failed attempt, not one more sent-back row"
    );
    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
    assert!(
        repair.contains("took its `verdict_changes` edge 3 times"),
        "{repair}"
    );
    assert!(repair.contains("the edge's budget is 2"), "{repair}");
    assert!(document.body.contains("Run stopped:"), "{}", document.body);
    assert!(
        log.lines().iter().any(|line| line.contains("run blocked")),
        "{:?}",
        log.lines()
    );
}

#[test]
fn a_ready_verdict_advances_like_any_other_step() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let mut harness = FakeHarness::new();
    harness.script("code", done("coded"));
    harness.script(
        "review",
        writes(&issue, "review.md", verdict_document("ready")),
    );
    let mut runner = rework_runner(rework_workflow(None, false), &issue, harness);

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    assert_eq!(
        run_rows(&issue, &["code", "review"]),
        vec!["code - 1 done", "review - 1 done"]
    );
}

/// A `code` step and a `test` gate that sends the work back when it fails.
///
/// This is the loop the old single `rework_to` could not express at all: a
/// gate writes no artifact, so there was no verdict for it to read
/// (ADR-0023).
fn gate_loop_workflow(budget: Option<u32>) -> Workflow {
    let budget = budget
        .map(|max| format!(", max = {max}"))
        .unwrap_or_default();
    workflow(&format!(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"

[[step]]
id = "test"
kind = "gate"
command = "true"
edges = [{{ to = "code", when = "gate_failed"{budget} }}]
"#
    ))
}

#[test]
fn a_failing_gate_sends_the_work_back_to_the_step_that_wrote_it() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let mut harness = FakeHarness::new();
    harness.script("code", done("coded"));
    harness.script("code", done("coded again"));
    let mut runner = rework_runner(gate_loop_workflow(Some(2)), &issue, harness);

    // The gate command is `true`, so it passes and the edge never fires.
    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    assert_eq!(
        run_rows(&issue, &["code", "test"]),
        vec!["code - 1 done", "test - 1 passed"]
    );
}

#[test]
fn a_gate_that_keeps_failing_spends_its_edge_budget_and_blocks() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let mut harness = FakeHarness::new();
    for _ in 0..3 {
        harness.script("code", done("coded"));
    }
    // `false` always fails, so the edge fires until its budget is spent.
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"

[[step]]
id = "test"
kind = "gate"
command = "false"
edges = [{ to = "code", when = "gate_failed", max = 2 }]
"#,
    );
    let mut runner = rework_runner(workflow, &issue, harness);

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    assert_eq!(
        run_rows(&issue, &["code", "test"]),
        vec![
            "code - 1 done",
            "test - 1 sent-back:code:gate_failed",
            "code - 2 done",
            "test - 2 sent-back:code:gate_failed",
            "code - 3 done",
            "test - 3 blocked",
        ],
        "the gate's row carries its durable round while its attempt budget stays whole"
    );
}

#[test]
fn an_edge_set_to_continue_never_passes_a_failing_gate() {
    // `on_exhausted = "continue"` is not permission to turn a gate's failure
    // into `passed` (ADR-0023, D1): once the edge's budget is spent, the
    // gate's ordinary failure consequence applies — a failed attempt and its
    // repair, then blocked when the attempt budget is spent.
    let dir = TempDir::new();
    let issue = issue(&dir);
    let mut harness = FakeHarness::new();
    for _ in 0..2 {
        harness.script("code", done("coded"));
    }
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"

[[step]]
id = "test"
kind = "gate"
command = "echo boom >&2; exit 1"
edges = [{ to = "code", when = "gate_failed", max = 1, on_exhausted = "continue" }]
"#,
    );
    let mut runner = rework_runner(workflow, &issue, harness);

    assert_eq!(
        runner.run().expect("run"),
        RunStatus::Blocked,
        "a failing gate is never passed by a spent `continue` edge"
    );
    assert_eq!(
        run_rows(&issue, &["code", "test"]),
        vec![
            "code - 1 done",
            "test - 1 sent-back:code:gate_failed",
            "code - 2 done",
            "test - 2 failed",
            "test - 3 failed",
            "test - 4 failed",
        ],
        "the gate's own attempts fail and then block once the attempt budget is spent"
    );
    let record = run_md(&issue);
    assert_eq!(record.front.get("status"), Some("blocked"));
    assert!(
        !record.body.contains("| test | - | 1 | passed |"),
        "a failed gate must never be recorded as passed:\n{}",
        record.body
    );
    let repair = Document::read(issue.join("repairs/02.md")).expect("failed attempt repair parses");
    assert_eq!(repair.front.get("step"), Some("test"));
    assert_eq!(repair.front.get("outcome"), Some("failed"));
    assert_eq!(repair.front.get("attempt"), Some("1"));
    assert!(
        repair.body.contains("exited with code 1") && repair.body.contains("boom"),
        "the repair names the gate's failure: {}",
        repair.body
    );
}

#[test]
fn a_rejected_plan_sends_the_work_back_to_the_step_that_wrote_it() {
    // The answer is read, not only noticed: `answer_no` is what lets a
    // person's "no" steer the run instead of merely stopping it (ADR-0023).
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
produces = "spec.md"

[[step]]
id = "approve"
kind = "question"
edges = [{ to = "analyze", when = "answer_no", max = 1 }]
"#,
    );
    let mut harness = FakeHarness::new();
    harness.script("analyze", planned(&issue));
    harness.script("analyze", planned(&issue));
    let mut config = RunnerConfig::new(&issue, workflow.clone(), harness);
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    // The first pass asks the question and waits.
    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    let question = issue.join("questions/01.md");
    assert!(question.is_file(), "the question was written");

    // A person says no.
    let mut document = Document::read(&question).expect("question parses");
    document.front.set("answer", "no");
    document.front.set("state", "answered");
    document.write_atomic(&question).expect("answer written");

    drop(runner);
    let mut harness = FakeHarness::new();
    harness.script("analyze", planned(&issue));
    let mut config = RunnerConfig::new(&issue, workflow.clone(), harness);
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::resume(config).expect("runner");
    // The `no` sent the work back, so `analyze` runs again and `approve`
    // asks a second question: the first answer was spent by the round.
    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    assert!(
        issue.join("questions/02.md").is_file(),
        "the second round asks its own question"
    );
    assert_eq!(
        run_rows(&issue, &["analyze", "approve"]),
        vec![
            "analyze - 1 done",
            "approve - 1 waiting",
            "approve - 1 sent-back:analyze:answer_no",
            "analyze - 2 done",
            "approve - 1 waiting",
        ],
        "a `no` walks the run back to the step that wrote the plan"
    );

    // Answering the second question yes finishes the run.
    let second = issue.join("questions/02.md");
    let mut document = Document::read(&second).expect("question parses");
    document.front.set("answer", "yes");
    document.front.set("state", "answered");
    document.write_atomic(&second).expect("answer written");
    drop(runner);
    let mut config = RunnerConfig::new(&issue, workflow.clone(), FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::resume(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);
}

#[test]
fn a_rejected_plan_is_never_done_when_the_no_edge_is_spent_with_continue() {
    // A `no` whose `answer_no` edge is exhausted with `continue` still
    // rejects: the run stops with a repair naming the spent budget instead of
    // recording the approval as `done` (ADR-0023, D1).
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
produces = "spec.md"

[[step]]
id = "approve"
kind = "question"
edges = [{ to = "analyze", when = "answer_no", max = 1, on_exhausted = "continue" }]
"#,
    );
    let mut harness = FakeHarness::new();
    harness.script("analyze", planned(&issue));
    let mut config = RunnerConfig::new(&issue, workflow.clone(), harness);
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    let first = issue.join("questions/01.md");
    let mut document = Document::read(&first).expect("question parses");
    document.front.set("answer", "no");
    document.front.set("state", "answered");
    document.write_atomic(&first).expect("answer written");
    drop(runner);

    // The first `no` takes the edge: analyze runs again and the question is
    // asked a second time.
    let mut harness = FakeHarness::new();
    harness.script("analyze", planned(&issue));
    let mut config = RunnerConfig::new(&issue, workflow.clone(), harness);
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::resume(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    let second = issue.join("questions/02.md");
    assert!(second.is_file(), "the second round asks its own question");
    let mut document = Document::read(&second).expect("question parses");
    document.front.set("answer", "no: the API should be async");
    document.front.set("state", "answered");
    document.write_atomic(&second).expect("answer written");
    drop(runner);

    // The second `no` is past the edge's budget of one. `continue` cannot
    // turn it into approval, so the run blocks.
    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::resume(config).expect("runner");
    assert_eq!(runner.run().expect("resumed run"), RunStatus::Blocked);
    let record = run_md(&issue);
    assert_eq!(record.front.get("status"), Some("blocked"));
    assert_eq!(
        run_rows(&issue, &["analyze", "approve"]),
        vec![
            "analyze - 1 done",
            "approve - 1 waiting",
            "approve - 1 sent-back:analyze:answer_no",
            "analyze - 2 done",
            "approve - 1 waiting",
            "approve - 1 blocked",
        ],
        "the rejection stays a block, never a `done`:\n{}",
        record.body
    );
    assert!(
        !record.body.contains("| approve | - | 1 | done |"),
        "a rejection must never be recorded as approval:\n{}",
        record.body
    );
    let repair = Document::read(issue.join("repairs/01.md")).expect("rejection repair parses");
    assert_eq!(repair.front.get("step"), Some("approve"));
    assert!(
        repair.body.contains("answer_no") && repair.body.contains("spent its budget of 1"),
        "the repair names the rejection and the spent budget: {}",
        repair.body
    );
    assert!(
        repair.body.contains("the API should be async"),
        "the repair carries the rejection's detail: {}",
        repair.body
    );
    assert_eq!(
        Document::read(&second)
            .expect("second question")
            .front
            .get("state"),
        Some("answered"),
        "the rejection is not consumed as permission"
    );
}

#[test]
fn a_yes_answer_advances_the_run() {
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
produces = "spec.md"

[[step]]
id = "approve"
kind = "question"
edges = [{ to = "analyze", when = "answer_no", max = 1 }]
"#,
    );
    let mut harness = FakeHarness::new();
    harness.script("analyze", planned(&issue));
    let mut config = RunnerConfig::new(&issue, workflow.clone(), harness);
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);

    let question = issue.join("questions/01.md");
    let mut document = Document::read(&question).expect("question parses");
    document.front.set("answer", "Yes.");
    document.front.set("state", "answered");
    document.write_atomic(&question).expect("answer written");

    drop(runner);
    let mut config = RunnerConfig::new(&issue, workflow.clone(), FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::resume(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    assert_eq!(
        run_rows(&issue, &["analyze", "approve"]),
        vec![
            "analyze - 1 done",
            "approve - 1 waiting",
            "approve - 1 done"
        ],
        "a yes is the ordinary path, so the edge does not fire"
    );
}

#[test]
fn a_yes_answer_may_still_complete_when_its_edge_is_spent_with_continue() {
    // The approval's success trigger still lets the run finish when the
    // `answer_yes` edge is spent with `continue`.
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
produces = "spec.md"

[[step]]
id = "approve"
kind = "question"
edges = [{ to = "analyze", when = "answer_yes", max = 1, on_exhausted = "continue" }]
"#,
    );
    let mut harness = FakeHarness::new();
    harness.script("analyze", planned(&issue));
    let mut config = RunnerConfig::new(&issue, workflow.clone(), harness);
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);

    let first = issue.join("questions/01.md");
    let mut document = Document::read(&first).expect("question parses");
    document.front.set("answer", "yes");
    document.front.set("state", "answered");
    document.write_atomic(&first).expect("answer written");
    drop(runner);

    let mut harness = FakeHarness::new();
    harness.script("analyze", planned(&issue));
    let mut config = RunnerConfig::new(&issue, workflow.clone(), harness);
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::resume(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    let second = issue.join("questions/02.md");
    let mut document = Document::read(&second).expect("question parses");
    document.front.set("answer", "yes");
    document.front.set("state", "answered");
    document.write_atomic(&second).expect("answer written");
    drop(runner);

    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::resume(config).expect("runner");
    assert_eq!(runner.run().expect("resumed run"), RunStatus::Done);
    assert_eq!(
        run_rows(&issue, &["analyze", "approve"]),
        vec![
            "analyze - 1 done",
            "approve - 1 waiting",
            "approve - 1 sent-back:analyze:answer_yes",
            "analyze - 2 done",
            "approve - 1 waiting",
            "approve - 1 done",
        ],
        "a yes is still a yes when its edge is spent:\n{}",
        run_md(&issue).body
    );
}

#[test]
fn a_rework_step_that_writes_no_artifact_blocks_naming_the_file() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let mut harness = FakeHarness::new();
    harness.script("code", done("coded"));
    harness.script("review", done("reviewed, honestly"));
    let mut runner = rework_runner_with(rework_workflow(None, false), &issue, harness, 1);

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);

    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
    assert!(repair.contains("review.md"), "{repair}");
    assert!(
        repair.contains("wrote no readable artifact"),
        "the repair says what was wrong, not what the verdict might have been: {repair}"
    );
    assert_eq!(run_rows(&issue, &["review"]), vec!["review - 1 blocked"]);
}

#[test]
fn analyze_done_without_spec_md_is_a_failed_attempt() {
    // `produces` is enforced even when the step declares no verdict edge: a
    // session that says Done without writing the artifact it promised has not
    // finished the step.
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
produces = "spec.md"
"#,
    );
    let mut harness = FakeHarness::new();
    harness.script("analyze", done("planned"));
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.max_attempts = 1;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    assert_eq!(run_rows(&issue, &["analyze"]), vec!["analyze - 1 blocked"]);
    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
    assert!(repair.contains("spec.md"), "{repair}");
    assert!(repair.contains("wrote no readable artifact"), "{repair}");
    let record = run_md(&issue);
    assert_eq!(record.front.get("status"), Some("blocked"));
    assert!(
        !record.body.contains("| analyze | - | 1 | done |"),
        "{}",
        record.body
    );
}

#[test]
fn analyze_done_without_rewriting_the_raw_spec_is_a_failed_attempt() {
    // The raw request already sits at `spec.md`. A session that says Done
    // after writing its plan to another folder leaves those bytes in place;
    // the engine must not read the request as a finished plan.
    let dir = TempDir::new();
    let issue = issue(&dir);
    fs::write(
        issue.join("spec.md"),
        "# Raw request\n\nAdd an image context menu.\n",
    )
    .expect("raw spec");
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
"#,
    );
    let mut harness = FakeHarness::new();
    harness.script("analyze", done("planned"));
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.max_attempts = 1;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    assert_eq!(run_rows(&issue, &["analyze"]), vec!["analyze - 1 blocked"]);
    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
    assert!(repair.contains("spec.md"), "{repair}");
    assert!(
        repair.contains("unchanged and no earlier attempt produced it"),
        "{repair}"
    );
    assert!(
        repair.contains(&issue.join("spec.md").display().to_string()),
        "the repair names the absolute artifact path: {repair}"
    );
}

#[test]
fn analyze_done_without_task_files_is_a_failed_attempt() {
    // analyze promises spec.md and the task files. A changed spec with no task
    // files would let every per-task step read as done over an empty list.
    let dir = TempDir::new();
    let issue = issue(&dir);
    fs::write(
        issue.join("spec.md"),
        "# Raw request\n\nAdd an image context menu.\n",
    )
    .expect("raw spec");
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
"#,
    );
    let mut harness = FakeHarness::new();
    harness.script(
        "analyze",
        writes(
            &issue,
            "spec.md",
            "# Plan\n\n**Risk:** low\n\n## Acceptance criteria\n".to_owned(),
        ),
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.max_attempts = 1;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    assert_eq!(run_rows(&issue, &["analyze"]), vec!["analyze - 1 blocked"]);
    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
    assert!(repair.contains("without writing any task file"), "{repair}");
    assert!(repair.contains("issues"), "{repair}");
    assert!(
        runner
            .harness()
            .calls()
            .iter()
            .all(|call| call.step.id != "code"),
        "no code session starts for an empty plan"
    );
}

#[test]
fn a_summary_step_writes_the_deterministic_report_with_no_session() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    fs::write(
        issue.join("spec.md"),
        "# A deterministic report\n\n**Risk:** low — records only.\n",
    )
    .expect("spec");
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 5

[[step]]
id = "summary"
kind = "summary"
produces = "summary.md"
"#,
    );
    let harness = FakeHarness::new();
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    let calls = runner.harness().calls();
    assert!(calls.is_empty(), "no session runs for a summary step");
    let report = fs::read_to_string(issue.join("summary.md")).expect("summary written");
    assert!(
        report.starts_with("# Summary — A deterministic report"),
        "{report}"
    );
    assert!(report.contains("**Risk:** low"), "{report}");
    assert_eq!(run_rows(&issue, &["summary"]), vec!["summary - 1 done"]);
    assert!(
        issue.join("steps/summary.md").is_file(),
        "the summary step leaves its own evidence"
    );
}

#[test]
fn approving_the_result_refreshes_the_closing_report_with_both_answers() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    fs::write(
        issue.join("spec.md"),
        "# A refreshed report\n\n**Risk:** low — records only.\n",
    )
    .expect("spec");
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 5

[[step]]
id = "approve-plan"
kind = "question"

[[step]]
id = "summary"
kind = "summary"
produces = "summary.md"
depends_on = ["approve-plan"]

[[step]]
id = "approve-result"
kind = "question"
depends_on = ["summary"]
"#,
    );

    let mut config = RunnerConfig::new(&issue, workflow.clone(), FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("first run"), RunStatus::Waiting);
    drop(runner);

    let plan = issue.join("questions/01.md");
    let mut question = Document::read(&plan).expect("plan question");
    assert_eq!(question.front.get("asked_by"), Some("approve-plan"));
    question.front.set("answer", "yes");
    question.front.set("state", "answered");
    question.write_atomic(&plan).expect("plan answer written");

    let mut config = RunnerConfig::new(&issue, workflow.clone(), FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::resume(config).expect("runner");
    assert_eq!(runner.run().expect("second run"), RunStatus::Waiting);
    drop(runner);

    let first = fs::read_to_string(issue.join("summary.md")).expect("summary written");
    assert!(
        first.contains("| `questions/01.md` | approve-plan | consumed | yes |"),
        "the first report records the plan approval: {first}"
    );
    assert!(
        !first.contains("questions/02.md"),
        "the result question does not exist when the report is first written: {first}"
    );

    let result = issue.join("questions/02.md");
    let mut question = Document::read(&result).expect("result question");
    assert_eq!(question.front.get("asked_by"), Some("approve-result"));
    question.front.set("answer", "yes");
    question.front.set("state", "answered");
    question
        .write_atomic(&result)
        .expect("result answer written");

    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::resume(config).expect("runner");
    assert_eq!(runner.run().expect("third run"), RunStatus::Done);
    drop(runner);

    let refreshed = fs::read_to_string(issue.join("summary.md")).expect("summary refreshed");
    assert!(
        refreshed.contains("| `questions/01.md` | approve-plan | consumed | yes |"),
        "the refreshed report keeps the plan approval: {refreshed}"
    );
    assert!(
        refreshed.contains("| `questions/02.md` | approve-result | consumed | yes |"),
        "the refreshed report records the result approval: {refreshed}"
    );
    assert!(
        refreshed.contains("## Open items\n\nNone."),
        "both approvals are closed: {refreshed}"
    );
}

#[test]
fn summary_done_without_summary_md_is_a_failed_attempt() {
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
produces = "spec.md"

[[step]]
id = "summary"
kind = "harness"
skill = "summary"
produces = "summary.md"
depends_on = ["analyze"]
"#,
    );
    let mut harness = FakeHarness::new();
    harness.script("analyze", planned(&issue));
    harness.script("summary", done("summarized"));
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.max_attempts = 1;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    assert_eq!(
        run_rows(&issue, &["analyze", "summary"]),
        vec!["analyze - 1 done", "summary - 1 blocked"]
    );
    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
    assert!(repair.contains("summary.md"), "{repair}");
    assert!(repair.contains("wrote no readable artifact"), "{repair}");
}

#[test]
fn a_per_task_done_without_its_numbered_artifact_is_a_failed_attempt() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    fs::write(
        issue.join("issues/01-first.md"),
        task_text(1, "First task", "ready-for-agent"),
    )
    .expect("task");
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "review"
kind = "harness"
skill = "code"
per_task = true
produces = "review.md"
"#,
    );
    let mut harness = FakeHarness::new();
    harness.script("review", done("reviewed"));
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.max_attempts = 1;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    assert_eq!(run_rows(&issue, &["review"]), vec!["review 01 1 blocked"]);
    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
    assert!(
        repair.contains("review-01.md"),
        "the repair names the numbered file the prompt asked for: {repair}"
    );
    assert!(repair.contains("wrote no readable artifact"), "{repair}");
}

#[test]
fn latest_repair_orders_repairs_numerically() {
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
    let runner =
        Runner::new(RunnerConfig::new(&issue, workflow, FakeHarness::new())).expect("runner");
    let repairs = issue.join("repairs");
    fs::create_dir_all(&repairs).expect("repairs folder");
    for number in 1..=100 {
        fs::write(
            repairs.join(format!("{number:02}.md")),
            format!("---\nstep: code\n---\n\n# Repair {number:02}\n"),
        )
        .expect("repair file");
    }
    // A lexicographically last planted file must not outrank the newest
    // numbered repair either.
    fs::write(
        repairs.join("zzz.md"),
        "---\nstep: code\n---\n\n# Planted repair\n",
    )
    .expect("planted repair");
    assert_eq!(
        runner.latest_repair("code", None),
        Some(repairs.join("100.md")),
        "100.md is newer than 99.md"
    );
}

#[test]
fn a_verdict_the_engine_cannot_read_blocks_instead_of_being_guessed() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let mut harness = FakeHarness::new();
    harness.script("code", done("coded"));
    harness.script(
        "review",
        writes(&issue, "review.md", verdict_document("looks mostly fine")),
    );
    let mut runner = rework_runner_with(rework_workflow(None, false), &issue, harness, 1);

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);

    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
    assert!(repair.contains("`verdict: looks mostly fine`"), "{repair}");
    assert!(repair.contains("expected `ready` or `changes`"), "{repair}");
    assert_eq!(run_rows(&issue, &["review"]), vec!["review - 1 blocked"]);
}

#[test]
fn a_per_task_rework_writes_one_artifact_per_task() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    fs::write(
        issue.join("issues/01-first.md"),
        task_text(1, "First task", "ready-for-agent"),
    )
    .expect("task 1");
    fs::write(
        issue.join("issues/02-second.md"),
        task_text(2, "Second task", "ready-for-agent"),
    )
    .expect("task 2");
    let mut harness = FakeHarness::new();
    for _ in 0..4 {
        harness.script("code", done("coded"));
    }
    // In call order: each task is reviewed once, sent back, and reviewed
    // again. The paths are relative, so the harness writes them into the
    // issue folder the way a session would.
    for (name, verdict) in [
        ("review-01.md", "changes"),
        ("review-01.md", "ready"),
        ("review-02.md", "changes"),
        ("review-02.md", "ready"),
    ] {
        harness.script(
            "review",
            Scripted::Done {
                files: vec![(PathBuf::from(name), verdict_document(verdict))],
                text: verdict.to_owned(),
            },
        );
    }
    let mut runner = rework_runner(rework_workflow(None, true), &issue, harness);

    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    assert!(issue.join("review-01.md").is_file());
    assert!(issue.join("review-02.md").is_file());
    assert!(
        !issue.join("review.md").exists(),
        "a per-task step's artifact is per task: two tasks must not share one file"
    );
    assert_eq!(
        Document::read(issue.join("review-01.md"))
            .expect("parses")
            .front
            .get("verdict"),
        Some("ready")
    );
    assert_eq!(
        run_rows(&issue, &["review"]),
        vec![
            "review 01 1 sent-back:code:verdict_changes",
            "review 01 2 done",
            "review 02 1 sent-back:code:verdict_changes",
            "review 02 2 done"
        ]
    );

    // Every task's target is told its own task's findings, and a prompt
    // before the return names none.
    let calls = runner.harness().calls();
    for task in [1u32, 2] {
        let mine: Vec<&StepRequest> = calls
            .iter()
            .filter(|call| call.step.id == "code" && call.task == Some(task))
            .collect();
        assert_eq!(mine.len(), 2, "code ran twice for task {task:02}");
        assert!(
            !mine[0].prompt.contains("sent this work back"),
            "nothing had been sent back yet: {}",
            mine[0].prompt
        );
        let findings = format!("review-{task:02}.md");
        assert!(
            mine[1].prompt.contains(&format!(
                "`review` sent this work back with findings. Read `{findings}`"
            )),
            "{}",
            mine[1].prompt
        );
        let other = format!("review-{:02}.md", 3 - task);
        assert!(
            !mine[1].prompt.contains(&other),
            "task {task:02}'s prompt named another task's findings: {}",
            mine[1].prompt
        );
    }
    for task in [1u32, 2] {
        let artifact = format!("Write the result to `review-{task:02}.md`");
        assert!(
            calls.iter().any(|call| call.step.id == "review"
                && call.task == Some(task)
                && call.prompt.contains(&artifact)),
            "the session is told the path the engine reads: {artifact}"
        );
    }
    for task in [1u32, 2] {
        for (attempt, verdict) in [(1, "changes"), (2, "ready")] {
            let artifact = issue.join(format!("attempts/review-{task:02}-a{attempt}.md"));
            assert_eq!(
                Document::read(&artifact)
                    .unwrap_or_else(|error| panic!("{}: {error}", artifact.display()))
                    .front
                    .get("verdict"),
                Some(verdict),
                "the artifact of attempt {attempt} for task {task:02} is kept"
            );
            assert!(
                issue
                    .join(format!("attempts/review-task-{task:02}-a{attempt}.md"))
                    .is_file(),
                "the step evidence of attempt {attempt} for task {task:02} is kept"
            );
        }
    }
}

#[test]
fn a_later_review_prompt_names_the_previous_head_and_artifact() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    fs::write(
        issue.join("issues/01-first.md"),
        task_text(1, "First task", "ready-for-agent"),
    )
    .expect("task");
    let mut harness = FakeHarness::new();
    for _ in 0..2 {
        harness.script("code", done("coded"));
    }
    harness.script(
        "review",
        writes(
            &issue,
            "review-01.md",
            "---\nverdict: changes\n---\n\n# Review\n\nHEAD: 1111111111111111111111111111111111111111\n\nOne finding.\n"
                .to_owned(),
        ),
    );
    harness.script(
        "review",
        writes(
            &issue,
            "review-01.md",
            "---\nverdict: ready\n---\n\n# Review\n\nHEAD: 2222222222222222222222222222222222222222\n\nAddressed.\n"
                .to_owned(),
        ),
    );
    let mut runner = rework_runner(rework_workflow(None, true), &issue, harness);
    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    let reviews: Vec<StepRequest> = runner
        .harness()
        .calls()
        .into_iter()
        .filter(|call| call.step.id == "review")
        .collect();
    assert_eq!(reviews.len(), 2, "one review session per round");
    assert!(
        !reviews[0].prompt.contains("later review round"),
        "the first round reviews from scratch: {}",
        reviews[0].prompt
    );
    let archived = issue.join("attempts/review-01-a1.md");
    assert!(
        reviews[1].prompt.contains(&archived.display().to_string()),
        "the later round is pointed at the archived review: {}",
        reviews[1].prompt
    );
    assert!(
        reviews[1].prompt.contains(&format!(
            "reviewed `1111111111111111111111111111111111111111`"
        )),
        "the later round is told the commit the earlier round reviewed: {}",
        reviews[1].prompt
    );
    assert!(
        reviews[1]
            .prompt
            .contains("`git diff 1111111111111111111111111111111111111111..HEAD`"),
        "the later round is pointed at the delta, not the whole branch: {}",
        reviews[1].prompt
    );
    assert!(
        reviews[1]
            .prompt
            .contains("verify every finding it recorded"),
        "the later round still answers the earlier findings: {}",
        reviews[1].prompt
    );
}

#[test]
fn the_target_prompt_names_the_findings_only_after_a_return() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let mut harness = FakeHarness::new();
    harness.script("code", done("coded"));
    harness.script(
        "review",
        writes(&issue, "review.md", verdict_document("changes")),
    );
    harness.script("code", done("coded again"));
    harness.script(
        "review",
        writes(&issue, "review.md", verdict_document("ready")),
    );
    let mut runner = rework_runner(rework_workflow(None, false), &issue, harness);
    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    let prompts: Vec<StepRequest> = runner
        .harness()
        .calls()
        .into_iter()
        .filter(|call| call.step.id == "code")
        .collect();
    assert_eq!(prompts.len(), 2);
    assert!(
        !prompts[0].prompt.contains("sent this work back"),
        "a prompt before the return names no findings: {}",
        prompts[0].prompt
    );
    assert!(
        prompts[1].prompt.contains(
            "`review` sent this work back with findings. Read `review.md` and address every \
                 finding before you finish."
        ),
        "{}",
        prompts[1].prompt
    );
}

#[test]
fn a_resumed_run_continues_a_rework_mid_loop() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = rework_workflow(Some(2), false);

    let mut harness = FakeHarness::new();
    harness.script("code", done("coded"));
    harness.script(
        "review",
        writes(&issue, "review.md", verdict_document("changes")),
    );
    let mut config = RunnerConfig::new(&issue, workflow.clone(), harness);
    // Continue through code and review, then stop before code would run a
    // second time: the record then holds one round, and no more.
    config.control = Box::new(ScriptedControl::new([
        Signal::Continue,
        Signal::Continue,
        Signal::Pause,
    ]));
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Paused);
    assert!(
        run_md(&issue)
            .body
            .contains("| review | - | 1 | sent-back:code:verdict_changes |"),
        "{}",
        run_md(&issue).body
    );

    // The resume walks back up to `code`, because the sent-back row says the
    // work came back, and counts the round it already has: two more
    // `changes` are round three, over the budget of two.
    let mut harness = FakeHarness::new();
    harness.script("code", done("coded again"));
    harness.script(
        "review",
        writes(&issue, "review.md", verdict_document("changes")),
    );
    harness.script("code", done("coded once more"));
    harness.script(
        "review",
        writes(&issue, "review.md", verdict_document("changes")),
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.log = Box::new(MemoryLog::new());
    drop(runner);
    let mut resumed = Runner::resume(config).expect("resume");
    assert_eq!(resumed.run().expect("resumed run"), RunStatus::Blocked);

    assert_eq!(
        resumed
            .harness()
            .calls()
            .iter()
            .map(|call| call.step.id.as_str())
            .collect::<Vec<_>>(),
        vec!["code", "review", "code", "review"],
        "the resumed run starts at the target, not at the step that returned"
    );
    assert_eq!(
        run_rows(&issue, &["review"]),
        vec![
            "review - 1 sent-back:code:verdict_changes",
            "review - 2 sent-back:code:verdict_changes",
            "review - 3 blocked"
        ],
        "the round number came from the rows, so the budget did not start over"
    );
    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
    assert!(
        repair.contains("took its `verdict_changes` edge 3 times"),
        "{repair}"
    );
    assert!(repair.contains("the edge's budget is 2"), "{repair}");
}

#[test]
fn a_rework_step_without_a_verdict_is_refused() {
    // D2: a step that declares a verdict edge must write one of the two words
    // the engine acts on. A blank value and no verdict at all are both
    // refusals, not a silent `ready`.
    for artifact in [
        "---\nverdict:\n---\n\n# Review\n",
        "# Review\n\nNo front matter, no verdict.\n",
    ] {
        let dir = TempDir::new();
        let issue = issue(&dir);
        let mut harness = FakeHarness::new();
        harness.script("code", done("coded"));
        harness.script(
            "review",
            Scripted::Done {
                files: vec![(issue.join("review.md"), artifact.to_owned())],
                text: "reviewed".to_owned(),
            },
        );
        let mut runner = rework_runner_with(rework_workflow(None, false), &issue, harness, 1);
        assert_eq!(runner.run().expect("run"), RunStatus::Blocked, "{artifact}");
        assert_eq!(
            run_rows(&issue, &["review"]),
            vec!["review - 1 blocked"],
            "{artifact}"
        );
        let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
        assert!(repair.contains("review.md"), "{repair}");
        assert!(
            repair.contains("verdict:") && repair.contains("missing or blank"),
            "the repair names the field: {repair}"
        );
        assert!(
            !run_md(&issue).body.contains("| review | - | 1 | done |"),
            "a missing verdict cannot pass the step"
        );
    }
}

#[test]
fn a_rework_redoes_the_steps_between_the_target_and_the_return() {
    // `review` sends back to `code`, and `test` sits between them: the gate
    // measured work that no longer exists, so the run walks back to `code`
    // and re-measures on the way down instead of judging the stale tree.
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

[[step]]
id = "test"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 5
depends_on = ["code"]

[[step]]
id = "review"
kind = "harness"
skill = "review"
produces = "review.md"
depends_on = ["test"]
edges = [{ to = "code", when = "verdict_changes" }]
"#,
    );
    let mut harness = FakeHarness::new();
    harness.script("code", done("coded"));
    harness.script(
        "review",
        writes(&issue, "review.md", verdict_document("changes")),
    );
    harness.script("code", done("coded again"));
    harness.script(
        "review",
        writes(&issue, "review.md", verdict_document("ready")),
    );
    let mut runner = rework_runner(workflow, &issue, harness);

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    assert_eq!(
        run_rows(&issue, &["code", "test", "review"]),
        vec![
            "code - 1 done",
            "test - 1 passed",
            "review - 1 sent-back:code:verdict_changes",
            "code - 2 done",
            "test - 2 passed",
            "review - 2 done"
        ],
        "the gate between the target and the return measures the rebuilt work"
    );
}

#[test]
fn a_run_wide_sender_finds_a_per_task_target() {
    // A run-wide sender's `sent-back` row has no task; it still applies to
    // every task of a per-task target, whose prompt must name the sender's
    // one artifact and one repair (ADR-0023, D1).
    let dir = TempDir::new();
    let issue = issue(&dir);
    for number in 1..=2 {
        fs::write(
            issue.join(format!("issues/{number:02}-task.md")),
            task_text(number, "A task", "ready-for-agent"),
        )
        .expect("task");
    }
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
id = "review"
kind = "harness"
skill = "review"
produces = "review.md"
depends_on = ["code"]
edges = [{ to = "code", when = "blocked" }]
"#,
    );
    let mut harness = FakeHarness::new();
    for _ in 0..4 {
        harness.script("code", done("coded"));
    }
    harness.script(
        "review",
        Scripted::Blocked {
            reason: "the API needs another pass".to_owned(),
        },
    );
    harness.script(
        "review",
        writes(&issue, "review.md", "# Review\n".to_owned()),
    );
    let mut runner = rework_runner(workflow, &issue, harness);

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    assert_eq!(
        run_rows(&issue, &["code", "review"]),
        vec![
            "code 01 1 done",
            "code 02 1 done",
            "review - 1 sent-back:code:blocked",
            "code 01 2 done",
            "code 02 2 done",
            "review - 2 done",
        ],
        "{}",
        run_md(&issue).body
    );
    let calls = runner.harness().calls();
    for task in [1u32, 2] {
        let mine: Vec<&StepRequest> = calls
            .iter()
            .filter(|call| call.step.id == "code" && call.task == Some(task))
            .collect();
        assert_eq!(mine.len(), 2, "code ran twice for task {task:02}");
        assert!(
            !mine[0].prompt.contains("sent this work back"),
            "nothing had been sent back yet: {}",
            mine[0].prompt
        );
        assert!(
            mine[1].prompt.contains(
                "`review` sent this work back with findings. Read `review.md` and address \
                 every finding before you finish."
            ),
            "task {task:02} is told the run-wide artifact: {}",
            mine[1].prompt
        );
        assert!(
            mine[1]
                .prompt
                .contains("`review` recorded why it sent this work back in `repairs/01.md`"),
            "task {task:02} is told the run-wide repair: {}",
            mine[1].prompt
        );
    }
}

#[test]
fn a_per_task_sender_finds_a_run_wide_target_for_each_task_that_came_back() {
    // A per-task sender's findings are per task; a run-wide target's prompt
    // reads the artifacts and repairs of the tasks whose work actually came
    // back (ADR-0023, D1).
    let dir = TempDir::new();
    let issue = issue(&dir);
    for number in 1..=2 {
        fs::write(
            issue.join(format!("issues/{number:02}-task.md")),
            task_text(number, "A task", "ready-for-agent"),
        )
        .expect("task");
    }
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"

[[step]]
id = "review"
kind = "harness"
skill = "review"
per_task = true
produces = "review.md"
depends_on = ["code"]
edges = [{ to = "code", when = "blocked" }]
"#,
    );
    let mut harness = FakeHarness::new();
    for _ in 0..3 {
        harness.script("code", done("coded"));
    }
    harness.script(
        "review",
        Scripted::Blocked {
            reason: "task 01 finding".to_owned(),
        },
    );
    harness.script(
        "review",
        writes(&issue, "review-01.md", "# Review 01\n".to_owned()),
    );
    harness.script(
        "review",
        Scripted::Blocked {
            reason: "task 02 finding".to_owned(),
        },
    );
    harness.script(
        "review",
        writes(&issue, "review-02.md", "# Review 02\n".to_owned()),
    );
    let mut runner = rework_runner(workflow, &issue, harness);

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    assert_eq!(
        run_rows(&issue, &["code", "review"]),
        vec![
            "code - 1 done",
            "review 01 1 sent-back:code:blocked",
            "code - 2 done",
            "review 01 2 done",
            "review 02 1 sent-back:code:blocked",
            "code - 3 done",
            "review 02 2 done",
        ],
        "{}",
        run_md(&issue).body
    );
    let calls = runner.harness().calls();
    let code: Vec<&StepRequest> = calls.iter().filter(|call| call.step.id == "code").collect();
    assert_eq!(code.len(), 3, "code ran once per round");
    assert!(
        !code[0].prompt.contains("sent this work back"),
        "nothing had been sent back yet: {}",
        code[0].prompt
    );
    assert!(
        code[1].prompt.contains("Read `review-01.md`")
            && code[1]
                .prompt
                .contains("`review` recorded why it sent this work back in `repairs/01.md`"),
        "the first return names task 01's findings: {}",
        code[1].prompt
    );
    assert!(
        !code[1].prompt.contains("review-02.md") && !code[1].prompt.contains("repairs/02.md"),
        "task 02's work had not come back yet: {}",
        code[1].prompt
    );
    assert!(
        code[2].prompt.contains("Read `review-01.md`")
            && code[2].prompt.contains("Read `review-02.md`")
            && code[2].prompt.contains("`repairs/01.md`")
            && code[2].prompt.contains("`repairs/02.md`"),
        "the second return names both tasks' findings: {}",
        code[2].prompt
    );
    assert!(
        !code[2].prompt.contains("Read `review.md`"),
        "a per-task sender never writes the unnumbered artifact: {}",
        code[2].prompt
    );
}

#[test]
fn a_closed_run_record_is_not_driven_again() {
    // Task 09's engine defence: a direct `Runner::resume(...).run()` on a
    // record whose status is closed must not walk the graph, record a row or
    // rewrite `run.md` as running. The row says the step failed, so a runner
    // that ignored the terminal status would try to run `analyze`.
    for (status, expected) in [
        ("done", RunStatus::Done),
        ("merged", RunStatus::Done),
        ("abandoned", RunStatus::Abandoned),
        ("wontfix", RunStatus::Abandoned),
    ] {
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
        let original = format!(
            "---\nissue: demo\nworkflow: implement\nrevision: 1\nmax_attempts: 3\n\
             status: {status}\nstarted: 2026-01-01T00:00:00Z\n---\n\n\
             # Run: implement\n\n## Log\n\n| Step | Task | Attempt | Outcome | At |\n\
             | --- | --- | --- | --- | --- |\n\
             | analyze | - | 1 | blocked | 2026-01-01T00:01:00Z |\n"
        );
        fs::write(issue.join("run.md"), &original).expect("run.md");

        let mut runner = Runner::resume(RunnerConfig::new(&issue, workflow, FakeHarness::new()))
            .expect("resume");
        assert_eq!(
            runner.status(),
            expected,
            "`{status}` is restored as the runner's status"
        );
        assert_eq!(
            runner.run().expect("resume a closed record"),
            expected,
            "`{status}` runs no step"
        );
        assert!(
            runner.harness().calls().is_empty(),
            "`{status}` did not dispatch the failed step"
        );
        assert_eq!(
            fs::read_to_string(issue.join("run.md")).expect("run.md"),
            original,
            "`{status}` was not rewritten as running or given a new row"
        );
    }
}

/// EN-07: two edge rounds carry distinct durable identities in the log rows,
/// the repairs and the evidence, and those identities match the `attempts/`
/// file names.
#[test]
fn two_edge_rounds_have_distinct_round_identities_matching_attempts_files() {
    use crate::evidence::StepEvidence;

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

[[step]]
id = "test"
kind = "gate"
command = "echo 'token=SENTINEL_GATE_SECRET'; echo boom >&2; exit 1"
cwd = "."
timeout_secs = 5
depends_on = ["code"]
edges = [{ to = "code", when = "gate_failed", max = 2 }]
"#,
    );
    let mut harness = FakeHarness::new();
    for _ in 0..3 {
        harness.script("code", done("coded"));
    }
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = dir.path().to_path_buf();
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);

    let rows = run_rows(&issue, &["test"]);
    assert_eq!(
        rows,
        vec![
            "test - 1 sent-back:code:gate_failed",
            "test - 2 sent-back:code:gate_failed",
            "test - 3 blocked",
        ],
        "each edge round has its own identity: {}",
        run_md(&issue).body
    );

    // The evidence for the two rounds lives at matching `attempts/` names and
    // carries the durable round beside the window attempt.
    for (round, attempt) in [(1, 1), (2, 1), (3, 1)] {
        let path = issue.join(format!("attempts/test-a{round}.md"));
        let evidence = StepEvidence::read(&path).unwrap_or_else(|e| {
            panic!("attempt {round} evidence reads: {e}");
        });
        assert_eq!(evidence.round, Some(round));
        assert_eq!(evidence.attempt, attempt);
    }

    // Each edge round's repair carries the round it belongs to and the edge's
    // round budget, while the window attempt stays separate.
    for (file, round) in [("repairs/01.md", "1"), ("repairs/02.md", "2")] {
        let repair = Document::read(issue.join(file)).expect("repair parses");
        assert_eq!(repair.front.get("round"), Some(round), "{file}");
        assert_eq!(repair.front.get("round_of"), Some("2"), "{file}");
        assert_eq!(repair.front.get("attempt"), Some("1"), "{file}");
        assert_eq!(repair.front.get("of"), Some("3"), "{file}");
        assert!(
            repair
                .body
                .contains(&format!("(round {round} of 2, attempt 1 of 3)")),
            "{file}: {}",
            repair.body
        );
    }

    // The gate's printed secret was redacted before any record was stored.
    for file in [
        "steps/test.md",
        "attempts/test-a1.md",
        "attempts/test-a2.md",
        "repairs/01.md",
        "repairs/02.md",
    ] {
        let raw = fs::read_to_string(issue.join(file)).expect("record reads");
        assert!(
            !raw.contains("SENTINEL_GATE_SECRET"),
            "{file} leaked the gate's secret:\n{raw}"
        );
    }
}

#[test]
fn a_step_window_uncompletes_its_closure_and_hides_earlier_attempts() {
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "a"
kind = "gate"
command = "true"

[[step]]
id = "b"
kind = "gate"
command = "true"
depends_on = ["a"]

[[step]]
id = "c"
kind = "gate"
command = "true"
depends_on = ["b"]
"#,
    );
    let document = Document::parse(
        "---\nissue: demo\nworkflow: implement\nrevision: 1\nstatus: blocked\n\
         step_windows: b@3\n---\n\n# Run: implement\n\n## Log\n\n\
         | Step | Task | Attempt | Outcome | At |\n| --- | --- | --- | --- | --- |\n\
         | a | - | 1 | done | x |\n\
         | b | - | 1 | done | x |\n\
         | c | - | 1 | done | x |\n\
         | b | - | 2 | failed | x |\n",
    )
    .expect("document parses");
    let replay = replay_run(&workflow, &document, 0);
    assert!(replay.done.contains("a"), "a stays done");
    assert!(
        !replay.done.contains("b"),
        "the target and its closure clear at the boundary"
    );
    assert!(
        !replay.done.contains("c"),
        "the downstream step clears when the window opens after its earlier row"
    );
    assert_eq!(
        replay.attempts.get(&("b".to_owned(), None)).copied(),
        Some(1),
        "only the attempt after the window counts: {:?}",
        replay.attempts
    );
    assert_eq!(
        replay.step_windows.len(),
        1,
        "the window is kept for the runner's edge floors"
    );
    assert!(replay.step_windows[0].steps.contains("c"));
}

#[test]
fn step_downstream_closure_is_transitive_and_replay_window_reopens_c() {
    let base_workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "a"
kind = "gate"
command = "true"

[[step]]
id = "b"
kind = "gate"
command = "true"
depends_on = ["a"]

[[step]]
id = "c"
kind = "gate"
command = "true"
depends_on = ["b"]
"#,
    );
    assert_eq!(
        step_downstream_closure(&base_workflow, "a"),
        vec!["a", "b", "c"]
    );
    assert_eq!(step_downstream_closure(&base_workflow, "b"), vec!["b", "c"]);
    assert_eq!(step_downstream_closure(&base_workflow, "c"), vec!["c"]);
    assert!(step_downstream_closure(&base_workflow, "missing").is_empty());

    // Disabled steps are skipped yet transparent to their dependents.
    let disabled_mid = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "a"
kind = "gate"
command = "true"

[[step]]
id = "off"
kind = "gate"
command = "true"
enabled = false
depends_on = ["a"]

[[step]]
id = "end"
kind = "gate"
command = "true"
depends_on = ["off"]
"#,
    );
    assert_eq!(
        step_downstream_closure(&disabled_mid, "a"),
        vec!["a", "end"]
    );
    assert!(step_downstream_closure(&disabled_mid, "off").is_empty());

    // A rerun window opened at step `a` un-completes `c` in replay and hides
    // `c`'s pre-window attempts — not just `a` and its direct child `b`.
    let document = Document::parse(
        "---\nissue: demo\nworkflow: implement\nrevision: 1\nstatus: blocked\n\
         step_windows: a@3\n---\n\n# Run: implement\n\n## Log\n\n\
         | Step | Task | Attempt | Outcome | At |\n| --- | --- | --- | --- | --- |\n\
         | a | - | 1 | done | x |\n\
         | b | - | 1 | done | x |\n\
         | c | - | 1 | done | x |\n\
         | summary | - | 1 | failed | x |\n",
    )
    .expect("document parses");
    let replay = replay_run(&base_workflow, &document, 0);
    assert!(!replay.done.contains("a"));
    assert!(!replay.done.contains("b"));
    assert!(!replay.done.contains("c"), "transitive C is reopened");
    let expected_window: std::collections::BTreeSet<String> =
        ["a", "b", "c"].into_iter().map(str::to_owned).collect();
    assert_eq!(replay.step_windows[0].steps, expected_window);
    assert_eq!(
        replay.attempts.get(&("c".to_owned(), None)).copied(),
        None,
        "C's pre-window attempt is outside the new window"
    );
}

#[test]
fn edge_repair_round_uses_edge_round_not_archive_high_water() {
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

[[step]]
id = "test"
kind = "gate"
command = "false"
depends_on = ["code"]
edges = [{ to = "code", when = "gate_failed", max = 2 }]
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow.clone(), FakeHarness::new());
    config.max_attempts = 5;
    config.workdir = dir.path().to_path_buf();
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    let step = runner.workflow.step("test").cloned().expect("step");
    let edge = step.edges.first().cloned().expect("edge");

    // Prior archives push the durable round to 4 while the edge budget is 2.
    fs::create_dir_all(issue.join("attempts")).expect("attempts dir");
    for round in 1..=4 {
        fs::write(issue.join(format!("attempts/test-a{round}.md")), "old").expect("archive");
    }
    let failure = Failure {
        outcome: FailureOutcome::Failed,
        summary: "gate exited 1".to_owned(),
        detail: None,
    };
    let source = || EdgeSource {
        failure: Some(&failure),
        answer: None,
    };

    assert!(matches!(
        runner
            .take_edge(&step, &edge, None, 1, source())
            .expect("edge 1"),
        EdgeOutcome::Looped
    ));
    assert!(matches!(
        runner
            .take_edge(&step, &edge, None, 1, source())
            .expect("edge 2"),
        EdgeOutcome::Looped
    ));
    assert!(matches!(
        runner
            .take_edge(&step, &edge, None, 1, source())
            .expect("edge 3 spent"),
        EdgeOutcome::Stopped(RunStatus::Blocked)
    ));

    for (file, expected_round) in [("repairs/01.md", "1"), ("repairs/02.md", "2")] {
        let repair = Document::read(issue.join(file)).expect("edge repair reads");
        assert_eq!(repair.front.get("round"), Some(expected_round), "{file}");
        assert_eq!(repair.front.get("round_of"), Some("2"), "{file}");
        assert_eq!(repair.front.get("attempt"), Some("1"), "{file}");
        assert!(
            repair
                .body
                .contains(&format!("(round {expected_round} of 2, attempt 1 of 5)")),
            "{file}: {}",
            repair.body
        );
    }
    // The exhaustion findings repair also keeps round <= round_of.
    let exhaustion_trigger = Document::read(issue.join("repairs/03.md")).expect("trigger repair");
    assert_eq!(exhaustion_trigger.front.get("round_of"), Some("2"));
    assert_eq!(exhaustion_trigger.front.get("round"), Some("2"));

    // Budget counting still counts the two `sent-back` rows, whose third
    // column remains the edge round.
    assert_eq!(runner.edge_rounds("test", &edge, None), 2);
    assert!(
        run_md(&issue)
            .body
            .contains("| test | - | 1 | sent-back:code:gate_failed |")
    );
}

#[test]
fn resume_without_policy_in_config_restores_pinned_policy_and_hashes() {
    const AGENT: &str = "warp-flow-demo-flow-7f3a01";
    let dir = TempDir::new();
    let issue = issue(&dir);
    let flow = workflow(
        r#"
schema = 3
name = "implement"
revision = 2

[[step]]
id = "code"
kind = "harness"
skill = "code"
agent = "warp-flow-demo-flow-7f3a01"
"#,
    );
    let mut policy = crate::isolation::Policy::base("implement", AGENT, vec!["code".to_owned()]);
    policy.revision = 2;
    let policy_pin = crate::layout::pinned_policy(&issue, AGENT);
    fs::create_dir_all(policy_pin.parent().expect("parent")).expect("agents dir");
    fs::write(&policy_pin, policy.to_toml().expect("policy toml")).expect("write policy pin");
    flow.write(crate::layout::pinned_workflow(&issue))
        .expect("write workflow pin");
    // A decoy non-`<agent>.toml` file under `agents/` must never be mistaken
    // for the pinned policy.
    let decoy = crate::isolation::Policy::base(
        "implement",
        "warp-flow-other-agent-111111",
        vec!["code".to_owned()],
    );
    fs::write(
        crate::layout::pinned_agents_dir(&issue).join("policy.toml"),
        decoy.to_toml().expect("decoy toml"),
    )
    .expect("write decoy");

    let mut config = RunnerConfig::new(&issue, flow.clone(), FakeHarness::new());
    config.policy = Some(policy.clone());
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("first runner");
    runner.status = RunStatus::Blocked;
    runner.write_run().expect("write run.md");
    drop(runner);

    let before = run_md(&issue);
    let expected_policy = format!("{AGENT}@2");
    let expected_hash = policy.content_hash();
    assert_eq!(before.front.get("policy"), Some(expected_policy.as_str()));
    assert_eq!(
        before.front.get("policy_hash"),
        Some(expected_hash.as_str())
    );

    for _ in 0..2 {
        let mut resume_config = RunnerConfig::new(&issue, flow.clone(), FakeHarness::new());
        resume_config.policy = None;
        resume_config.log = Box::new(MemoryLog::new());
        let resumed = Runner::resume(resume_config).expect("resume with policy None");
        assert_eq!(
            resumed.policy.as_ref().map(|p| p.agent.as_str()),
            Some(AGENT),
            "load_run restores the pinned policy"
        );
        resumed.write_run().expect("rewrite run.md");
        drop(resumed);

        let after = run_md(&issue);
        assert_eq!(after.front.get("policy"), Some(expected_policy.as_str()));
        assert_eq!(after.front.get("policy_hash"), Some(expected_hash.as_str()));
        crate::prepare::verify_pin_hashes(&issue, &after).expect("pin hashes still verify");
    }
}
