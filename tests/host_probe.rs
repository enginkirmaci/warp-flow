//! Headless probes for the engine host: the real engine loop behind the host's
//! worker thread, driven by a fake harness and a fake driver so the probe never
//! needs warp-agent on this machine.
//!
//! What is proved on disk: a start writes `run.md`; a pause stops before the
//! next step and records `paused`; a resume finishes the run; an abandon records
//! `abandoned`; a second start for the same repository is refused. What is
//! proved in memory: the log ring's cap and order, and the snapshot S4b will
//! publish on the door.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use warp_flow::host::{self, AnswerOutcome, Driver, DriverContext, Host, LogRing, Phase};
use warp_flow_core::harness::{Harness, StepOutcome, StepRequest};
use warp_flow_core::run::{RunStatus, Runner};
use warp_flow_core::{Document, Error};

/// A temp directory that removes itself.
struct ScratchDir {
    path: PathBuf,
}

impl ScratchDir {
    fn new(name: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "warp-flow-host-probe-{name}-{}-{nanos}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("probe directory");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

const WORKFLOW: &str = r#"
schema = 3
name = "probe"
revision = 1

[[step]]
id = "work"
kind = "harness"
skill = "code"

[[step]]
id = "check"
kind = "gate"
command = "touch checked.txt"
cwd = "."
timeout_secs = 30
depends_on = ["work"]
"#;

const QUESTION_WORKFLOW: &str = r#"
schema = 3
name = "probe"
revision = 1

[[step]]
id = "ask"
kind = "question"
"#;

/// A question that sends a rejected plan back to the step that wrote it.
const PLAN_REWORK_WORKFLOW: &str = r#"
schema = 3
name = "probe"
revision = 1

[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"

[[step]]
id = "approve-plan"
kind = "question"

[[step.edges]]
to = "analyze"
when = "answer_no"
max = 2
"#;

/// A gate that always fails, for the attempt-budget probe: the run spends its
/// whole budget in one worker and writes one repair per attempt.
const FAILING_GATE_WORKFLOW: &str = r#"
schema = 3
name = "probe"
revision = 1

[[step]]
id = "check"
kind = "gate"
command = "exit 1"
cwd = "."
timeout_secs = 30
"#;

/// A gate-only flow naming `name` at `revision`, whose command is `command`.
/// The host fixtures run it with the repository root as the working directory.
fn flow(name: &str, revision: u32, command: &str) -> String {
    format!(
        r#"
schema = 3
name = "{name}"
revision = {revision}

[[step]]
id = "check"
kind = "gate"
command = "{command}"
cwd = "."
timeout_secs = 30
"#
    )
}

/// A gate-only flow whose one step touches `marker` inside the probe issue
/// folder, proving which graph ran without dirtying the working tree outside
/// `.scratch/`.
fn marker_flow(name: &str, revision: u32, marker: &str) -> String {
    flow(name, revision, &format!("touch .scratch/demo/{marker}"))
}

/// One committed repository with an issue folder.
struct Fixture {
    _scratch: ScratchDir,
    repo: PathBuf,
    issue: PathBuf,
}

impl Fixture {
    fn new(name: &str, workflow: &str) -> Self {
        Self::with_flows(name, Some(workflow), &[])
    }

    /// A committed repository with one issue folder carrying `pinned` when
    /// given, and repository flow files under `.flow/` named by their file
    /// name. An unpinned issue resolves the seeded flows at start.
    fn with_flows(name: &str, pinned: Option<&str>, flows: &[(&str, &str)]) -> Self {
        let scratch = ScratchDir::new(name);
        let repo = scratch.path().join("repo");
        fs::create_dir(&repo).expect("repository directory");
        run_git(&repo, &["init", "--initial-branch=main", "--quiet"]);
        run_git(&repo, &["config", "user.email", "engine@example.com"]);
        run_git(&repo, &["config", "user.name", "Engine Probe"]);
        run_git(&repo, &["config", "commit.gpgsign", "false"]);
        fs::create_dir_all(warp_flow_core::layout::dir(&repo)).expect("the .flow folder");
        fs::write(repo.join("readme.md"), "probe\n").expect("readme");

        let issue = repo.join(".scratch/demo");
        fs::create_dir_all(issue.join("issues")).expect("issue folder");
        if let Some(workflow) = pinned {
            fs::write(warp_flow_core::layout::pinned_workflow(&issue), workflow)
                .expect("workflow.toml");
        }
        for (file, contents) in flows {
            let path = match file.strip_suffix(".toml") {
                Some("workflow") => warp_flow_core::layout::workflow_file(&repo),
                Some(id) => warp_flow_core::layout::named_flow_file(&repo, id),
                None => panic!("`{file}` is not a flow file"),
            };
            fs::create_dir_all(path.parent().expect("the flow folder")).expect("create .flow");
            fs::write(path, contents).expect("repository flow");
        }
        fs::write(
            issue.join("spec.md"),
            "---\nstatus: ready-for-agent\n---\n\n# Probe run\n\nBody.\n",
        )
        .expect("spec.md");
        fs::write(
            issue.join("issues/01-first.md"),
            "# 01: First task\n\n**What to build:** a thing.\n**Blocked by:** None\n\
             **Status:** ready-for-agent\n**Category:** feature\n\n- [ ] done\n",
        )
        .expect("task file");

        run_git(&repo, &["add", "-A"]);
        run_git(&repo, &["commit", "--quiet", "-m", "issue"]);

        let issue = issue.canonicalize().expect("canonical issue");
        Self {
            _scratch: scratch,
            repo,
            issue,
        }
    }

    /// Add a second issue folder to the same repository and commit it.
    fn add_issue(&self, id: &str, workflow: &str) -> PathBuf {
        let issue = self.repo.join(".scratch").join(id);
        fs::create_dir_all(issue.join("issues")).expect("issue folder");
        fs::write(warp_flow_core::layout::pinned_workflow(&issue), workflow)
            .expect("workflow.toml");
        fs::write(
            issue.join("spec.md"),
            "---\nstatus: ready-for-agent\n---\n\n# Second run\n\nBody.\n",
        )
        .expect("spec.md");
        run_git(&self.repo, &["add", "-A"]);
        run_git(&self.repo, &["commit", "--quiet", "-m", "second issue"]);
        issue.canonicalize().expect("canonical issue")
    }
}

/// Run one git command and fail the probe when it fails.
fn run_git(dir: &Path, args: &[&str]) {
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
}

/// The gate a probe harness blocks on, so the probe can pause or abandon a run
/// while a step is actually executing.
#[derive(Default)]
struct ProbeGate {
    started: AtomicBool,
    release: AtomicBool,
}

/// The fake harness: its one step blocks until the probe releases it.
#[derive(Clone)]
struct ProbeHarness {
    gate: Arc<ProbeGate>,
}

impl Harness for ProbeHarness {
    fn run(&mut self, _request: &StepRequest) -> warp_flow_core::Result<StepOutcome> {
        self.gate.started.store(true, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.gate.release.load(Ordering::SeqCst) {
            if Instant::now() >= deadline {
                return Err(Error::Harness(
                    "the probe harness was never released".to_owned(),
                ));
            }
            thread::sleep(Duration::from_millis(5));
        }
        Ok(StepOutcome::Done {
            wrote: Vec::new(),
            text: "probe".to_owned(),
        })
    }
}

/// The fake driver: a real [`Runner`] over [`ProbeHarness`], so the probe
/// exercises the real engine loop without warp-agent.
struct ProbeDriver {
    context: DriverContext,
    gate: Arc<ProbeGate>,
}

impl Driver for ProbeDriver {
    fn run(&mut self) -> warp_flow_core::Result<RunStatus> {
        let config = self.context.prepared.config(
            ProbeHarness {
                gate: Arc::clone(&self.gate),
            },
            Box::new(self.context.log.clone()),
            Box::new(self.context.control.clone()),
            self.context.mode.resume_reason(),
        );
        let mut runner = if self.context.mode.is_resume() {
            Runner::resume_with_factory(config)?
        } else {
            Runner::with_factory(config)?
        };
        runner.run()
    }
}

/// A factory for [`ProbeDriver`], called on the host's worker thread.
fn probe_factory(
    gate: Arc<ProbeGate>,
) -> impl Fn(DriverContext) -> warp_flow_core::Result<Box<dyn Driver + Send>> + Send + Sync + 'static
{
    move |context| {
        Ok(Box::new(ProbeDriver {
            context,
            gate: Arc::clone(&gate),
        }))
    }
}

/// A driver that writes the log and finishes, for the ring-buffer probe.
struct LoggingDriver {
    context: DriverContext,
}

impl Driver for LoggingDriver {
    fn run(&mut self) -> warp_flow_core::Result<RunStatus> {
        for index in 0..600 {
            self.context.log.push(format!("line {index}"));
        }
        Ok(RunStatus::Done)
    }
}

/// Wait until the run reaches `phase`, failing the probe after ten seconds.
fn wait_for_phase(host: &Host, issue: &Path, phase: Phase) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let now = host.phase(issue);
        if now == Some(phase) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the run did not reach {phase}, it is {now:?}"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

/// Wait until the probe harness is executing its step.
fn wait_for_harness(gate: &ProbeGate) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !gate.started.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "the harness step never started");
        thread::sleep(Duration::from_millis(5));
    }
}

/// Wait until the worker fails, and return the error it recorded.
fn wait_for_error(host: &Host, issue: &Path) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if host.phase(issue) == Some(Phase::Failed) {
            return host
                .snapshot()
                .run(issue)
                .and_then(|run| run.error.clone())
                .expect("a failed run carries its error");
        }
        assert!(
            Instant::now() < deadline,
            "the worker never failed, the phase is {:?}",
            host.phase(issue)
        );
        thread::sleep(Duration::from_millis(5));
    }
}

