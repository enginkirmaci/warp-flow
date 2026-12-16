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
            "test - 1 passed",
        ],
        "the pass is a row, then the budget is spent and `continue` keeps the gate's \
             own outcome: {}",
        run_md(&issue).body
    );
}

#[test]
fn a_stalled_run_names_every_unresolved_task_and_its_status() {
    // The join waits for every task to be resolved. A plan may leave
    // `needs-info` or `wontfix` behind, and the run cannot finish them by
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
        task_text(2, "Second task", "wontfix"),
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
    assert!(note.contains("02 `Second task` (wontfix)"), "{note}");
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
/// both artifacts are per task.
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
produces = "code.md"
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
            "review - 1 done"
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
            "review - 1 sent-back:code:verdict_changes",
            "code - 3 done",
            "review - 1 blocked",
            "review - 2 done"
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
        harness.script(
            "analyze",
            Scripted::Done {
                files: Vec::new(),
                text: "analyzed".to_owned(),
            },
        );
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
    harness.script(
        "analyze",
        Scripted::Done {
            files: Vec::new(),
            text: "analyzed again".to_owned(),
        },
    );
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
            "review - 1 sent-back:code:verdict_changes",
            "review - 1 blocked"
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
            "test - 1 sent-back:code:gate_failed",
            "code - 3 done",
            "test - 1 blocked",
        ],
        "the gate's own attempt number is not charged by the rounds it sends back"
    );
}

#[test]
fn an_edge_set_to_continue_lets_the_run_walk_on_when_its_budget_is_spent() {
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
command = "false"
edges = [{ to = "code", when = "gate_failed", max = 1, on_exhausted = "continue" }]
"#,
    );
    let mut runner = rework_runner(workflow, &issue, harness);

    assert_eq!(
        runner.run().expect("run"),
        RunStatus::Done,
        "the loop ran its course and the graph said that is tolerable"
    );
    assert_eq!(
        run_rows(&issue, &["code", "test"]),
        vec![
            "code - 1 done",
            "test - 1 sent-back:code:gate_failed",
            "code - 2 done",
            "test - 1 passed",
        ]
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
    harness.script("analyze", done("planned"));
    harness.script("analyze", done("planned again"));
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
    harness.script("analyze", done("planned again"));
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
    harness.script("analyze", done("planned"));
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
            "review 01 1 done",
            "review 02 1 sent-back:code:verdict_changes",
            "review 02 1 done"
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
            "review - 1 sent-back:code:verdict_changes",
            "review - 1 blocked"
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
fn a_rework_step_without_a_verdict_advances() {
    // A blank value and no verdict at all both mean the step finished; only
    // `changes` sends the work back.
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
        let mut runner = rework_runner(rework_workflow(None, false), &issue, harness);
        assert_eq!(runner.run().expect("run"), RunStatus::Done, "{artifact}");
        assert_eq!(
            run_rows(&issue, &["review"]),
            vec!["review - 1 done"],
            "{artifact}"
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
            "review - 1 done"
        ],
        "the gate between the target and the return measures the rebuilt work"
    );
}
