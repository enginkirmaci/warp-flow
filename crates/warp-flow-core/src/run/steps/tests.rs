use super::*;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::artifact;
use crate::graph::Workflow;
use crate::harness::{FakeHarness, Scripted};
use crate::test_support::TempDir;

use std::sync::{Arc, Mutex};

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

/// The path to `path` from the process's current directory, so a test can
/// hand the engine a relative issue folder without changing the directory.
fn relative_to_current_dir(path: &Path) -> PathBuf {
    let cwd = std::env::current_dir()
        .expect("current directory")
        .canonicalize()
        .expect("canonical current directory");
    let path = path.canonicalize().expect("canonical path");
    let common = cwd
        .components()
        .zip(path.components())
        .take_while(|(left, right)| left == right)
        .count();
    let mut relative = PathBuf::new();
    for _ in cwd.components().skip(common) {
        relative.push("..");
    }
    for part in path.components().skip(common) {
        relative.push(part.as_os_str());
    }
    relative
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

use crate::run::state::tests::ReadingHarness;

/// A factory that can report the door unavailable, then hand out a scripted
/// harness once the door is back.
#[derive(Clone)]
struct ToggleFactory {
    unavailable: Arc<AtomicBool>,
    harness: FakeHarness,
}

impl HarnessFactory for ToggleFactory {
    type Harness = FakeHarness;

    fn build(&self) -> Result<FakeHarness> {
        if self.unavailable.load(Ordering::SeqCst) {
            Err(Error::DoorUnavailable(
                "the door endpoint file /tmp/warp-agent/ipc.port is missing or empty".to_owned(),
            ))
        } else {
            Ok(self.harness.clone())
        }
    }
}

/// A harness whose session fails at the door boundary.
#[derive(Clone)]
struct FailingHarness;

impl Harness for FailingHarness {
    fn run(&mut self, _request: &StepRequest) -> Result<StepOutcome> {
        Err(Error::Harness(
            "the door connection closed while waiting for session `s`".to_owned(),
        ))
    }
}

/// A harness that finishes `analyze` and errors on every other step, recording
/// which step ids it was called for.
#[derive(Clone)]
struct MixedHarness {
    calls: Arc<Mutex<Vec<String>>>,
}

impl Harness for MixedHarness {
    fn run(&mut self, request: &StepRequest) -> Result<StepOutcome> {
        self.calls
            .lock()
            .expect("calls lock")
            .push(request.step.id.clone());
        if request.step.id == "analyze" {
            Ok(StepOutcome::Done {
                wrote: Vec::new(),
                text: "analyzed".to_owned(),
            })
        } else {
            Err(Error::Harness("the door call failed".to_owned()))
        }
    }
}

/// A harness whose `disable_mcp` switch is cleanly refused by the door before
/// any session is created — retrying it cannot change the outcome.
#[derive(Clone)]
struct McpRefusedHarness;

impl Harness for McpRefusedHarness {
    fn run(&mut self, _request: &StepRequest) -> Result<StepOutcome> {
        Err(Error::McpDisableRefused {
            reason: "harness `dsh` refused `mcp_set`: unsupported mcp_servers".to_owned(),
        })
    }
}

/// A harness that reports the door unavailable when its session is asked to
/// start — the same typed outcome a factory that cannot connect returns.
#[derive(Clone)]
struct DoorUnavailableHarness;

impl Harness for DoorUnavailableHarness {
    fn run(&mut self, _request: &StepRequest) -> Result<StepOutcome> {
        Err(Error::DoorUnavailable(
            "the door endpoint file /tmp/warp-agent/ipc.port is missing or empty".to_owned(),
        ))
    }
}

/// A worker that panics, so the dispatch path has to join it and report.
#[derive(Clone)]
struct PanickingHarness;

impl Harness for PanickingHarness {
    fn run(&mut self, _request: &StepRequest) -> Result<StepOutcome> {
        panic!("worker panic for the dispatch test");
    }
}

/// A harness that leaves live progress on the request while the scheduler's
/// running evidence is being polled, so the test can prove the session id and
/// last state reach `steps/<step>.md` before the attempt finishes.
#[derive(Clone)]
struct ProgressHarness {
    seen: Arc<Mutex<Vec<(String, String, String)>>>,
}

impl Harness for ProgressHarness {
    fn run(&mut self, request: &StepRequest) -> Result<StepOutcome> {
        let path =
            crate::evidence::StepEvidence::path(&request.issue, &request.step.id, request.task);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        let wait = |pred: &dyn Fn(&crate::evidence::StepEvidence) -> bool| -> Result<crate::evidence::StepEvidence> {
            loop {
                if let Ok(evidence) = crate::evidence::StepEvidence::read(&path)
                    && pred(&evidence)
                {
                    return Ok(evidence);
                }
                if std::time::Instant::now() >= deadline {
                    return Err(Error::Harness(format!(
                        "running evidence never matched; last: {:?}",
                        crate::evidence::StepEvidence::read(&path).ok()
                    )));
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        let first = wait(&|evidence| {
            evidence.outcome == "running"
                && !evidence.started.is_empty()
                && evidence.kind == "harness"
                && evidence.round == Some(1)
        })?;
        if request.issue.join("attempts/analyze-a1.md").exists() {
            return Err(Error::Harness(
                "an in-progress attempt must not be archived as a finished one".to_owned(),
            ));
        }
        {
            let mut progress = request
                .progress
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            progress.observe("ses_live", "opencode", "busy");
        }
        let second = wait(&|evidence| {
            evidence.outcome == "running"
                && evidence.session.as_deref() == Some("ses_live")
                && evidence.progress_status.as_deref() == Some("busy")
                && evidence.progress_at.is_some()
        })?;
        {
            let mut progress = request
                .progress
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            progress.observe("ses_live", "opencode", "working");
        }
        let third = wait(&|evidence| {
            evidence.outcome == "running" && evidence.progress_status.as_deref() == Some("working")
        })?;
        self.seen.lock().expect("seen lock").push((
            first.started,
            second.session.unwrap_or_default(),
            third.progress_status.unwrap_or_default(),
        ));
        let mut record = request
            .session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *record = Some(crate::harness::SessionRecord {
            harness: "opencode".to_owned(),
            session: "ses_live".to_owned(),
            status: "done".to_owned(),
            text: "finished".to_owned(),
            agent: None,
        });
        artifact::write_atomic(
            &request.issue.join("spec.md"),
            "# Spec\n\nThe live attempt wrote this.\n",
        )?;
        Ok(StepOutcome::Done {
            wrote: Vec::new(),
            text: "done".to_owned(),
        })
    }
}

#[test]
fn a_running_step_records_its_start_session_and_state_then_final_evidence_replaces_it() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let harness = ProgressHarness {
        seen: Arc::clone(&seen),
    };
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
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = dir.path().to_path_buf();
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    let seen = seen.lock().expect("seen lock").clone();
    assert_eq!(seen.len(), 1);
    let (started, session, status) = &seen[0];
    assert!(
        !started.is_empty(),
        "the running evidence carries its real start"
    );
    assert_eq!(session, "ses_live");
    assert_eq!(status, "working");

    // The finished attempt replaced the running evidence and archived itself.
    let final_evidence = crate::evidence::StepEvidence::read(&issue.join("steps/analyze.md"))
        .expect("final evidence");
    assert_eq!(final_evidence.outcome, "done");
    assert_eq!(final_evidence.session.as_deref(), Some("ses_live"));
    assert_eq!(final_evidence.progress_status, None);
    assert!(issue.join("attempts/analyze-a1.md").is_file());
    let run = run_md(&issue);
    assert_eq!(run.front.get("status"), Some("done"));
    assert_eq!(run.front.get("running"), None);
}

#[cfg(unix)]
#[test]
fn a_failing_gate_stores_its_full_output_as_a_redacted_attempt_artifact() {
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
command = "for i in $(seq 1 40); do echo line $i; done; echo token=SENTINEL_GATE_FULL_TOKEN; exit 3"
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.workdir = dir.path().to_path_buf();
    config.max_attempts = 1;
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);

    let evidence =
        crate::evidence::StepEvidence::read(&issue.join("steps/check.md")).expect("gate evidence");
    assert_eq!(evidence.outcome, "failed");
    assert_eq!(evidence.exit_code, Some(3));
    assert_eq!(
        evidence.full_log.as_deref(),
        Some("attempts/check-a1-gate.log")
    );
    assert!(!evidence.output_truncated);
    let tail = evidence.output.as_deref().expect("the 20-line tail stays");
    assert_eq!(tail.lines().count(), 20, "{tail}");
    assert!(tail.contains("<redacted>"), "{tail}");
    assert!(!tail.contains("SENTINEL_GATE_FULL_TOKEN"), "{tail}");

    let log_path = issue.join("attempts/check-a1-gate.log");
    let log = fs::read_to_string(&log_path).expect("full log artifact");
    assert!(log.contains("line 1\n"), "the head survives: {log}");
    assert!(log.contains("line 40"), "the end survives: {log}");
    assert!(!log.contains("SENTINEL_GATE_FULL_TOKEN"), "{log}");
    assert!(log.contains("<redacted>"), "{log}");
    let archived = fs::read_to_string(issue.join("attempts/check-a1.md")).expect("attempt copy");
    assert!(
        archived.contains("output_log: attempts/check-a1-gate.log"),
        "{archived}"
    );
}

#[test]
fn the_prompt_carries_the_step_skill_document() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let mut harness = FakeHarness::new();
    harness.script(
        "analyze",
        Scripted::Done {
            files: vec![(issue.join("spec.md"), "# Spec\n".to_owned())],
            text: "distilled".to_owned(),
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
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = dir.path().to_path_buf();
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    let prompt = &runner.harness().calls()[0].prompt;
    let document = crate::skill::document("analyze").expect("`analyze` is shipped");
    assert!(
        prompt.contains(document.trim_end()),
        "the prompt must carry the whole `analyze` document, not only its name: {prompt}"
    );
}

#[test]
fn the_prompt_names_the_requests_attachments() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let folder = issue.join(crate::artifact::ATTACHMENTS_DIR);
    fs::create_dir_all(&folder).expect("attachments folder");
    fs::write(folder.join("notes.txt"), b"notes").expect("notes");
    fs::write(folder.join("shot.png"), b"png").expect("png");
    let mut harness = FakeHarness::new();
    harness.script(
        "analyze",
        Scripted::Done {
            files: vec![(issue.join("spec.md"), "# Spec\n".to_owned())],
            text: "distilled".to_owned(),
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
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = dir.path().to_path_buf();
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    let prompt = &runner.harness().calls()[0].prompt;
    assert!(
        prompt.contains(&folder.display().to_string()),
        "the prompt must name the attachments folder: {prompt}"
    );
    assert!(
        prompt.contains("`notes.txt`") && prompt.contains("`shot.png`"),
        "the prompt must name every attachment file: {prompt}"
    );
    assert!(
        prompt.contains("Read them as inputs for this step"),
        "the prompt must say the attachments are inputs: {prompt}"
    );
}

#[test]
fn design_attachments_reach_analyze_and_review_but_not_code() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    fs::write(
        issue.join("issues/01-first.md"),
        task_text(1, "First task", "ready-for-agent"),
    )
    .expect("task");
    let folder = issue.join(crate::artifact::ATTACHMENTS_DIR);
    fs::create_dir_all(&folder).expect("attachments folder");
    fs::write(folder.join("design.png"), b"png").expect("png");
    let mut harness = FakeHarness::new();
    for step in ["analyze", "code", "review"] {
        harness.script(
            step,
            Scripted::Done {
                files: Vec::new(),
                text: "ok".to_owned(),
            },
        );
    }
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
id = "review"
kind = "harness"
skill = "review"
per_task = true
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = dir.path().to_path_buf();
    let mut runner = Runner::new(config).expect("runner");
    runner.run().expect("run");
    let calls = runner.harness().calls();
    for id in ["analyze", "review"] {
        let call = calls
            .iter()
            .find(|call| call.step.id == id)
            .unwrap_or_else(|| panic!("{id} ran"));
        assert!(
            call.prompt.contains("`design.png`"),
            "{id} must name the design attachment: {}",
            call.prompt
        );
    }
    let code = calls
        .iter()
        .find(|call| call.step.id == "code")
        .expect("code ran");
    assert!(
        !code.prompt.contains("The request") && !code.prompt.contains("design.png"),
        "a code session is not sent the design attachments: {}",
        code.prompt
    );
}

#[test]
fn a_prompt_without_attachments_names_none() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let mut harness = FakeHarness::new();
    harness.script(
        "analyze",
        Scripted::Done {
            files: vec![(issue.join("spec.md"), "# Spec\n".to_owned())],
            text: "distilled".to_owned(),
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
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = dir.path().to_path_buf();
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    let prompt = &runner.harness().calls()[0].prompt;
    assert!(
        !prompt.contains("The request's attachments"),
        "a run without attachments must read as it did before the feature: {prompt}"
    );
}

#[test]
fn a_per_task_report_whose_task_file_vanished_blocks() {
    // `Issue::open(...).ok()` used to turn a missing task into `None` and
    // mark the per-task step graph-done, which opened every join above it.
    let dir = TempDir::new();
    let issue = issue(&dir);
    let task = issue.join("issues/01-first.md");
    fs::write(&task, task_text(1, "First task", "ready-for-agent")).expect("task file");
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
    struct VanishingHarness {
        task: PathBuf,
    }
    impl Harness for VanishingHarness {
        fn run(&mut self, _request: &StepRequest) -> Result<StepOutcome> {
            fs::remove_file(&self.task).map_err(|error| crate::Error::io(&self.task, error))?;
            Ok(StepOutcome::Done {
                wrote: Vec::new(),
                text: "the task file is gone".to_owned(),
            })
        }
    }

    let mut config = RunnerConfig::new(&issue, workflow, VanishingHarness { task: task.clone() });
    config.workdir = dir.path().to_path_buf();
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let document = run_md(&issue);
    assert!(
        !document.body.contains("| code | 01 | 1 | done |"),
        "a report with no task must not finish the step: {}",
        document.body
    );
    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
    assert!(repair.contains("task file"), "{repair}");
    assert!(repair.contains("01"), "{repair}");
}

#[test]
fn running_names_the_task_of_a_per_task_job() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    fs::write(
        issue.join("issues/01-first.md"),
        task_text(1, "First task", "ready-for-agent"),
    )
    .expect("task");
    let seen = Arc::new(Mutex::new(Vec::new()));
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
        vec!["running/code@01".to_owned()],
        "a per-task job names its task in `running:`"
    );
    assert_eq!(
        run_md(&issue).front.get("running"),
        None,
        "the finished run names nothing as in flight"
    );
}

#[test]
fn a_passed_gate_writes_its_output_duration_and_exit_code() {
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
command = "sleep 0.02; for i in $(seq 1 25); do echo \"ok $i\"; done"
timeout_secs = 5
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.workdir = dir.path().to_path_buf();
    config.max_attempts = 1;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    let evidence = crate::evidence::StepEvidence::read(&issue.join("steps/check.md"))
        .expect("the passing gate wrote evidence");
    assert_eq!(evidence.step, "check");
    assert_eq!(evidence.kind, "gate");
    assert_eq!(evidence.outcome, "passed");
    assert_eq!(evidence.exit_code, Some(0));
    assert!(
        evidence.duration_ms >= 20,
        "the real duration is kept: {}",
        evidence.duration_ms
    );
    let output = evidence.output.expect("the output is kept");
    assert_eq!(output.lines().count(), 20, "{output}");
    assert!(output.starts_with("ok 6"), "{output}");
    assert!(output.ends_with("ok 25"), "{output}");
}

#[test]
fn a_failed_gate_writes_its_exit_code_and_tail() {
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
command = "echo oops >&2; exit 3"
timeout_secs = 5
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.workdir = dir.path().to_path_buf();
    config.max_attempts = 1;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);

    let evidence = crate::evidence::StepEvidence::read(&issue.join("steps/check.md"))
        .expect("the failing gate wrote evidence");
    assert_eq!(evidence.outcome, "failed");
    assert_eq!(evidence.exit_code, Some(3));
    assert_eq!(evidence.output.as_deref(), Some("oops"));
    assert_eq!(evidence.command.as_deref(), Some("echo oops >&2; exit 3"));
}

#[test]
fn a_dispatched_harness_attempt_records_its_session_and_duration() {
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
    #[derive(Clone)]
    struct SessionHarness;
    impl Harness for SessionHarness {
        fn run(&mut self, request: &StepRequest) -> Result<StepOutcome> {
            *request
                .session
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(crate::harness::SessionRecord {
                    harness: "fake".to_owned(),
                    session: "ses-evidence".to_owned(),
                    status: "done".to_owned(),
                    text: "finished".to_owned(),
                    agent: None,
                });
            std::thread::sleep(std::time::Duration::from_millis(10));
            Ok(StepOutcome::Done {
                wrote: Vec::new(),
                text: "finished".to_owned(),
            })
        }
    }
    let mut config = RunnerConfig::new(&issue, workflow, SessionHarness);
    config.workdir = dir.path().to_path_buf();
    config.max_attempts = 1;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    let evidence = crate::evidence::StepEvidence::read(&issue.join("steps/code.md"))
        .expect("the harness attempt wrote evidence");
    assert_eq!(evidence.kind, "harness");
    assert_eq!(evidence.outcome, "done");
    assert_eq!(evidence.session.as_deref(), Some("ses-evidence"));
    assert!(
        evidence.duration_ms >= 10,
        "the measured duration is kept: {}",
        evidence.duration_ms
    );
    assert_eq!(
        evidence.output, None,
        "a harness has no gate output section"
    );
}

#[test]
fn an_inline_harness_attempt_records_its_session_and_duration() {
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
    #[derive(Clone)]
    struct InlineHarness;
    impl Harness for InlineHarness {
        fn run(&mut self, request: &StepRequest) -> Result<StepOutcome> {
            *request
                .session
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(crate::harness::SessionRecord {
                    harness: "fake".to_owned(),
                    session: "ses-inline".to_owned(),
                    status: "done".to_owned(),
                    text: "finished inline".to_owned(),
                    agent: None,
                });
            std::thread::sleep(std::time::Duration::from_millis(10));
            Ok(StepOutcome::Done {
                wrote: Vec::new(),
                text: "finished inline".to_owned(),
            })
        }
    }
    let mut config = RunnerConfig::new(&issue, workflow.clone(), InlineHarness);
    config.workdir = dir.path().to_path_buf();
    config.max_attempts = 1;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    let step = workflow.step("code").cloned().expect("the step");

    let outcome = runner
        .run_step_inner(&step, None, "code")
        .expect("the inline step runs");
    assert!(matches!(outcome, StepRun::Done), "the inline step finished");

    let evidence = crate::evidence::StepEvidence::read(&issue.join("steps/code.md"))
        .expect("the inline harness wrote evidence");
    assert_eq!(evidence.kind, "harness");
    assert_eq!(evidence.outcome, "done");
    assert_eq!(evidence.session.as_deref(), Some("ses-inline"));
    assert!(evidence.duration_ms >= 10, "{}", evidence.duration_ms);
}

#[test]
fn a_failed_inline_harness_attempt_records_its_blocked_outcome() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "fix"
kind = "harness"
skill = "code"
"#,
    );
    #[derive(Clone)]
    struct BlockedHarness;
    impl Harness for BlockedHarness {
        fn run(&mut self, _request: &StepRequest) -> Result<StepOutcome> {
            Ok(StepOutcome::Blocked {
                reason: "could not finish".to_owned(),
            })
        }
    }
    let mut config = RunnerConfig::new(&issue, workflow.clone(), BlockedHarness);
    config.workdir = dir.path().to_path_buf();
    config.max_attempts = 1;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    let step = workflow.step("fix").cloned().expect("the step");

    let outcome = runner
        .run_step_inner(&step, None, "fix")
        .expect("the inline step runs");
    assert!(
        matches!(outcome, StepRun::Blocked),
        "the inline step blocked"
    );

    let evidence = crate::evidence::StepEvidence::read(&issue.join("steps/fix.md"))
        .expect("the failed inline attempt wrote evidence");
    assert_eq!(evidence.outcome, "blocked");
}