/// `run.md`'s status.
fn run_status(issue: &Path) -> Option<String> {
    let text = fs::read_to_string(issue.join("run.md")).ok()?;
    Document::parse(&text)
        .ok()?
        .front
        .get("status")
        .map(str::to_owned)
}

/// Replace `run.md` with a blocked record at the end of its attempt budget.
///
/// The shape is the engine's own: the attempts column carries the number of
/// windows this run has spent, and the last row is the failed attempt that
/// stopped it.
fn write_blocked_record(issue: &Path, workflow_id: &str) {
    fs::write(
        issue.join("run.md"),
        format!(
            "---\nissue: demo\nworkflow: {workflow_id}\nrevision: 1\nstatus: blocked\n\
             started: 2026-01-01T00:00:00Z\nupdated: 2026-01-01T00:05:00Z\n---\n\n\
             # Run: {workflow_id}\n\n## Log\n\n\
             | Step | Task | Attempt | Outcome | At |\n\
             | --- | --- | --- | --- | --- |\n\
             | work | - | 1 | done | 2026-01-01T00:01:00Z |\n\
             | check | - | 1 | failed | 2026-01-01T00:02:00Z |\n\n\
             **Run stopped:** step `check` failed after 1 attempt(s)\n"
        ),
    )
    .expect("the blocked record");
}