#[test]
fn a_prompt_names_the_issue_folder_by_its_absolute_path() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    fs::write(
        issue.join("issues/01-first.md"),
        task_text(1, "First task", "ready-for-agent"),
    )
    .expect("task");
    let mut harness = FakeHarness::new();
    harness.script(
        "review",
        Scripted::Done {
            files: vec![(
                issue.join("review-01.md"),
                "---\nverdict: ready\n---\n\n# Review 01\n".to_owned(),
            )],
            text: "reviewed".to_owned(),
        },
    );
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "review"
kind = "harness"
skill = "review"
per_task = true
produces = "review.md"
"#,
    );
    // The CLI may hand the engine the issue folder as the person typed it,
    // relative to the repository root, while per-task sessions run in a
    // worktree. The prompt must still name the main checkout's issue folder.
    let relative_issue = relative_to_current_dir(&issue);
    assert!(
        relative_issue.is_relative(),
        "the test issues a relative path: {}",
        relative_issue.display()
    );
    let mut config = RunnerConfig::new(&relative_issue, workflow, harness);
    config.workdir = dir.path().to_path_buf();
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    let absolute_issue = issue.canonicalize().expect("canonical issue folder");
    let prompt = &runner.harness().calls()[0].prompt;
    assert!(
        prompt.contains(&format!(
            "The issue folder is {}.",
            absolute_issue.display()
        )),
        "the prompt names the absolute issue folder: {prompt}"
    );
    assert!(
        prompt.contains(&format!(
            "Its file is {}.",
            absolute_issue.join("issues/01-first.md").display()
        )),
        "the task file is named through the absolute issue folder: {prompt}"
    );
}

#[test]
fn a_per_task_prompt_names_its_numbered_artifact_in_both_paragraphs() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    fs::write(
        issue.join("issues/01-first.md"),
        task_text(1, "First task", "ready-for-agent"),
    )
    .expect("task");
    let mut harness = FakeHarness::new();
    harness.script(
        "review",
        Scripted::Done {
            files: vec![(issue.join("review-01.md"), "# Review 01\n".to_owned())],
            text: "reviewed".to_owned(),
        },
    );
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "review"
kind = "harness"
skill = "review"
per_task = true
produces = "review.md"
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = dir.path().to_path_buf();
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    let prompt = &runner.harness().calls()[0].prompt;
    assert!(
        prompt.contains("Write the result to `review-01.md`"),
        "the result paragraph names the numbered artifact: {prompt}"
    );
    assert!(
        prompt.contains("Then stop without writing review-01.md"),
        "the question paragraph names the same numbered artifact: {prompt}"
    );
    assert!(
        prompt.contains("ask-review-task-01.md"),
        "the per-task question path is named: {prompt}"
    );
}

#[test]
fn a_harness_error_with_a_blocked_edge_takes_no_edge() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let calls = Arc::new(Mutex::new(Vec::new()));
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
id = "review"
kind = "harness"
skill = "review"
depends_on = ["analyze"]
edges = [{ to = "analyze", when = "blocked", max = 1 }]
"#,
    );
    let mut config = RunnerConfig::new(
        &issue,
        workflow,
        MixedHarness {
            calls: Arc::clone(&calls),
        },
    );
    config.max_attempts = 1;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    assert_eq!(
        *calls.lock().expect("calls lock"),
        vec!["analyze".to_owned(), "review".to_owned()],
        "the transport error did not send the work back to analyze"
    );
    let record = run_md(&issue);
    assert!(
        record
            .body
            .contains("| review | - | 1 | sent-back:analyze:blocked |")
            == false,
        "a transport error is not a session's blocked report:\n{}",
        record.body
    );
    assert!(
        record.body.contains("| review | - | 1 | blocked |"),
        "{}",
        record.body
    );
    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
    assert!(repair.contains("the door call failed"), "{repair}");
    assert!(
        repair.contains("step: review"),
        "the failed attempt is the session's own: {repair}"
    );
}