/// The engine log lines the snapshot currently carries.
fn log_tail(host: &Host, issue: &Path) -> Vec<String> {
    host.snapshot()
        .run(issue)
        .map(|run| run.log.clone())
        .unwrap_or_default()
}

#[test]
fn start_pause_resume_finishes_and_records_each_boundary() {
    let fixture = Fixture::new("pause-resume", WORKFLOW);
    let gate = Arc::new(ProbeGate::default());
    let host = Host::with_factory(probe_factory(Arc::clone(&gate)));

    host.start(&fixture.issue).expect("start");
    assert!(
        host.phase(&fixture.issue).is_some_and(Phase::is_driving),
        "the run is being driven right after start"
    );
    wait_for_harness(&gate);

    // The engine is inside the harness step; the pause can only take effect at
    // the boundary before the next step.
    host.pause(&fixture.issue).expect("pause");
    assert_eq!(
        host.phase(&fixture.issue),
        Some(Phase::Pausing),
        "the pause is requested, not yet applied"
    );
    gate.release.store(true, Ordering::SeqCst);
    wait_for_phase(&host, &fixture.issue, Phase::Paused);

    assert_eq!(run_status(&fixture.issue).as_deref(), Some("paused"));
    assert!(
        !fixture.repo.join("checked.txt").exists(),
        "the step after the boundary did not run"
    );
    assert!(
        log_tail(&host, &fixture.issue)
            .iter()
            .any(|line| line == "run paused at check"),
        "{:?}",
        log_tail(&host, &fixture.issue)
    );

    host.resume(&fixture.issue).expect("resume");
    wait_for_phase(&host, &fixture.issue, Phase::Done);
    assert_eq!(run_status(&fixture.issue).as_deref(), Some("done"));
    assert!(
        fixture.repo.join("checked.txt").is_file(),
        "the resume ran the step the pause held back"
    );
    assert!(
        host.snapshot()
            .run(&fixture.issue)
            .is_some_and(|run| run.status == Some(warp_flow::store::RunState::Done)),
        "the snapshot carries the engine's last status"
    );

    host.shutdown_within(Duration::from_secs(1));
}

#[test]
fn abandon_stops_at_a_boundary_and_records_abandoned() {
    let fixture = Fixture::new("abandon", WORKFLOW);
    let gate = Arc::new(ProbeGate::default());
    let host = Host::with_factory(probe_factory(Arc::clone(&gate)));

    host.start(&fixture.issue).expect("start");
    wait_for_harness(&gate);
    host.abandon(&fixture.issue).expect("abandon");
    gate.release.store(true, Ordering::SeqCst);
    wait_for_phase(&host, &fixture.issue, Phase::Abandoned);

    assert_eq!(run_status(&fixture.issue).as_deref(), Some("abandoned"));
    assert!(
        !fixture.repo.join("checked.txt").exists(),
        "no step ran after the abandon"
    );
    assert!(
        log_tail(&host, &fixture.issue)
            .iter()
            .any(|line| line == "run abandoned at check"),
        "{:?}",
        log_tail(&host, &fixture.issue)
    );

    host.shutdown_within(Duration::from_secs(1));
}

#[test]
fn abandoning_a_blocked_record_does_not_open_a_new_attempt_window() {
    // An abandon of a blocked run resumes the record only to write the status:
    // nobody has a worker to ask, so the host starts one whose control value is
    // already `Abandon`. That resume used to read as a retry — the engine
    // cleared `attempts` and appended a `retried:` row — so abandoning a run
    // that had spent its budget silently handed it a fresh one. The probe
    // writes a blocked record at the budget's end and proves the abandon keeps
    // both the spent attempts and the absence of a retry.
    let fixture = Fixture::new("abandon-blocked", WORKFLOW);
    write_blocked_record(&fixture.issue, "1");
    let gate = Arc::new(ProbeGate::default());
    let host = Host::with_factory(probe_factory(Arc::clone(&gate)));

    // Nothing is driving this record: the abandon takes the synthetic-resume
    // path, and the engine records it at its first step boundary.
    host.abandon(&fixture.issue).expect("abandon a blocked run");
    wait_for_phase(&host, &fixture.issue, Phase::Abandoned);
    assert_eq!(run_status(&fixture.issue).as_deref(), Some("abandoned"));

    let record = Document::read(fixture.issue.join("run.md")).expect("run.md parses");
    assert_eq!(
        record.front.get("retried"),
        None,
        "nobody pressed Retry, so the record must not claim one: {}",
        record.body
    );
    assert!(
        record.body.contains("| check | - | 1 | failed |"),
        "the spent attempt stays in the log: {}",
        record.body
    );
    assert!(
        !fixture.repo.join("checked.txt").exists(),
        "the abandon ran no step"
    );
    assert!(
        !gate.started.load(Ordering::SeqCst),
        "no harness was asked to work"
    );

    host.shutdown_within(Duration::from_secs(1));
}