#[test]
fn a_harness_prompt_names_the_task_branch_gates_and_the_flow_env() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    fs::write(
        issue.join("issues/01-first.md"),
        task_text(1, "First task", "ready-for-agent"),
    )
    .expect("task");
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

[env]
PATH = "/flow/bin"
DOTNET_CLI_TELEMETRY_OPTOUT = "1"

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true

[[step]]
id = "format"
kind = "gate"
command = "true"
per_task = true

[[step]]
id = "test"
kind = "gate"
command = "true"
per_task = true

[[step]]
id = "bump"
kind = "gate"
command = "true"
per_task = false
"#,
    );
    let format_step = workflow.step("format").cloned().expect("format");
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = dir.path().to_path_buf();
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    let gate = runner.gate_for(&format_step).expect("the gate");
    assert_eq!(
        gate.env,
        vec![
            ("DOTNET_CLI_TELEMETRY_OPTOUT".to_owned(), "1".to_owned()),
            ("PATH".to_owned(), "/flow/bin".to_owned()),
        ],
        "the workflow's env table reaches the gate, sorted by key"
    );
    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    let prompt = &runner.harness().calls()[0].prompt;
    assert!(
        prompt.contains("- `format`: `true`") && prompt.contains("- `test`: `true`"),
        "the prompt names every enabled task-branch gate command: {prompt}"
    );
    assert!(
        !prompt.contains("- `bump`: `true`"),
        "a run-wide gate is not a task-branch check: {prompt}"
    );
    assert!(
        prompt.contains("`PATH`") && prompt.contains("`DOTNET_CLI_TELEMETRY_OPTOUT`"),
        "the prompt names the environment keys the gates run with: {prompt}"
    );
    assert!(
        !prompt.contains("/flow/bin")
            && !prompt.contains("PATH=/flow/bin")
            && !prompt.contains("DOTNET_CLI_TELEMETRY_OPTOUT=1"),
        "the prompt never carries a `[env]` value: {prompt}"
    );
}

#[test]
fn a_gate_that_cannot_start_takes_no_gate_failed_edge() {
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
id = "test"
kind = "gate"
command = "true"
cwd = "missing-dir"
timeout_secs = 5
depends_on = ["analyze"]
edges = [{ to = "analyze", when = "gate_failed", max = 1 }]
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.workdir = dir.path().to_path_buf();
    config.max_attempts = 1;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    assert_eq!(
        runner.harness().calls().len(),
        1,
        "the gate's spawn error did not send the work back to analyze"
    );
    let record = run_md(&issue);
    assert!(
        !record.body.contains("sent-back:analyze:gate_failed"),
        "{}",
        record.body
    );
    assert!(
        record.body.contains("| test | - | 1 | failed |"),
        "{}",
        record.body
    );
    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
    assert!(repair.contains("not a directory"), "{repair}");
}

#[test]
fn a_panicking_worker_leaves_no_running_entry_and_a_blocked_note() {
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
    let mut config = RunnerConfig::new(&issue, workflow, PanickingHarness);
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    let error = runner.run().expect_err("the panicking worker is an error");
    assert!(error.to_string().contains("panicked"), "{error}");
    let record = run_md(&issue);
    assert_eq!(record.front.get("status"), Some("blocked"));
    assert_eq!(
        record.front.get("running"),
        None,
        "a dead worker's name must not stay under `running:`"
    );
    assert!(
        record.body.contains("**Run stopped:**") && record.body.contains("a step worker panicked"),
        "the record states why the run stopped: {}",
        record.body
    );
}

#[test]
fn an_inline_step_error_clears_running_and_records_the_failure() {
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
skill = "not-a-shipped-skill"
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    let step = runner.workflow.step("code").cloned().expect("code step");

    let error = match runner.run_step(&step, None) {
        Ok(_) => panic!("the missing skill is an inline step error"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("not-a-shipped-skill"), "{error}");
    let record = run_md(&issue);
    assert_eq!(record.front.get("status"), Some("blocked"));
    assert_eq!(
        record.front.get("running"),
        None,
        "no dead inline name stays under `running:`"
    );
    assert!(
        record.body.contains("**Run stopped:**") && record.body.contains("not-a-shipped-skill"),
        "the failure note names the error: {}",
        record.body
    );
}

#[test]
fn an_unavailable_door_waits_without_spending_an_attempt() {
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
    let mut harness = FakeHarness::new();
    harness.script(
        "code",
        Scripted::Done {
            files: Vec::new(),
            text: "coded".to_owned(),
        },
    );
    let mut config: RunnerConfig<FakeHarness> = RunnerConfig::with_factory(
        &issue,
        workflow.clone(),
        ToggleFactory {
            unavailable: Arc::new(AtomicBool::new(true)),
            harness: FakeHarness::new(),
        },
    );
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    let record = run_md(&issue);
    assert_eq!(record.front.get("status"), Some("waiting"));
    assert_eq!(
        record.front.get("waiting_for"),
        Some("warp-agent"),
        "the record says the wait is on warp-agent, not a person"
    );
    assert_eq!(record.front.get("running"), None);
    assert!(
        record.body.contains("warp-agent door") && record.body.contains("missing or empty"),
        "the note names the door: {}",
        record.body
    );
    assert!(
        !record.body.contains("| code |"),
        "no attempt row is written while the door is unavailable: {}",
        record.body
    );
    assert!(
        !issue.join("repairs").exists(),
        "an unavailable door writes no repair"
    );
    assert!(
        !issue.join("steps/code.md").exists(),
        "an unavailable door spends no attempt, so it writes no evidence"
    );
    drop(runner);

    let mut config: RunnerConfig<FakeHarness> = RunnerConfig::with_factory(
        &issue,
        workflow,
        ToggleFactory {
            unavailable: Arc::new(AtomicBool::new(false)),
            harness,
        },
    );
    config.log = Box::new(MemoryLog::new());
    let mut resumed = Runner::resume(config).expect("resume");
    assert_eq!(resumed.run().expect("resumed run"), RunStatus::Done);
    assert_eq!(
        run_rows(&issue),
        vec!["code - 1 done"],
        "the resumed step starts at attempt 1, not 2: {}",
        run_md(&issue).body
    );
    assert_eq!(
        run_md(&issue).front.get("waiting_for"),
        None,
        "the warning marker is gone once the door answers"
    );
}

#[test]
fn an_unavailable_door_never_fires_a_blocked_edge() {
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
edges = [{ to = "review", when = "blocked", max = 1 }]

[[step]]
id = "review"
kind = "harness"
skill = "review"
depends_on = ["code"]
"#,
    );
    let mut config: RunnerConfig<FakeHarness> = RunnerConfig::with_factory(
        &issue,
        workflow.clone(),
        ToggleFactory {
            unavailable: Arc::new(AtomicBool::new(true)),
            harness: FakeHarness::new(),
        },
    );
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    let record = run_md(&issue);
    assert!(
        !record.body.contains("sent-back:"),
        "an unavailable door is not a blocked report: {}",
        record.body
    );
    assert!(!record.body.contains("| code |"), "{}", record.body);
    assert!(!record.body.contains("| review |"), "{}", record.body);
    assert!(!issue.join("repairs").exists());
    drop(runner);

    let mut harness = FakeHarness::new();
    harness.script(
        "code",
        Scripted::Done {
            files: Vec::new(),
            text: "coded".to_owned(),
        },
    );
    harness.script(
        "review",
        Scripted::Done {
            files: Vec::new(),
            text: "reviewed".to_owned(),
        },
    );
    let mut config: RunnerConfig<FakeHarness> = RunnerConfig::with_factory(
        &issue,
        workflow,
        ToggleFactory {
            unavailable: Arc::new(AtomicBool::new(false)),
            harness,
        },
    );
    config.log = Box::new(MemoryLog::new());
    let mut resumed = Runner::resume(config).expect("resume");
    assert_eq!(resumed.run().expect("resumed run"), RunStatus::Done);
    assert_eq!(
        run_rows(&issue),
        vec!["code - 1 done", "review - 1 done"],
        "the wait consumed no attempt and took no edge: {}",
        run_md(&issue).body
    );
}