#[test]
fn one_run_per_repository_is_refused_with_a_sentence() {
    let fixture = Fixture::new("one-per-repo", WORKFLOW);
    let second = fixture.add_issue("second", WORKFLOW);
    let gate = Arc::new(ProbeGate::default());
    let host = Host::with_factory(probe_factory(Arc::clone(&gate)));

    host.start(&fixture.issue).expect("start");
    let error = host.start(&fixture.issue).expect_err("second start");
    assert!(
        error.contains("already driving") && error.contains("one run per repository"),
        "{error}"
    );
    let error = host.start(&second).expect_err("second repo issue");
    assert!(error.contains("already driving"), "{error}");

    gate.release.store(true, Ordering::SeqCst);
    wt_for(&host, &fixture.issue, &[Phase::Done, Phase::Blocked]);
    host.shutdown_within(Duration::from_secs(1));
}

/// Wait for any of `phases` without failing on a particular one.
fn wt_for(host: &Host, issue: &Path, phases: &[Phase]) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !host
        .phase(issue)
        .is_some_and(|phase| phases.contains(&phase))
    {
        assert!(Instant::now() < deadline, "the run never finished");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_refused_start_carries_the_engine_message() {
    let fixture = Fixture::new("refuse", WORKFLOW);
    let host = Host::with_factory(probe_factory(Arc::new(ProbeGate::default())));

    // A dirty tree outside the issue folder is a refusal, not a warning. The
    // worker prepares, so the refusal lands in the run's phase and error.
    fs::write(fixture.repo.join("someone-elses.txt"), "work\n").expect("dirty file");
    host.start(&fixture.issue).expect("the worker starts");
    let error = wait_for_error(&host, &fixture.issue);
    assert!(error.contains("outside the issue folders"), "{error}");
    assert!(error.contains("someone-elses.txt"), "{error}");

    // A bad issue is the workflow's own words, from the same worker path.
    fs::remove_file(warp_flow_core::layout::pinned_workflow(&fixture.issue))
        .expect("remove workflow");
    run_git(&fixture.repo, &["add", "-A"]);
    run_git(&fixture.repo, &["commit", "--quiet", "-m", "break it"]);
    host.start(&fixture.issue)
        .expect("the second worker starts");
    let error = wait_for_error(&host, &fixture.issue);
    assert!(error.contains("workflow.toml"), "{error}");

    assert_eq!(
        host.snapshot().runs.len(),
        1,
        "the failed slot is replaced, not duplicated"
    );
}

#[test]
fn an_explicit_flow_on_an_unpinned_issue_is_pinned_and_run() {
    let legacy = flow("probe", 2, "touch .scratch/demo/probe.txt");
    let review = marker_flow("review", 3, "review.txt");
    let flows = [
        ("workflow.toml", legacy.as_str()),
        ("review.toml", review.as_str()),
    ];
    let fixture = Fixture::with_flows("flow-select", None, &flows);
    assert!(
        !warp_flow_core::layout::pinned_workflow(&fixture.issue).exists(),
        "the issue starts unpinned"
    );
    let host = Host::with_factory(probe_factory(Arc::new(ProbeGate::default())));

    host.start_with_flow(&fixture.issue, Some("review"))
        .expect("the selected start");
    wait_for_phase(&host, &fixture.issue, Phase::Done);

    let pin = warp_flow_core::layout::pinned_workflow(&fixture.issue);
    let pinned = warp_flow_core::graph::Workflow::read(&pin).expect("the pin reads");
    assert_eq!(pinned.name, "review");
    assert_eq!(pinned.revision, 3);
    let record = Document::read(fixture.issue.join("run.md")).expect("run.md parses");
    assert_eq!(record.front.get("workflow"), Some("review"));
    assert_eq!(record.front.get("revision"), Some("3"));
    assert!(
        fixture.issue.join("review.txt").is_file(),
        "the selected flow's step ran"
    );
    assert!(
        !fixture.issue.join("probe.txt").exists(),
        "the legacy default did not run"
    );
    assert_eq!(
        fs::read(warp_flow_core::layout::workflow_file(&fixture.repo)).expect("the legacy flow"),
        legacy.as_bytes(),
        "pinning copies the selected flow without touching its source"
    );

    host.shutdown_within(Duration::from_secs(1));
}

#[test]
fn a_host_start_without_a_selection_uses_the_default_flow() {
    let legacy = marker_flow("probe", 2, "probe.txt");
    let review = marker_flow("review", 4, "review.txt");
    let flows = [
        ("workflow.toml", legacy.as_str()),
        ("review.toml", review.as_str()),
    ];
    let fixture = Fixture::with_flows("flow-default", None, &flows);
    let host = Host::with_factory(probe_factory(Arc::new(ProbeGate::default())));

    host.start(&fixture.issue).expect("the default start");
    wait_for_phase(&host, &fixture.issue, Phase::Done);

    let pin = warp_flow_core::layout::pinned_workflow(&fixture.issue);
    let pinned = warp_flow_core::graph::Workflow::read(&pin).expect("the pin reads");
    assert_eq!(pinned.name, "probe");
    assert_eq!(pinned.revision, 2);
    assert!(fixture.issue.join("probe.txt").is_file());
    assert!(
        !fixture.issue.join("review.txt").exists(),
        "the unreferenced named flow did not run"
    );

    host.shutdown_within(Duration::from_secs(1));
}

#[test]
fn an_existing_pin_wins_and_a_conflicting_selection_is_refused() {
    let pinned_flow = marker_flow("probe", 1, "probe.txt");
    let review = marker_flow("review", 4, "review.txt");
    let flows = [("review.toml", review.as_str())];
    let fixture = Fixture::with_flows("flow-conflict", Some(&pinned_flow), &flows);
    let pin = warp_flow_core::layout::pinned_workflow(&fixture.issue);
    let before = fs::read(&pin).expect("the pin");
    let host = Host::with_factory(probe_factory(Arc::new(ProbeGate::default())));

    host.start_with_flow(&fixture.issue, Some("review"))
        .expect("the worker starts");
    let error = wait_for_error(&host, &fixture.issue);
    assert!(
        error.contains("pinned to flow `probe`"),
        "the refusal names the pinned flow: {error}"
    );
    assert!(
        error.contains("`review`"),
        "the refusal names the requested flow: {error}"
    );
    assert!(
        error.contains("cannot switch"),
        "the refusal says why: {error}"
    );
    assert_eq!(
        fs::read(&pin).expect("the pin"),
        before,
        "a refused selection leaves the pin unchanged"
    );
    assert!(
        !fixture.issue.join("run.md").exists(),
        "a refused selection starts no run"
    );
    assert!(
        !fixture.issue.join("probe.txt").exists() && !fixture.issue.join("review.txt").exists()
    );

    // A selection matching the pin is a no-op: the pinned graph still runs
    // and the pin is kept byte for byte.
    host.start_with_flow(&fixture.issue, Some("probe"))
        .expect("the matching start");
    wait_for_phase(&host, &fixture.issue, Phase::Done);
    assert_eq!(
        fs::read(&pin).expect("the pin"),
        before,
        "a matching selection keeps the pin"
    );
    let record = Document::read(fixture.issue.join("run.md")).expect("run.md parses");
    assert_eq!(record.front.get("workflow"), Some("probe"));
    assert!(fixture.issue.join("probe.txt").is_file());
    assert!(!fixture.issue.join("review.txt").exists());

    host.shutdown_within(Duration::from_secs(1));
}

#[test]
fn resume_reads_the_pin_and_never_switches_to_the_repository_default() {
    let pinned_flow = marker_flow("probe", 1, "pinned.txt");
    let other = marker_flow("other", 1, "default.txt");
    let flows = [("workflow.toml", other.as_str())];
    let fixture = Fixture::with_flows("flow-resume", Some(&pinned_flow), &flows);
    let pin = warp_flow_core::layout::pinned_workflow(&fixture.issue);
    let before = fs::read(&pin).expect("the pin");
    fs::write(
        fixture.issue.join("run.md"),
        "---\nissue: demo\nworkflow: probe\nrevision: 1\nstatus: paused\n\
         started: 2026-01-01T00:00:00Z\n---\n\n# Run: probe\n",
    )
    .expect("the paused record");
    let host = Host::with_factory(probe_factory(Arc::new(ProbeGate::default())));

    host.resume(&fixture.issue).expect("resume");
    wait_for_phase(&host, &fixture.issue, Phase::Done);

    assert_eq!(
        fs::read(&pin).expect("the pin"),
        before,
        "resume does not rewrite the pin"
    );
    assert!(
        fixture.issue.join("pinned.txt").is_file(),
        "the resume ran the pinned flow"
    );
    assert!(
        !fixture.issue.join("default.txt").exists(),
        "the resume did not fall back to the repository default"
    );
    let record = Document::read(fixture.issue.join("run.md")).expect("run.md parses");
    assert_eq!(record.front.get("workflow"), Some("probe"));
    assert_eq!(record.front.get("status"), Some("done"));

    host.shutdown_within(Duration::from_secs(1));
}

#[test]
fn retry_reads_the_pin_and_never_switches_to_the_repository_default() {
    let failing_pin = flow("probe", 1, "touch .scratch/demo/pinned.txt && exit 1");
    let other = marker_flow("other", 1, "default.txt");
    let flows = [("workflow.toml", other.as_str())];
    let fixture = Fixture::with_flows("flow-retry", Some(&failing_pin), &flows);
    let pin = warp_flow_core::layout::pinned_workflow(&fixture.issue);
    let before = fs::read(&pin).expect("the pin");
    let host = Host::with_factory(probe_factory(Arc::new(ProbeGate::default())));

    host.start(&fixture.issue).expect("the pinned start");
    wait_for_phase(&host, &fixture.issue, Phase::Blocked);
    assert!(fixture.issue.join("pinned.txt").is_file());
    assert!(
        !fixture.issue.join("default.txt").exists(),
        "the pinned start did not use the repository default"
    );

    // Clear the marker and retry the blocked record: the retry must run the
    // same pinned gate, not re-resolve the repository's default flow.
    fs::remove_file(fixture.issue.join("pinned.txt")).expect("clear the marker");
    host.retry(&fixture.issue).expect("retry the blocked run");
    wait_for_phase(&host, &fixture.issue, Phase::Blocked);
    assert!(
        fixture.issue.join("pinned.txt").is_file(),
        "the retry ran the pinned flow's gate again"
    );
    assert!(
        !fixture.issue.join("default.txt").exists(),
        "the retry did not switch to the repository default"
    );
    assert_eq!(
        fs::read(&pin).expect("the pin"),
        before,
        "retry does not rewrite the pin"
    );
    let record = Document::read(fixture.issue.join("run.md")).expect("run.md parses");
    assert_eq!(record.front.get("workflow"), Some("probe"));
    assert_eq!(record.front.get("status"), Some("blocked"));

    host.shutdown_within(Duration::from_secs(1));
}

#[test]
fn a_fresh_start_over_an_existing_record_is_refused() {
    // `start` rewrites `run.md` from row one. Over an existing record that
    // would erase its questions, attempts and repairs; the guard points the
    // caller at Resume instead.
    let fixture = Fixture::new("fresh-over-record", QUESTION_WORKFLOW);
    let host = Host::with_factory(probe_factory(Arc::new(ProbeGate::default())));

    host.start(&fixture.issue).expect("the first start");
    wait_for_phase(&host, &fixture.issue, Phase::Waiting);

    let error = host
        .start(&fixture.issue)
        .expect_err("a second fresh start");
    assert!(error.contains("already has a run record"), "{error}");
    assert!(error.contains("resume"), "{error}");

    host.shutdown_within(Duration::from_secs(1));
}

#[test]
fn a_pause_asked_while_a_question_waits_is_not_lost() {
    let fixture = Fixture::new("pause-waiting", QUESTION_WORKFLOW);
    let host = Host::with_factory(probe_factory(Arc::new(ProbeGate::default())));

    host.start(&fixture.issue).expect("start");
    wait_for_phase(&host, &fixture.issue, Phase::Waiting);
    host.pause(&fixture.issue).expect("pause while waiting");
    assert_eq!(
        host.phase(&fixture.issue),
        Some(Phase::Paused),
        "the pause is visible instead of being swallowed"
    );

    let question = fixture.issue.join("questions/01.md");
    let outcome = host
        .answer(&fixture.issue, &question, "yes")
        .expect("answer is written");
    assert_eq!(
        outcome,
        AnswerOutcome::Recorded,
        "a paused run records the answer instead of answering into motion"
    );
    assert_eq!(
        host.phase(&fixture.issue),
        Some(Phase::Paused),
        "the recorded answer leaves the pause in place for Resume"
    );
    let question_doc = Document::read(&question).expect("the question file");
    assert_eq!(question_doc.front.get("state"), Some("answered"));
    assert_eq!(question_doc.front.get("answer"), Some("yes"));
    host.resume(&fixture.issue).expect("resume");
    wait_for_phase(&host, &fixture.issue, Phase::Done);
    assert_eq!(run_status(&fixture.issue).as_deref(), Some("done"));

    host.shutdown_within(Duration::from_secs(1));
}

#[test]
fn abandoning_a_waiting_run_records_it_without_answering() {
    let fixture = Fixture::new("abandon-waiting", QUESTION_WORKFLOW);
    let host = Host::with_factory(probe_factory(Arc::new(ProbeGate::default())));

    host.start(&fixture.issue).expect("start");
    wait_for_phase(&host, &fixture.issue, Phase::Waiting);
    // the record the waiting run wrote, before the abandon
    let waiting = Document::read(fixture.issue.join("run.md")).expect("run.md");
    let rows_before = waiting.body.matches("| ").count();

    // a waiting run has no worker to ask, so the host starts one whose control
    // already says abandon; the engine records it at its first boundary
    host.abandon(&fixture.issue).expect("abandon a waiting run");
    wait_for_phase(&host, &fixture.issue, Phase::Abandoned);

    assert_eq!(run_status(&fixture.issue).as_deref(), Some("abandoned"));
    let record = Document::read(fixture.issue.join("run.md")).expect("run.md");
    assert_eq!(record.front.get("status"), Some("abandoned"));
    assert_eq!(
        record.body.matches("| ").count(),
        rows_before,
        "the abandon ran no step: {}",
        record.body
    );
    // the question stays unanswered: nobody gave up by answering it
    let question =
        Document::read(fixture.issue.join("questions/01.md")).expect("the question is still there");
    assert_eq!(question.front.get("state"), Some("open"));

    host.shutdown_within(Duration::from_secs(1));
}

#[test]
fn answering_a_question_continues_the_run_this_host_drives() {
    let fixture = Fixture::new("answer-resumes", QUESTION_WORKFLOW);
    let host = Host::with_factory(probe_factory(Arc::new(ProbeGate::default())));

    host.start(&fixture.issue).expect("start");
    wait_for_phase(&host, &fixture.issue, Phase::Waiting);
    let question = fixture.issue.join("questions/01.md");
    assert!(question.is_file(), "the question step wrote its question");

    let outcome = host
        .answer(&fixture.issue, &question, "yes")
        .expect("the answer is written");
    assert_eq!(
        outcome,
        AnswerOutcome::Resumed,
        "the window that drove the run to its question continues it"
    );

    wait_for_phase(&host, &fixture.issue, Phase::Done);
    assert_eq!(run_status(&fixture.issue).as_deref(), Some("done"));
    let log = log_tail(&host, &fixture.issue);
    assert!(
        log.iter().any(|line| line.contains("answered by")),
        "the engine records the answer it picked up: {log:?}"
    );

    host.shutdown_within(Duration::from_secs(1));
}

#[test]
fn rejecting_a_plan_with_a_prompt_runs_analyze_again() {
    let fixture = Fixture::new("answer-rework", PLAN_REWORK_WORKFLOW);
    let gate = Arc::new(ProbeGate::default());
    gate.release.store(true, Ordering::SeqCst);
    let host = Host::with_factory(probe_factory(gate));

    host.start(&fixture.issue).expect("start");
    wait_for_phase(&host, &fixture.issue, Phase::Waiting);
    let question = fixture.issue.join("questions/01.md");
    assert!(
        question.is_file(),
        "the question step wrote its first question"
    );

    let outcome = host
        .answer(&fixture.issue, &question, "no: make it one task")
        .expect("the answer is written");
    assert_eq!(
        outcome,
        AnswerOutcome::Resumed,
        "the window that drove the run to its question continues it"
    );

    let second = fixture.issue.join("questions/02.md");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !second.is_file() {
        assert!(
            Instant::now() < deadline,
            "the run did not ask its second plan question; run.md: {:?}",
            run_status(&fixture.issue)
        );
        thread::sleep(Duration::from_millis(5));
    }
    wait_for_phase(&host, &fixture.issue, Phase::Waiting);

    let record = Document::read(fixture.issue.join("run.md")).expect("run.md parses");
    assert!(
        record
            .body
            .contains("| approve-plan | - | 1 | sent-back:analyze:answer_no |"),
        "the rejection took the answer_no edge back to analyze: {}",
        record.body
    );
    assert!(
        record.body.matches("| analyze | - | ").count() == 2,
        "analyze ran again after the prompt: {}",
        record.body
    );
    let first = Document::read(&question).expect("the first question parses");
    assert_eq!(first.front.get("state"), Some("consumed"));
    let second = Document::read(&second).expect("the second question parses");
    assert_eq!(second.front.get("state"), Some("open"));
    let log = log_tail(&host, &fixture.issue);
    assert!(
        log.iter()
            .any(|line| line.contains("answered `no: make it one task`")),
        "the engine log names the prompt it acted on: {log:?}"
    );

    host.shutdown_within(Duration::from_secs(1));
}

#[test]
fn an_answer_for_a_run_this_host_never_drove_is_only_recorded() {
    let fixture = Fixture::new("answer-recorded", QUESTION_WORKFLOW);
    let host = Host::with_factory(probe_factory(Arc::new(ProbeGate::default())));

    // A question on disk and no worker: this run belongs to whoever is driving
    // it (the headless CLI), so the app writes the answer and stops there.
    let questions = fixture.issue.join("questions");
    fs::create_dir_all(&questions).expect("questions folder");
    let question = questions.join("01.md");
    fs::write(
        &question,
        "---\nkind: approve\nasked_by: ask\nstate: open\n---\n\n# Question 01: go?\n",
    )
    .expect("question file");

    let outcome = host
        .answer(&fixture.issue, &question, "yes")
        .expect("the answer is written");
    assert_eq!(outcome, AnswerOutcome::Recorded);
    assert_eq!(host.snapshot().runs.len(), 0, "nothing was started");
    assert!(
        run_status(&fixture.issue).is_none(),
        "no run.md was written by the answer"
    );
    let text = fs::read_to_string(&question).expect("the question is readable");
    assert!(text.contains("state: answered"), "{text}");
    assert!(text.contains("answer: yes"), "{text}");
}

#[test]
fn the_log_ring_keeps_its_cap_and_its_order() {
    let ring = LogRing::new(host::LOG_CAPACITY);
    for index in 0..600 {
        ring.push(format!("line {index}"));
    }
    assert_eq!(ring.len(), host::LOG_CAPACITY);
    let tail = ring.tail(host::LOG_TAIL);
    assert_eq!(tail.len(), host::LOG_TAIL);
    assert_eq!(tail.first().map(String::as_str), Some("line 480"));
    assert_eq!(tail.last().map(String::as_str), Some("line 599"));
}

#[test]
fn the_snapshot_serializes_for_the_door() {
    let fixture = Fixture::new("snapshot", WORKFLOW);
    let host = Host::with_factory(|context| Ok(Box::new(LoggingDriver { context }) as Box<_>));

    host.start(&fixture.issue).expect("start");
    wait_for_phase(&host, &fixture.issue, Phase::Done);

    let snapshot = host.snapshot();
    assert_eq!(snapshot.schema_version, host::SCHEMA_VERSION);
    assert_eq!(snapshot.runs.len(), 1);
    let run = snapshot
        .run(&fixture.issue)
        .expect("the run is in the snapshot");
    assert_eq!(run.phase, Phase::Done);
    assert_eq!(run.status, Some(warp_flow::store::RunState::Done));
    assert_eq!(run.title, "Probe run");
    assert_eq!(run.log.len(), host::LOG_TAIL);
    assert_eq!(run.log.first().map(String::as_str), Some("line 480"));
    assert_eq!(run.log.last().map(String::as_str), Some("line 599"));
    assert!(run.finished.is_some());
    assert!(
        snapshot.active_for(&fixture.repo).is_none(),
        "a finished run is not active"
    );

    let value = serde_json::to_value(&snapshot).expect("the snapshot serializes");
    assert_eq!(value["schema_version"], host::SCHEMA_VERSION);
    assert_eq!(value["runs"][0]["phase"], "done");
    assert_eq!(value["runs"][0]["status"], "done");
    assert_eq!(
        value["runs"][0]["log"].as_array().map(std::vec::Vec::len),
        Some(host::LOG_TAIL)
    );
    assert_eq!(value["runs"][0]["title"], "Probe run");

    host.shutdown_within(Duration::from_secs(1));
}

#[test]
fn closed_records_are_refused_by_every_host_verb() {
    // Task 09: `done`, `merged`, `abandoned` and `wontfix` are closed in every
    // start/resume/retry/abandon path, the refusal names the status, and no
    // worker starts or touches the record. The Door's RESUME/ABANDON verbs go
    // through these same Host methods.
    let fixture = Fixture::new("closed-records", WORKFLOW);
    let gate = Arc::new(ProbeGate::default());
    let host = Host::with_factory(probe_factory(Arc::clone(&gate)));

    for status in ["done", "merged", "abandoned", "wontfix"] {
        fs::write(
            fixture.issue.join("run.md"),
            format!(
                "---\nissue: demo\nworkflow: probe\nrevision: 1\nstatus: {status}\n\
                 started: 2026-01-01T00:00:00Z\n---\n\n# Run: probe\n"
            ),
        )
        .expect("run.md");
        let before = fs::read(fixture.issue.join("run.md")).expect("run.md bytes");

        let outcomes = [
            ("start", host.start(&fixture.issue)),
            ("resume", host.resume(&fixture.issue)),
            ("retry", host.retry(&fixture.issue)),
            ("abandon", host.abandon(&fixture.issue)),
        ];
        for (verb, outcome) in outcomes {
            let error = outcome.expect_err(&format!("`{verb}` refuses `{status}`"));
            assert!(
                error.contains(status),
                "`{verb}` on `{status}` names its status: {error}"
            );
            assert!(
                error.contains("closed"),
                "`{verb}` on `{status}` says the record is closed: {error}"
            );
        }
        assert!(
            host.snapshot().runs.is_empty(),
            "no worker was started for a `{status}` record"
        );
        assert!(
            !gate.started.load(Ordering::SeqCst),
            "no harness was asked to work for a `{status}` record"
        );
        assert_eq!(
            fs::read(fixture.issue.join("run.md")).expect("run.md bytes"),
            before,
            "no verb touched the `{status}` record"
        );
    }
}

#[test]
fn a_resume_uses_the_budget_recorded_in_run_md() {
    // Task 10: a record started with `max_attempts: 5` hands 5 to the runner
    // on resume, so the failing gate spends five attempts and its repair says
    // `of: 5` — the compile-time default of 3 would stop at three.
    let fixture = Fixture::new("recorded-budget", FAILING_GATE_WORKFLOW);
    fs::write(
        fixture.issue.join("run.md"),
        "---\nissue: demo\nworkflow: probe\nrevision: 1\nstatus: paused\n\
         max_attempts: 5\nstarted: 2026-01-01T00:00:00Z\n---\n\n# Run: probe\n",
    )
    .expect("run.md");
    let host = Host::with_factory(probe_factory(Arc::new(ProbeGate::default())));

    host.resume(&fixture.issue).expect("resume the record");
    wait_for_phase(&host, &fixture.issue, Phase::Blocked);

    let record = Document::read(fixture.issue.join("run.md")).expect("run.md parses");
    assert_eq!(record.front.get("status"), Some("blocked"));
    assert_eq!(
        record.front.get("max_attempts"),
        Some("5"),
        "the recorded budget is preserved across the resume's writes"
    );
    let repair = fs::read_to_string(fixture.issue.join("repairs/05.md"))
        .expect("the fifth attempt's repair");
    assert!(repair.contains("of: 5"), "{repair}");
    assert!(repair.contains("attempt: 5"), "{repair}");
    assert_eq!(
        record.body.matches("| check | - | ").count(),
        5,
        "five attempts were spent under the recorded budget: {}",
        record.body
    );

    host.shutdown_within(Duration::from_secs(1));
}