#[test]
fn a_harness_reporting_the_door_unavailable_waits() {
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
    let mut config = RunnerConfig::new(&issue, workflow, DoorUnavailableHarness);
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    let record = run_md(&issue);
    assert_eq!(record.front.get("status"), Some("waiting"));
    assert_eq!(
        record.front.get("waiting_for"),
        Some("warp-agent"),
        "a harness that reports the unavailable door records the same wait"
    );
    assert!(record.body.contains("warp-agent door"), "{}", record.body);
    assert!(!record.body.contains("| code |"), "{}", record.body);
    assert!(!issue.join("repairs").exists());
}

#[test]
fn a_mid_session_transport_loss_is_a_failed_attempt_not_a_wait() {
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
    let mut config = RunnerConfig::new(&issue, workflow, FailingHarness);
    config.max_attempts = 1;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let record = run_md(&issue);
    assert_eq!(record.front.get("status"), Some("blocked"));
    assert!(
        record.body.contains("| code | - | 1 | blocked |"),
        "{}",
        record.body
    );
    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
    assert!(
        repair.contains("the door connection closed"),
        "the failed attempt's repair names the transport loss: {repair}"
    );
}

#[test]
fn an_mcp_disable_refusal_blocks_after_one_attempt_without_spending_the_budget() {
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
harness = "dsh"
disable_mcp = true
"#,
    );
    let run_dir = TempDir::new();
    let issue_path = issue(&run_dir);
    let mut config = RunnerConfig::new(&issue_path, workflow.clone(), McpRefusedHarness);
    config.max_attempts = 3;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let record = run_md(&issue_path);
    let blocked_rows = record
        .body
        .lines()
        .filter(|line| line.starts_with("| code | - |") && line.contains("| blocked |"))
        .count();
    assert_eq!(
        blocked_rows, 1,
        "a deterministic mcp_set refusal never burns three attempts: {record}"
    );
    assert!(issue_path.join("repairs/01.md").is_file());
    assert!(
        !issue_path.join("repairs/02.md").exists(),
        "only one repair is written for the deterministic refusal"
    );
    let repair = fs::read_to_string(issue_path.join("repairs/01.md")).expect("repair");
    assert!(repair.contains("Disable MCP"), "{repair}");

    let inline_dir = TempDir::new();
    let inline_issue = issue(&inline_dir);
    let mut inline_config = RunnerConfig::new(&inline_issue, workflow, McpRefusedHarness);
    inline_config.max_attempts = 3;
    inline_config.log = Box::new(MemoryLog::new());
    let mut inline_runner = Runner::new(inline_config).expect("inline runner");
    let step = inline_runner.workflow.step("code").cloned().expect("step");
    let outcome = inline_runner
        .run_step(&step, None)
        .expect("inline refusal blocks cleanly");
    assert!(matches!(outcome, StepRun::Blocked));
    let inline_record = run_md(&inline_issue);
    assert_eq!(
        inline_record
            .body
            .lines()
            .filter(|line| line.starts_with("| code | - |") && line.contains("| blocked |"))
            .count(),
        1,
        "inline refusal also records one attempt only: {inline_record}"
    );
}

#[test]
fn a_flow_agent_fallback_is_recorded_in_the_run_and_the_evidence() {
    const AGENT: &str = "warp-flow-demo-flow-7f3a01";
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(&format!(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
agent = "{AGENT}"
"#
    ));
    let mut policy = crate::isolation::Policy::base("implement", AGENT, vec!["code".to_owned()]);
    policy.revision = 1;

    #[derive(Clone)]
    struct DefaultAgentHarness;
    impl Harness for DefaultAgentHarness {
        fn run(&mut self, request: &StepRequest) -> Result<StepOutcome> {
            *request
                .session
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(crate::harness::SessionRecord {
                    harness: "fake".to_owned(),
                    session: "ses-fallback".to_owned(),
                    status: "done".to_owned(),
                    text: "finished".to_owned(),
                    agent: None,
                });
            Ok(StepOutcome::Done {
                wrote: Vec::new(),
                text: "finished".to_owned(),
            })
        }
    }

    let mut config = RunnerConfig::new(&issue, workflow.clone(), DefaultAgentHarness);
    config.workdir = dir.path().to_path_buf();
    config.policy = Some(policy.clone());
    config.max_attempts = 1;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    let record = run_md(&issue);
    assert_eq!(
        record.front.get("policy").map(str::to_owned),
        Some(format!("{AGENT}@1"))
    );
    assert_eq!(
        record.front.get("agent_fallback"),
        Some("code=warp-flow-demo-flow-7f3a01")
    );
    let evidence =
        crate::evidence::StepEvidence::read(&issue.join("steps/code.md")).expect("evidence");
    assert_eq!(evidence.agent, None);
    assert_eq!(evidence.agent_requested.as_deref(), Some(AGENT));
    assert_eq!(
        evidence.agent_fallback.as_deref(),
        Some(crate::harness::AGENT_FALLBACK_NOT_INSTALLED)
    );
    assert!(issue.join("attempts/code-a1.md").is_file());
    let session = Document::read(issue.join("sessions/code.md")).expect("session record");
    assert!(
        session.front.get("agent").is_none(),
        "no agent was used, so none is claimed"
    );

    // A resume keeps the warning in the run record.
    drop(runner);
    let mut config = RunnerConfig::new(&issue, workflow, DefaultAgentHarness);
    config.workdir = dir.path().to_path_buf();
    config.policy = Some(policy);
    config.log = Box::new(MemoryLog::new());
    let runner = Runner::resume(config).expect("resume");
    runner.write_run().expect("rewrite the record");
    let record = run_md(&issue);
    assert_eq!(
        record.front.get("agent_fallback"),
        Some("code=warp-flow-demo-flow-7f3a01")
    );
}

#[test]
fn a_named_flow_agent_is_recorded_without_a_fallback() {
    const AGENT: &str = "warp-flow-demo-flow-7f3a01";
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(&format!(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
agent = "{AGENT}"
"#
    ));
    let mut policy = crate::isolation::Policy::base("implement", AGENT, vec!["code".to_owned()]);
    policy.revision = 1;
    #[derive(Clone)]
    struct NamedAgentHarness;
    impl Harness for NamedAgentHarness {
        fn run(&mut self, request: &StepRequest) -> Result<StepOutcome> {
            *request
                .session
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(crate::harness::SessionRecord {
                    harness: "fake".to_owned(),
                    session: "ses-agent".to_owned(),
                    status: "done".to_owned(),
                    text: "finished".to_owned(),
                    agent: Some(AGENT.to_owned()),
                });
            Ok(StepOutcome::Done {
                wrote: Vec::new(),
                text: "finished".to_owned(),
            })
        }
    }
    let mut config = RunnerConfig::new(&issue, workflow, NamedAgentHarness);
    config.workdir = dir.path().to_path_buf();
    config.policy = Some(policy);
    config.max_attempts = 1;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    let record = run_md(&issue);
    assert!(
        record.front.get("agent_fallback").is_none(),
        "the agent ran as itself, so there is no fallback"
    );
    let evidence =
        crate::evidence::StepEvidence::read(&issue.join("steps/code.md")).expect("evidence");
    assert_eq!(evidence.agent.as_deref(), Some(AGENT));
    assert_eq!(evidence.agent_requested, None);
    assert_eq!(evidence.agent_fallback, None);
    let session = Document::read(issue.join("sessions/code.md")).expect("session record");
    assert_eq!(session.front.get("agent"), Some(AGENT));
}

fn run_rows(issue: &Path) -> Vec<String> {
    run_md(issue)
        .body
        .lines()
        .filter(|line| line.starts_with('|'))
        .map(|line| line.split('|').map(str::trim).collect::<Vec<_>>())
        .filter(|cells| cells.len() == 7 && cells[1] != "Step" && cells[1] != "---")
        .filter(|cells| !cells[1].chars().all(|character| character == '-'))
        .map(|cells| format!("{} {} {} {}", cells[1], cells[2], cells[3], cells[4]))
        .collect()
}

#[test]
fn inline_harness_transport_error_keeps_session_record() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "fix"
kind = "harness"
skill = "code"
"#,
    );
    #[derive(Clone)]
    struct SessionThenErrorHarness;
    impl Harness for SessionThenErrorHarness {
        fn run(&mut self, request: &StepRequest) -> Result<StepOutcome> {
            *request
                .session
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(SessionRecord {
                harness: "fake".to_owned(),
                session: "ses-after-error".to_owned(),
                status: "blocked".to_owned(),
                text: "session state before the stream dropped".to_owned(),
                agent: None,
            });
            Err(Error::Harness(
                "the stream closed after the session ran".to_owned(),
            ))
        }
    }
    let mut config = RunnerConfig::new(&issue, workflow.clone(), SessionThenErrorHarness);
    config.workdir = dir.path().to_path_buf();
    config.max_attempts = 1;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    let step = workflow.step("fix").cloned().expect("step");

    let outcome = runner.run_step(&step, None).expect("inline run_step");
    assert!(matches!(outcome, StepRun::Blocked));

    let session = Document::read(issue.join("sessions/fix.md")).expect("session record written");
    assert_eq!(session.front.get("session"), Some("ses-after-error"));
    assert!(issue.join("attempts/fix-a1-session.md").is_file());
    for path in ["steps/fix.md", "attempts/fix-a1.md"] {
        let evidence = crate::evidence::StepEvidence::read(&issue.join(path))
            .unwrap_or_else(|e| panic!("{path} reads: {e}"));
        assert_eq!(evidence.outcome, "blocked", "{path}");
        assert_eq!(
            evidence.session.as_deref(),
            Some("ses-after-error"),
            "{path} carries the session id"
        );
    }
}

#[test]
fn inline_session_blocked_fires_blocked_edge_within_budget_only() {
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
id = "resolve"
kind = "harness"
skill = "code"
depends_on = ["code"]
edges = [{ to = "code", when = "blocked", max = 1 }]
"#,
    );
    #[derive(Clone)]
    struct BlockedSessionHarness;
    impl Harness for BlockedSessionHarness {
        fn run(&mut self, _request: &StepRequest) -> Result<StepOutcome> {
            Ok(StepOutcome::Blocked {
                reason: "the resolver could not resolve".to_owned(),
            })
        }
    }

    let dir = TempDir::new();
    let issue_dir = issue(&dir);
    let mut config = RunnerConfig::new(&issue_dir, workflow.clone(), BlockedSessionHarness);
    config.max_attempts = 3;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    let step = workflow.step("resolve").cloned().expect("step");

    // Round 1 is within the edge budget: the blocked edge fires and the work
    // goes back to `code` rather than being swallowed as an ordinary failure.
    let first = runner.run_step(&step, None).expect("first inline run");
    assert!(matches!(first, StepRun::Looped), "blocked edge looped");
    let rows = run_rows(&issue_dir);
    assert_eq!(
        rows.iter()
            .filter(|row| row.contains("sent-back:code:blocked"))
            .count(),
        1,
        "{rows:?}"
    );

    // Round 2 exceeds the edge's budget (`max = 1`): the edge never fires
    // again and the budget exhaustion stops the run.
    let second = runner.run_step(&step, None).expect("second inline run");
    assert!(
        matches!(
            second,
            StepRun::Stopped(RunStatus::Blocked) | StepRun::Blocked
        ),
        "budget exhaustion stops the run"
    );
    assert_eq!(runner.status(), RunStatus::Blocked);
    let rows = run_rows(&issue_dir);
    assert_eq!(
        rows.iter()
            .filter(|row| row.contains("sent-back:code:blocked"))
            .count(),
        1,
        "the spent edge never fires a second round: {rows:?}"
    );

    // A transport/spawn `Err` inline is `Attempt::Failed`, not session
    // `Blocked`, and never takes the `blocked` edge.
    let dir2 = TempDir::new();
    let issue2 = issue(&dir2);
    let mut config = RunnerConfig::new(&issue2, workflow, FailingHarness);
    config.max_attempts = 2;
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    let step2 = runner.workflow.step("resolve").cloned().expect("step");
    let outcome = runner.run_step(&step2, None).expect("transport fail run");
    assert!(matches!(outcome, StepRun::Blocked));
    assert!(
        !run_md(&issue2).body.contains("sent-back"),
        "transport error never fires blocked edge:\n{}",
        run_md(&issue2).body
    );
}

#[test]
fn summary_write_guard_refuses_run_pin_and_policy_targets() {
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "report"
kind = "summary"
"#,
    );
    for produces in [
        "workflow.toml",
        "run.md",
        "./sub/../workflow.toml",
        "agents/warp-flow-demo-implement-abcdef.toml",
    ] {
        let dir = TempDir::new();
        let issue = issue(&dir);
        let pin = issue.join("workflow.toml");
        fs::write(&pin, "SENTINEL PIN BYTES\n").expect("sentinel pin");
        let agents_dir = issue.join("agents");
        fs::create_dir_all(&agents_dir).expect("agents dir");
        let policy_file = agents_dir.join("warp-flow-demo-implement-abcdef.toml");
        fs::write(&policy_file, "SENTINEL POLICY\n").expect("sentinel policy");
        let mut config = RunnerConfig::new(&issue, workflow.clone(), FakeHarness::new());
        config.log = Box::new(MemoryLog::new());
        let mut runner = Runner::new(config).expect("runner");
        for candidate in runner.workflow.steps.iter_mut() {
            if candidate.kind == StepKind::Summary {
                candidate.produces = Some(produces.to_owned());
            }
        }
        let outcome = runner.run().expect("summary run completes driving");
        assert_eq!(
            outcome,
            RunStatus::Blocked,
            "{produces}: reserved target blocks instead of overwriting"
        );
        assert_eq!(
            fs::read_to_string(&pin).expect("pin readable"),
            "SENTINEL PIN BYTES\n",
            "{produces}: pin never overwritten"
        );
        assert_eq!(
            fs::read_to_string(&policy_file).expect("policy readable"),
            "SENTINEL POLICY\n",
            "{produces}: pinned policy never overwritten"
        );
        // `run.md` is still the engine's own parseable record with its log table.
        let record = run_md(&issue);
        assert_eq!(record.front.get("status"), Some("blocked"));

        assert!(
            runner.refresh_summary().is_err(),
            "{produces}: refresh_summary also refuses the reserved target"
        );
        assert_eq!(
            fs::read_to_string(&pin).expect("pin readable"),
            "SENTINEL PIN BYTES\n"
        );
        assert_eq!(
            fs::read_to_string(&policy_file).expect("policy readable"),
            "SENTINEL POLICY\n"
        );
    }
}

#[test]
fn late_done_report_after_non_ancestor_edge_never_completes_span_in_any_order() {
    use std::collections::BTreeMap;

    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "target"
kind = "harness"
skill = "code"
depends_on = []

[[step]]
id = "b"
kind = "harness"
skill = "code"
depends_on = ["target"]

[[step]]
id = "a"
kind = "harness"
skill = "code"
depends_on = []
produces = "verdict-a.md"
edges = [{ to = "target", when = "verdict_changes", max = 2 }]
"#,
    );

    for a_first in [true, false] {
        let dir = TempDir::new();
        let issue = issue(&dir);
        let mut config = RunnerConfig::new(&issue, workflow.clone(), FakeHarness::new());
        config.log = Box::new(MemoryLog::new());
        let mut runner = Runner::new(config).expect("runner");

        let target_step = runner
            .workflow
            .step("target")
            .cloned()
            .expect("target step");
        runner.mark_done(&target_step, None);
        runner
            .record_row(&target_step, None, 1, "done")
            .expect("target done row");

        fs::write(
            issue.join("verdict-a.md"),
            "---\nverdict: changes\n---\n\n# Review A\n",
        )
        .expect("verdict artifact");
        let batch_floor = runner.rows.len();
        let make_report = |id: &str| StepReport {
            step: id.to_owned(),
            task: None,
            attempt: 1,
            failure_outcome: FailureOutcome::Blocked,
            result: Ok(StepOutcome::Done {
                wrote: Vec::new(),
                text: "done".to_owned(),
            }),
            session: None,
            questions_before: Some(BTreeMap::new()),
            artifact_before: None,
            evidence: AttemptEvidence::default(),
        };
        let report_a = make_report("a");
        let report_b = make_report("b");
        if a_first {
            runner
                .apply_report(report_a, batch_floor)
                .expect("apply a report");
            runner
                .apply_report(report_b, batch_floor)
                .expect("apply b late report");
        } else {
            runner
                .apply_report(report_b, batch_floor)
                .expect("apply b report");
            runner
                .apply_report(report_a, batch_floor)
                .expect("apply a report after b");
        }

        assert!(
            !runner.done.contains("b") && !runner.done.contains("target"),
            "a_first={a_first}: B was un-completed by A's edge and must stay un-completed"
        );
        let document = run_md(&issue);
        let replay = replay_run(&runner.workflow, &document, 0);
        assert_eq!(
            replay.done, runner.done,
            "a_first={a_first}: replay and memory must agree on done set"
        );
        assert!(!replay.done.contains("b") && !replay.done.contains("target"));

        // A fresh dispatch of `b` AFTER the send-back is a new job and does
        // satisfy the span normally.
        let next_batch_floor = runner.rows.len();
        runner
            .apply_report(make_report("b"), next_batch_floor)
            .expect("apply fresh b report");
        assert!(runner.done.contains("b"));
        let replay = replay_run(&runner.workflow, &run_md(&issue), 0);
        assert!(
            replay.done.contains("b"),
            "a later re-run of B completes again"
        );
    }
}
