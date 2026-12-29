//! Headless probes for the host's review-action API: typed eligibility and
//! Request changes through a host worker, with a scratch repository and a fake
//! driver/harness, so no probe needs warp-agent, a network or a model.
//!
//! What is proved: eligibility is read-only and matches the engine; an accepted
//! Request changes is applied by the engine under its lock, drives the run only
//! when the action says work should continue, and survives a fresh `Host`; every
//! refusal writes nothing and leaks no driver; a worker already driving the run
//! or its repository is refused with a sentence and the action can be offered
//! again once it stops.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use warp_flow::host::{
    ApproveHeldResultEligibility, Driver, DriverContext, Host, Phase, RequestChangesEligibility,
    RerunFromStepEligibility, RestartFromCodeEligibility, RestoreLastGoodEligibility,
    ReviewActionError, ReviewEligibility,
};
use warp_flow_core::harness::{FakeHarness, Harness, Scripted, StepOutcome, StepRequest};
use warp_flow_core::run::{RunStatus, Runner};
use warp_flow_core::worktree::{Repo, TaskWorktree};
use warp_flow_core::{Document, Error, Issue, artifact::Status};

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
            "warp-flow-review-actions-probe-{name}-{}-{nanos}-{}",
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

const REVIEW_WORKFLOW: &str = r#"
schema = 3
name = "review-probe"
revision = 1
max_parallel = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true

[[step]]
id = "test"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 30
per_task = true
depends_on = ["code"]

[[step]]
id = "review"
kind = "harness"
skill = "review"
per_task = true
produces = "review.md"
depends_on = ["test"]

[[step.edges]]
to = "code"
when = "verdict_changes"
max = 2

[[step]]
id = "stop"
kind = "gate"
command = "false"
cwd = "."
timeout_secs = 30
depends_on = ["review"]
"#;

const REVIEW_ONE_ROUND_WORKFLOW: &str = r#"
schema = 3
name = "review-probe"
revision = 1
max_parallel = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true

[[step]]
id = "test"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 30
per_task = true
depends_on = ["code"]

[[step]]
id = "review"
kind = "harness"
skill = "review"
per_task = true
produces = "review.md"
depends_on = ["test"]

[[step.edges]]
to = "code"
when = "verdict_changes"
max = 1

[[step]]
id = "stop"
kind = "gate"
command = "false"
cwd = "."
timeout_secs = 30
depends_on = ["review"]
"#;

const REVIEW_NO_EDGE_WORKFLOW: &str = r#"
schema = 3
name = "review-probe"
revision = 1
max_parallel = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true

[[step]]
id = "test"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 30
per_task = true
depends_on = ["code"]

[[step]]
id = "review"
kind = "harness"
skill = "review"
per_task = true
produces = "review.md"
depends_on = ["test"]

[[step]]
id = "stop"
kind = "gate"
command = "false"
cwd = "."
timeout_secs = 30
depends_on = ["review"]
"#;

const REVIEW_NO_REVIEW_WORKFLOW: &str = r#"
schema = 3
name = "review-probe"
revision = 1
max_parallel = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true

[[step]]
id = "test"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 30
per_task = true
depends_on = ["code"]

[[step]]
id = "stop"
kind = "gate"
command = "false"
cwd = "."
timeout_secs = 30
depends_on = ["test"]
"#;

const REVIEW_NO_CODE_WORKFLOW: &str = r#"
schema = 3
name = "review-probe"
revision = 1
max_parallel = 1

[[step]]
id = "test"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 30
per_task = true

[[step]]
id = "review"
kind = "harness"
skill = "review"
per_task = true
produces = "review.md"
depends_on = ["test"]

[[step]]
id = "stop"
kind = "gate"
command = "false"
cwd = "."
timeout_secs = 30
depends_on = ["review"]
"#;

const REVIEW_MERGE_WORKFLOW: &str = r#"
schema = 3
name = "review-probe"
revision = 1
max_parallel = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true

[[step]]
id = "test"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 30
per_task = true
depends_on = ["code"]

[[step]]
id = "review"
kind = "harness"
skill = "review"
per_task = true
produces = "review.md"
depends_on = ["test"]

[[step.edges]]
to = "code"
when = "verdict_changes"
max = 2

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
depends_on = ["review"]
"#;

const REVIEW_HOLD_WORKFLOW: &str = r#"
schema = 3
name = "review-probe"
revision = 1
max_parallel = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true

[[step]]
id = "test"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 30
per_task = true
depends_on = ["code"]

[[step]]
id = "review"
kind = "harness"
skill = "review"
per_task = true
produces = "review.md"
depends_on = ["test"]

[[step.edges]]
to = "code"
when = "verdict_changes"
max = 2

[[step]]
id = "hold"
kind = "harness"
skill = "code"
depends_on = ["review"]
"#;

const HOLD_WORKFLOW: &str = r#"
schema = 3
name = "review-probe"
revision = 1

[[step]]
id = "hold"
kind = "harness"
skill = "code"
"#;

const HELD_CLEANUP_WORKFLOW: &str = r#"
schema = 3
name = "review-probe"
revision = 1
max_parallel = 1

[[step]]
id = "summary"
kind = "harness"
skill = "summary"
produces = "summary.md"

[[step]]
id = "approve-result"
kind = "question"
depends_on = ["summary"]

[[step]]
id = "cleanup"
kind = "cleanup"
depends_on = ["approve-result"]
"#;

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

fn review_document(verdict: &str) -> String {
    format!("---\nverdict: {verdict}\n---\n\n# Review\n\nOne finding.\n")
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

/// One committed repository with a review issue folder and one task.
struct Fixture {
    _scratch: ScratchDir,
    repo: PathBuf,
    issue: PathBuf,
}

impl Fixture {
    fn new(name: &str, workflow: &str) -> Self {
        let scratch = ScratchDir::new(name);
        let repo = scratch.path().join("repo");
        fs::create_dir(&repo).expect("repository directory");
        run_git(&repo, &["init", "--initial-branch=main", "--quiet"]);
        run_git(&repo, &["config", "user.email", "review@example.com"]);
        run_git(&repo, &["config", "user.name", "Review Host Probe"]);
        run_git(&repo, &["config", "commit.gpgsign", "false"]);
        fs::create_dir_all(warp_flow_core::layout::dir(&repo)).expect("the .flow folder");
        fs::write(repo.join("readme.md"), "probe\n").expect("readme");

        let issue = repo.join(".scratch/demo");
        fs::create_dir_all(issue.join("issues")).expect("issue folder");
        fs::write(warp_flow_core::layout::pinned_workflow(&issue), workflow)
            .expect("workflow.toml");
        fs::write(
            issue.join("spec.md"),
            "---\nstatus: ready-for-agent\n---\n\n# Review probe\n\nBody.\n",
        )
        .expect("spec.md");
        fs::write(
            issue.join("issues/01-first.md"),
            task_text(1, "First task", "ready-for-agent"),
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
            "---\nstatus: ready-for-agent\n---\n\n# Second review probe\n\nBody.\n",
        )
        .expect("spec.md");
        fs::write(
            issue.join("issues/01-second.md"),
            task_text(1, "Second task", "ready-for-agent"),
        )
        .expect("task file");
        run_git(&self.repo, &["add", "-A"]);
        run_git(&self.repo, &["commit", "--quiet", "-m", "second issue"]);
        issue.canonicalize().expect("canonical issue")
    }

    fn task(&self, number: u32, title: &str) -> PathBuf {
        let path = self
            .issue
            .join("issues")
            .join(format!("{number:02}-task.md"));
        fs::write(&path, task_text(number, title, "ready-for-agent")).expect("task file");
        path
    }

    fn review_artifact(&self, task: u32) {
        fs::write(
            self.issue.join(format!("review-{task:02}.md")),
            review_document("ready"),
        )
        .expect("review artifact");
    }

    fn write_run(&self, status: &str, rows: &str) {
        let text = format!(
            "---\nissue: demo\nworkflow: review-probe\nrevision: 1\nstatus: {status}\n\
             started: 2026-01-01T00:00:00Z\nupdated: 2026-01-05T00:00:00Z\n---\n\n\
             # Run: review-probe\n\n## Log\n\n\
             | Step | Task | Attempt | Outcome | At |\n\
             | --- | --- | --- | --- | --- |\n{rows}\n\
             **Run stopped:** step `stop` failed after 1 attempt(s)\n"
        );
        fs::write(self.issue.join("run.md"), text).expect("run.md");
    }

    /// The engine's reviewed, blocked record for `task_count` tasks: every
    /// task's code, test and review rows are done and its review artifact is
    /// on disk, so Request changes is eligible for task 01.
    fn seed_reviewed_run(&self, task_count: u32) {
        let mut rows = String::new();
        for number in 1..=task_count {
            self.review_artifact(number);
            rows.push_str(&format!(
                "| code | {number:02} | 1 | done | 2026-01-01T00:01:00Z |\n\
                 | test | {number:02} | 1 | passed | 2026-01-01T00:02:00Z |\n\
                 | review | {number:02} | 1 | done | 2026-01-01T00:03:00Z |\n"
            ));
        }
        self.write_run("blocked", &rows);
    }

    /// Like [`Fixture::seed_reviewed_run`], but task 01's code failed its first
    /// attempt and succeeded on attempt 2, so a fresh attempt window is
    /// observable as the next code row's attempt number.
    fn seed_reviewed_run_with_a_code_retry(&self, task_count: u32) {
        let mut rows = String::new();
        for number in 1..=task_count {
            self.review_artifact(number);
            if number == 1 {
                rows.push_str(
                    "| code | 01 | 1 | blocked | 2026-01-01T00:00:10Z |\n\
                     | code | 01 | 2 | done | 2026-01-01T00:01:00Z |\n\
                     | test | 01 | 2 | passed | 2026-01-01T00:02:00Z |\n\
                     | review | 01 | 2 | done | 2026-01-01T00:03:00Z |\n",
                );
            } else {
                rows.push_str(&format!(
                    "| code | {number:02} | 1 | done | 2026-01-01T00:01:00Z |\n\
                     | test | {number:02} | 1 | passed | 2026-01-01T00:02:00Z |\n\
                     | review | {number:02} | 1 | done | 2026-01-01T00:03:00Z |\n"
                ));
            }
        }
        self.write_run("blocked", &rows);
    }

    /// Give an existing task file a `**Branch:**` line.
    fn set_branch(&self, number: u32, branch: &str) {
        let prefix = format!("{number:02}-");
        let path = fs::read_dir(self.issue.join("issues"))
            .expect("issues folder")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(&prefix) && name.ends_with(".md"))
            })
            .expect("task file exists");
        let text = fs::read_to_string(&path).expect("task file reads");
        let text = text.replace(
            "**Category:** feature",
            &format!("**Category:** feature\n**Branch:** {branch}"),
        );
        fs::write(&path, text).expect("task file written");
    }

    fn set_run_status(&self, status: &str) {
        let path = self.issue.join("run.md");
        let mut document = Document::read(&path).expect("run.md");
        document.front.set("status", status);
        document.write_atomic(&path).expect("run.md written");
    }

    fn set_running(&self, label: &str) {
        let path = self.issue.join("run.md");
        let mut document = Document::read(&path).expect("run.md");
        document.front.set("running", label);
        document.write_atomic(&path).expect("run.md written");
    }

    /// Make task 01 a resolved, merged task with a real branch and worktree, so
    /// a cleanup step has something to remove after a held result is approved.
    fn seed_held_ready(&self) -> (String, PathBuf) {
        let (branch, worktree) = create_task_worktree(self, 1);
        let mut issue = Issue::open(&self.issue).expect("issue opens");
        issue
            .set_status(1, Status::Resolved)
            .expect("task resolved");
        // ADR-0031: a resolved task is settled only through a verified merge.
        // Give task 01 a real landed commit on `main` carrying its branch
        // trailer and record it as `**Merged:**`, so cleanup has a verified
        // merged task to remove after the held result is approved.
        let tip = git_stdout(&self.repo, &["rev-parse", "HEAD"])
            .trim()
            .to_owned();
        let body = format!("Flow-Branch: {branch}\nFlow-Tip: {tip}");
        run_git(
            &self.repo,
            &[
                "commit",
                "--allow-empty",
                "--quiet",
                "-m",
                "squash task 01",
                "-m",
                &body,
            ],
        );
        let merged = git_stdout(&self.repo, &["rev-parse", "HEAD"])
            .trim()
            .to_owned();
        let mut issue = Issue::open(&self.issue).expect("issue opens");
        issue
            .set_merged(1, &merged)
            .expect("task merged commit recorded");
        (branch, worktree)
    }

    /// Put the durable `held_result` marker into this fixture's `run.md`.
    fn set_held(&self, held: bool) {
        let path = self.issue.join("run.md");
        let mut document = Document::read(&path).expect("run.md parses");
        document
            .front
            .set("held_result", if held { "true" } else { "false" });
        document.write_atomic(&path).expect("run.md written");
    }

    fn append_row(&self, row: &str) {
        let path = self.issue.join("run.md");
        let text = fs::read_to_string(&path).expect("run.md");
        let marker = "**Run stopped:**";
        assert!(text.contains(marker), "the fixture record has a stop line");
        fs::write(&path, text.replace(marker, &format!("{row}\n{marker}"))).expect("run.md");
    }

    fn open_question(&self) {
        let questions = self.issue.join("questions");
        fs::create_dir_all(&questions).expect("questions folder");
        fs::write(
            questions.join("01.md"),
            "---\nkind: approve\nasked_by: review\nstate: open\n---\n\n\
             # Question 01: go?\n",
        )
        .expect("question file");
    }
}

/// The gate a probe harness blocks on, so the probe can hold a worker in a
/// step while it asks the host for a review action.
#[derive(Default)]
struct ProbeGate {
    started: AtomicBool,
    release: AtomicBool,
}

/// The fake harness: `hold` blocks until the probe releases it; every other
/// step comes from the scripted [`FakeHarness`].
#[derive(Clone)]
struct ReviewHarness {
    fake: FakeHarness,
    hold: Option<Arc<ProbeGate>>,
}

impl Harness for ReviewHarness {
    fn run(&mut self, request: &StepRequest) -> warp_flow_core::Result<StepOutcome> {
        if request.step.id == "hold"
            && let Some(gate) = &self.hold
        {
            gate.started.store(true, Ordering::SeqCst);
            let deadline = Instant::now() + Duration::from_secs(10);
            while !gate.release.load(Ordering::SeqCst) {
                if Instant::now() >= deadline {
                    return Err(Error::Harness(
                        "the probe hold was never released".to_owned(),
                    ));
                }
                thread::sleep(Duration::from_millis(5));
            }
        }
        self.fake.run(request)
    }
}

/// How many drivers the host built and how many are still alive.
#[derive(Default)]
struct ProbeCounts {
    drivers: AtomicUsize,
    live: AtomicUsize,
}

impl ProbeCounts {
    fn drivers(&self) -> usize {
        self.drivers.load(Ordering::SeqCst)
    }

    fn live(&self) -> usize {
        self.live.load(Ordering::SeqCst)
    }
}

/// The fake driver: a real `Runner` over [`ReviewHarness`], so the probe
/// exercises the engine loop without warp-agent.
struct ReviewDriver {
    context: DriverContext,
    harness: ReviewHarness,
    counts: Arc<ProbeCounts>,
}

impl Driver for ReviewDriver {
    fn run(&mut self) -> warp_flow_core::Result<RunStatus> {
        let config = self.context.prepared.config(
            self.harness.clone(),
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

impl Drop for ReviewDriver {
    fn drop(&mut self) {
        self.counts.live.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A driver that fails after the action has been applied, for proving that a
/// later turn failure reaches the host snapshot instead of the action return.
struct FailingDriver;

impl Driver for FailingDriver {
    fn run(&mut self) -> warp_flow_core::Result<RunStatus> {
        Err(Error::Harness(
            "the door dropped the turn: probe".to_owned(),
        ))
    }
}

/// A host whose drivers use `harness`, plus counters proving no driver is
/// built for a refusal and no driver outlives its worker.
fn review_host(harness: FakeHarness, gate: Option<Arc<ProbeGate>>) -> (Host, Arc<ProbeCounts>) {
    let counts = Arc::new(ProbeCounts::default());
    let host_counts = Arc::clone(&counts);
    let host = Host::with_factory(move |context| {
        host_counts.drivers.fetch_add(1, Ordering::SeqCst);
        host_counts.live.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(ReviewDriver {
            context,
            harness: ReviewHarness {
                fake: harness.clone(),
                hold: gate.clone(),
            },
            counts: Arc::clone(&host_counts),
        }) as Box<dyn Driver + Send>)
    });
    (host, counts)
}

/// Hold the run lock the way a live engine process does, so a `running:`
/// marker in `run.md` is trustworthy under RSK-06 while the probe asks the
/// host for the refusal. Drop the guard to release the lock.
fn hold_run_lock(fixture: &Fixture) -> Runner<FakeHarness> {
    let workflow = warp_flow_core::graph::Workflow::read(warp_flow_core::layout::pinned_workflow(
        &fixture.issue,
    ))
    .expect("workflow parses");
    let mut config =
        warp_flow_core::RunnerConfig::new(&fixture.issue, workflow, FakeHarness::new());
    config.repo = Repo::open(&fixture.repo).ok();
    config.require_clean = false;
    Runner::new(config).expect("a live runner holds the run lock")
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

/// Wait until the probe harness is blocked in its `hold` step.
fn wait_for_harness(gate: &ProbeGate) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !gate.started.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "the harness step never started");
        thread::sleep(Duration::from_millis(5));
    }
}

/// `run.md`'s status.
fn run_status(issue: &Path) -> Option<String> {
    Document::read(issue.join("run.md"))
        .ok()?
        .front
        .get("status")
        .map(str::to_owned)
}

/// The files under `dir`, relative to `dir`, for exact before/after snapshots.
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .expect("snapshot directory")
            .filter_map(Result::ok)
            .collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, out);
            } else if path.is_file() {
                let relative = path
                    .strip_prefix(base)
                    .expect("snapshot path is under its base")
                    .to_path_buf();
                out.insert(relative, fs::read(&path).expect("snapshot file"));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

fn rows_for_task(document: &Document, task: u32) -> Vec<String> {
    let cell = format!("| {task:02} |");
    document
        .body
        .lines()
        .filter(|line| line.starts_with("| ") && line.contains(&cell))
        .map(str::to_owned)
        .collect()
}

fn eligible(host: &Host, issue: &Path, task: u32) -> RequestChangesEligibility {
    host.review_eligibility(issue, task)
        .expect("eligibility query")
        .request_changes
}

fn restart_eligible(host: &Host, issue: &Path, task: u32) -> RestartFromCodeEligibility {
    host.review_eligibility(issue, task)
        .expect("eligibility query")
        .restart_from_code
}

fn restore_eligible(host: &Host, issue: &Path, task: u32) -> RestoreLastGoodEligibility {
    host.review_eligibility(issue, task)
        .expect("eligibility query")
        .restore_last_good
}

fn held_eligible(host: &Host, issue: &Path) -> ApproveHeldResultEligibility {
    host.held_result_eligibility(issue)
        .expect("held-result eligibility query")
}

fn held_from_task_query(host: &Host, issue: &Path, task: u32) -> ApproveHeldResultEligibility {
    host.review_eligibility(issue, task)
        .expect("eligibility query")
        .approve_held_result
}

/// One git command's stdout, failing the probe when it fails.
fn git_stdout(dir: &Path, args: &[&str]) -> String {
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

/// Every ref and worktree registration of the fixture repository.
fn repo_state(repo: &Path) -> String {
    format!(
        "{}\n{}",
        git_stdout(repo, &["for-each-ref", "--format=%(refname) %(objectname)"]),
        git_stdout(repo, &["worktree", "list", "--porcelain"])
    )
}

/// The parsed log-table rows of a `run.md` document, oldest first.
fn log_rows(document: &Document) -> Vec<String> {
    document
        .body
        .lines()
        .map(str::trim)
        .filter(|line| {
            line.starts_with("| ") && !line.starts_with("| Step ") && !line.starts_with("| --- ")
        })
        .map(str::to_owned)
        .collect()
}

/// Give `task` a real branch and worktree and record the branch on its task
/// file, as the engine's code step does.
fn create_task_worktree(fixture: &Fixture, task: u32) -> (String, PathBuf) {
    let issue = Issue::open(&fixture.issue).expect("issue opens");
    let repo = Repo::open(&fixture.repo).expect("repo opens");
    let record = issue.task(task).expect("the task exists");
    assert!(
        record.branch.is_none(),
        "task {task:02} already has a recorded branch"
    );
    let worktree = TaskWorktree::create(&repo, record).expect("task worktree");
    fixture.set_branch(task, &worktree.branch);
    (worktree.branch, worktree.path)
}

/// Assert Restore last good refuses with an engine `Refused` sentence, that the
/// issue folder and the repository's refs/worktrees are byte-for-byte
/// unchanged, and that no driver or host slot leaked.
fn restore_refused_action(
    host: &Host,
    issue: &Path,
    repo: &Path,
    task: u32,
    counts: &ProbeCounts,
) -> String {
    let before_issue = snapshot(issue);
    let before_git = repo_state(repo);
    let drivers = counts.drivers();
    let query = restore_eligible(host, issue, task);
    let RestoreLastGoodEligibility::Refused {
        reason: query_reason,
    } = query
    else {
        panic!("the eligibility query should refuse the restore, got {query:?}");
    };
    let error = host
        .restore_last_good(issue, task)
        .expect_err("the restore should be refused");
    let reason = match error {
        ReviewActionError::Refused { reason } => reason,
        other => panic!("expected an engine refusal, got {other:?}"),
    };
    assert_eq!(
        reason, query_reason,
        "the action and the eligibility query give the same sentence"
    );
    assert_eq!(
        snapshot(issue),
        before_issue,
        "a refused restore mutated the issue folder"
    );
    assert_eq!(
        repo_state(repo),
        before_git,
        "a refused restore mutated branches or worktrees"
    );
    assert_eq!(
        counts.drivers(),
        drivers,
        "a refused restore built a driver"
    );
    assert_eq!(counts.live(), 0, "a refused restore left a driver running");
    assert_eq!(
        host.snapshot().driving().count(),
        0,
        "a refused restore left a worker driving"
    );
    assert!(
        host.snapshot().runs.is_empty(),
        "a refused restore left a host slot behind"
    );
    reason
}

/// Assert Restart from code refuses with an engine `Refused` sentence, that the
/// issue folder is byte-for-byte unchanged and that no driver or host slot
/// leaked.
fn restart_refused_action(host: &Host, issue: &Path, task: u32, counts: &ProbeCounts) -> String {
    let before = snapshot(issue);
    let drivers = counts.drivers();
    let query = restart_eligible(host, issue, task);
    let RestartFromCodeEligibility::Refused {
        reason: query_reason,
    } = query
    else {
        panic!("the eligibility query should refuse the restart, got {query:?}");
    };
    let error = host
        .restart_from_code(issue, task)
        .expect_err("the restart should be refused");
    let reason = match error {
        ReviewActionError::Refused { reason } => reason,
        other => panic!("expected an engine refusal, got {other:?}"),
    };
    assert_eq!(
        reason, query_reason,
        "the action and the eligibility query give the same sentence"
    );
    assert_eq!(
        snapshot(issue),
        before,
        "a refused restart mutated the issue folder"
    );
    assert_eq!(
        counts.drivers(),
        drivers,
        "a refused restart built a driver"
    );
    assert_eq!(counts.live(), 0, "a refused restart left a driver running");
    assert_eq!(
        host.snapshot().driving().count(),
        0,
        "a refused restart left a worker driving"
    );
    assert!(
        host.snapshot().runs.is_empty(),
        "a refused restart left a host slot behind"
    );
    reason
}

/// Assert the action refuses with an engine `Refused` sentence, that the issue
/// folder is byte-for-byte unchanged and that no driver or host slot leaked.
fn refused_action(
    host: &Host,
    issue: &Path,
    task: u32,
    note: &str,
    counts: &ProbeCounts,
) -> String {
    let before = snapshot(issue);
    let drivers = counts.drivers();
    let error = host
        .request_changes(issue, task, note)
        .expect_err("the action should be refused");
    let reason = match error {
        ReviewActionError::Refused { reason } => reason,
        other => panic!("expected an engine refusal, got {other:?}"),
    };
    assert_eq!(
        snapshot(issue),
        before,
        "a refused action mutated the issue folder"
    );
    assert_eq!(counts.drivers(), drivers, "a refused action built a driver");
    assert_eq!(counts.live(), 0, "a refused action left a driver running");
    assert_eq!(
        host.snapshot().driving().count(),
        0,
        "a refused action left a worker driving"
    );
    assert!(
        host.snapshot().runs.is_empty(),
        "a refused action left a host slot behind"
    );
    reason
}

/// Assert approve-held-result refuses with an engine `Refused` sentence shared
/// by both eligibility queries, that the issue folder and the repository's
/// refs/worktrees are byte-for-byte unchanged, and that no driver or host slot
/// leaked.
fn held_refused_action(
    host: &Host,
    issue: &Path,
    repo: &Path,
    counts: &ProbeCounts,
    needles: &[&str],
) -> String {
    let before_issue = snapshot(issue);
    let before_git = repo_state(repo);
    let drivers = counts.drivers();
    let query = held_eligible(host, issue);
    let ApproveHeldResultEligibility::Refused {
        reason: query_reason,
    } = query
    else {
        panic!("the eligibility query should refuse the held approval, got {query:?}");
    };
    for needle in needles {
        assert!(
            query_reason.contains(needle),
            "eligibility reason `{query_reason}` is missing `{needle}`"
        );
    }
    assert_eq!(
        held_from_task_query(host, issue, 1),
        ApproveHeldResultEligibility::Refused {
            reason: query_reason.clone(),
        },
        "the task-scoped query carries the same run-scoped held verdict"
    );
    let error = host
        .approve_held_result(issue)
        .expect_err("the held approval should be refused");
    let reason = match error {
        ReviewActionError::Refused { reason } => reason,
        other => panic!("expected an engine refusal, got {other:?}"),
    };
    assert_eq!(
        reason, query_reason,
        "the action and the eligibility query give the same sentence"
    );
    for needle in needles {
        assert!(
            reason.contains(needle),
            "action reason `{reason}` is missing `{needle}`"
        );
    }
    assert_eq!(
        snapshot(issue),
        before_issue,
        "a refused held approval mutated the issue folder"
    );
    assert_eq!(
        repo_state(repo),
        before_git,
        "a refused held approval mutated branches or worktrees"
    );
    assert_eq!(
        counts.drivers(),
        drivers,
        "a refused held approval built a driver"
    );
    assert_eq!(
        counts.live(),
        0,
        "a refused held approval left a driver running"
    );
    assert_eq!(
        host.snapshot().driving().count(),
        0,
        "a refused held approval left a worker driving"
    );
    assert!(
        host.snapshot().runs.is_empty(),
        "a refused held approval left a host slot behind"
    );
    reason
}

#[test]
fn eligibility_is_read_only_and_matches_the_engine_answer() {
    let fixture = Fixture::new("eligibility", REVIEW_WORKFLOW);
    fixture.seed_reviewed_run(1);
    let (host, counts) = review_host(FakeHarness::new(), None);
    let before = snapshot(&fixture.issue);

    let eligibility = host
        .review_eligibility(&fixture.issue, 1)
        .expect("eligibility query");
    assert_eq!(
        eligibility,
        ReviewEligibility {
            task: 1,
            request_changes: RequestChangesEligibility::Eligible {
                review_step: "review".to_owned(),
                target: "code".to_owned(),
                round: 1,
                budget: 2,
            },
            restart_from_code: RestartFromCodeEligibility::Eligible {
                code_step: "code".to_owned(),
                reopened: vec!["code".to_owned(), "test".to_owned(), "review".to_owned()],
            },
            restore_last_good: RestoreLastGoodEligibility::Refused {
                reason: "task 01 has no recorded branch yet; run code for it before restoring its \
                         last good state."
                    .to_owned(),
            },
            approve_held_result: ApproveHeldResultEligibility::Refused {
                reason: "`demo` has no held result to approve; only an `approve-result` `no` puts \
                         the result on hold — resume the run or answer its question instead."
                    .to_owned(),
            },
            skip_task: warp_flow_core::review::SkipTaskEligibility::Eligible { task: 1 },
        }
    );
    assert_eq!(
        snapshot(&fixture.issue),
        before,
        "the eligibility query wrote the issue folder"
    );
    assert_eq!(counts.drivers(), 0, "eligibility built a driver");
    assert!(host.snapshot().runs.is_empty());

    let unknown = eligible(&host, &fixture.issue, 7);
    let RequestChangesEligibility::Refused { reason } = unknown else {
        panic!("task 07 is not in the run; expected a refusal, got {unknown:?}");
    };
    assert!(
        reason.contains("task 07") && reason.contains("not in"),
        "{reason}"
    );
    assert_eq!(
        snapshot(&fixture.issue),
        before,
        "the refused eligibility query wrote the issue folder"
    );
}

#[test]
fn request_changes_applies_through_a_worker_drives_the_run_and_survives_a_new_host() {
    let fixture = Fixture::new("success", REVIEW_WORKFLOW);
    fixture.task(2, "Second task");
    fixture.seed_reviewed_run(2);
    let review_before = fs::read(fixture.issue.join("review-01.md")).expect("review artifact");
    let run_before = Document::read(fixture.issue.join("run.md")).expect("run.md");
    let task_two_before = rows_for_task(&run_before, 2);

    let mut harness = FakeHarness::new();
    harness.script(
        "code",
        Scripted::Done {
            files: Vec::new(),
            text: "coded again".to_owned(),
        },
    );
    harness.script(
        "review",
        Scripted::Done {
            files: vec![(fixture.issue.join("review-01.md"), review_document("ready"))],
            text: "reviewed again".to_owned(),
        },
    );
    let observer = harness.clone();
    let (host, counts) = review_host(harness, None);

    let applied = host
        .request_changes(&fixture.issue, 1, "  Handle the empty list.  ")
        .expect("the action applies");
    assert_eq!(applied.task, 1);
    assert_eq!(applied.review_step, "review");
    assert_eq!(applied.target, "code");
    assert_eq!(applied.round, 1);
    assert_eq!(applied.budget, 2);
    assert_eq!(applied.finding, PathBuf::from("findings/01.md"));

    let finding = Document::read(fixture.issue.join("findings/01.md")).expect("finding parses");
    assert_eq!(finding.front.get("source"), Some("request-changes"));
    assert!(
        finding.body.contains("\n\nHandle the empty list.\n"),
        "the host passes the trimmed note: {}",
        finding.body
    );
    assert_eq!(
        fs::read(fixture.issue.join("review-01.md")).expect("review artifact"),
        review_before,
        "the action must not rewrite the review artifact"
    );
    let run = Document::read(fixture.issue.join("run.md")).expect("run.md");
    assert!(
        run.body
            .contains("| review | 01 | 1 | sent-back:code:verdict_changes |"),
        "{}",
        run.body
    );
    assert_eq!(
        rows_for_task(&run, 2),
        task_two_before,
        "the other task's rows changed: {}",
        run.body
    );

    // The worker drives the continuation the action's edge points at: only
    // task 01's code and review rerun, and the code prompt names the finding.
    wait_for_phase(&host, &fixture.issue, Phase::Blocked);
    assert_eq!(counts.drivers(), 1, "the continuation used one driver");
    assert_eq!(
        counts.live(),
        0,
        "the worker finished and released its driver"
    );
    assert_eq!(
        host.snapshot().driving().count(),
        0,
        "no worker is left driving after the run stops"
    );
    assert_eq!(run_status(&fixture.issue).as_deref(), Some("blocked"));
    let calls = observer.calls();
    assert_eq!(
        calls.len(),
        2,
        "only the selected task's code and review reran: {calls:?}"
    );
    assert_eq!(calls[0].step.id, "code");
    assert_eq!(calls[0].task, Some(1));
    assert!(
        calls[0].prompt.contains("findings/01.md"),
        "the next code attempt names the finding: {}",
        calls[0].prompt
    );
    assert_eq!(calls[1].step.id, "review");
    assert_eq!(calls[1].task, Some(1));
    let run = Document::read(fixture.issue.join("run.md")).expect("run.md");
    assert_eq!(
        rows_for_task(&run, 2),
        task_two_before,
        "task 02 ran or changed after the continuation: {}",
        run.body
    );
    host.shutdown_within(Duration::from_millis(500));

    // A fresh host (the app restarted) sees the consumed round in `run.md`
    // and can apply the next round through its own worker.
    let mut second_harness = FakeHarness::new();
    second_harness.script(
        "code",
        Scripted::Done {
            files: Vec::new(),
            text: "coded again".to_owned(),
        },
    );
    second_harness.script(
        "review",
        Scripted::Done {
            files: vec![(fixture.issue.join("review-01.md"), review_document("ready"))],
            text: "reviewed again".to_owned(),
        },
    );
    let second_observer = second_harness.clone();
    let (second_host, second_counts) = review_host(second_harness, None);
    assert_eq!(
        eligible(&second_host, &fixture.issue, 1),
        RequestChangesEligibility::Eligible {
            review_step: "review".to_owned(),
            target: "code".to_owned(),
            round: 2,
            budget: 2,
        },
        "the consumed round survives a new host"
    );
    let applied = second_host
        .request_changes(&fixture.issue, 1, "Second round: cover the error path.")
        .expect("the second round applies");
    assert_eq!(applied.round, 2);
    assert_eq!(applied.finding, PathBuf::from("findings/02.md"));
    wait_for_phase(&second_host, &fixture.issue, Phase::Blocked);
    assert_eq!(second_counts.drivers(), 1);
    assert_eq!(second_counts.live(), 0);
    let calls = second_observer.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(
        calls[0].prompt.contains("findings/02.md"),
        "the second code attempt names its finding: {}",
        calls[0].prompt
    );
    let spent = eligible(&second_host, &fixture.issue, 1);
    let RequestChangesEligibility::Refused { reason } = spent else {
        panic!("the edge's budget is spent; expected a refusal, got {spent:?}");
    };
    assert!(
        reason.contains("spent its budget of 2") && reason.contains("task 01"),
        "{reason}"
    );
    second_host.shutdown_within(Duration::from_millis(500));
}

#[test]
fn an_empty_note_is_refused_without_mutation_or_a_worker() {
    let fixture = Fixture::new("empty-note", REVIEW_WORKFLOW);
    fixture.seed_reviewed_run(1);
    let (host, counts) = review_host(FakeHarness::new(), None);
    assert_eq!(
        eligible(&host, &fixture.issue, 1),
        RequestChangesEligibility::Eligible {
            review_step: "review".to_owned(),
            target: "code".to_owned(),
            round: 1,
            budget: 2,
        },
        "the note is the action's condition, not the read-only query's"
    );
    let reason = refused_action(&host, &fixture.issue, 1, " \n\t ", &counts);
    assert_eq!(reason, "Write what should change before sending it back.");
    assert!(!fixture.issue.join("findings").exists());
}

#[test]
fn an_unstarted_run_is_refused_without_mutation_or_a_worker() {
    let fixture = Fixture::new("no-run", REVIEW_WORKFLOW);
    let (host, counts) = review_host(FakeHarness::new(), None);
    let before = snapshot(&fixture.issue);
    let query = eligible(&host, &fixture.issue, 1);
    let RequestChangesEligibility::Refused { reason } = query else {
        panic!("an unstarted run has no review to act on; got {query:?}");
    };
    assert!(reason.contains("no run record"), "{reason}");
    assert_eq!(
        snapshot(&fixture.issue),
        before,
        "the eligibility query wrote an unstarted issue folder"
    );
    let reason = refused_action(&host, &fixture.issue, 1, "Fix it.", &counts);
    assert!(reason.contains("no run record"), "{reason}");
}

#[test]
fn an_unknown_task_is_refused_without_mutation_or_a_worker() {
    let fixture = Fixture::new("unknown-task", REVIEW_WORKFLOW);
    fixture.seed_reviewed_run(1);
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = refused_action(&host, &fixture.issue, 99, "Fix it.", &counts);
    assert!(
        reason.contains("task 99") && reason.contains("not in"),
        "{reason}"
    );
}

#[test]
fn a_closed_record_is_refused_without_mutation_or_a_worker() {
    let fixture = Fixture::new("closed", REVIEW_WORKFLOW);
    fixture.seed_reviewed_run(1);
    fixture.set_run_status("done");
    let (host, counts) = review_host(FakeHarness::new(), None);
    let query = eligible(&host, &fixture.issue, 1);
    let RequestChangesEligibility::Refused { reason } = query else {
        panic!("a closed record refuses review actions; got {query:?}");
    };
    assert!(
        reason.contains("closed") && reason.contains("done"),
        "{reason}"
    );
    let reason = refused_action(&host, &fixture.issue, 1, "Fix it.", &counts);
    assert!(
        reason.contains("closed") && reason.contains("done"),
        "{reason}"
    );
}

#[test]
fn an_open_question_is_refused_without_mutation_or_a_worker() {
    let fixture = Fixture::new("open-question", REVIEW_WORKFLOW);
    fixture.seed_reviewed_run(1);
    fixture.open_question();
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = refused_action(&host, &fixture.issue, 1, "Fix it.", &counts);
    assert!(
        reason.contains("question") && reason.contains("open"),
        "{reason}"
    );
}

#[test]
fn a_missing_review_artifact_is_refused_without_mutation_or_a_worker() {
    let fixture = Fixture::new("missing-artifact", REVIEW_WORKFLOW);
    fixture.seed_reviewed_run(1);
    fs::remove_file(fixture.issue.join("review-01.md")).expect("remove the review artifact");
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = refused_action(&host, &fixture.issue, 1, "Fix it.", &counts);
    assert!(
        reason.contains("review-01.md") && reason.contains("missing"),
        "{reason}"
    );
    assert!(!fixture.issue.join("review-01.md").exists());
}

#[test]
fn a_missing_verdict_changes_edge_is_refused_without_mutation_or_a_worker() {
    let fixture = Fixture::new("missing-edge", REVIEW_NO_EDGE_WORKFLOW);
    fixture.seed_reviewed_run(1);
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = refused_action(&host, &fixture.issue, 1, "Fix it.", &counts);
    assert!(
        reason.contains("verdict_changes") && reason.contains("edge"),
        "{reason}"
    );
}

#[test]
fn a_workflow_without_a_review_step_is_refused_without_mutation_or_a_worker() {
    let fixture = Fixture::new("no-review-step", REVIEW_NO_REVIEW_WORKFLOW);
    fixture.write_run(
        "blocked",
        "| code | 01 | 1 | done | 2026-01-01T00:01:00Z |\n\
         | test | 01 | 1 | passed | 2026-01-01T00:02:00Z |\n",
    );
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = refused_action(&host, &fixture.issue, 1, "Fix it.", &counts);
    assert!(reason.contains("no per-task review step"), "{reason}");
}

#[test]
fn a_task_without_a_completed_review_is_refused_without_mutation_or_a_worker() {
    let fixture = Fixture::new("review-not-completed", REVIEW_WORKFLOW);
    fixture.write_run(
        "blocked",
        "| code | 01 | 1 | done | 2026-01-01T00:01:00Z |\n\
         | test | 01 | 1 | passed | 2026-01-01T00:02:00Z |\n",
    );
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = refused_action(&host, &fixture.issue, 1, "Fix it.", &counts);
    assert!(
        reason.contains("no completed review step") && reason.contains("review"),
        "{reason}"
    );
}

#[test]
fn an_exhausted_edge_budget_is_refused_without_mutation_or_a_worker() {
    let fixture = Fixture::new("spent-budget", REVIEW_ONE_ROUND_WORKFLOW);
    fixture.review_artifact(1);
    fixture.write_run(
        "blocked",
        "| code | 01 | 1 | done | 2026-01-01T00:01:00Z |\n\
         | test | 01 | 1 | passed | 2026-01-01T00:02:00Z |\n\
         | review | 01 | 1 | done | 2026-01-01T00:03:00Z |\n\
         | review | 01 | 1 | sent-back:code:verdict_changes | 2026-01-01T00:04:00Z |\n\
         | code | 01 | 2 | done | 2026-01-01T00:05:00Z |\n\
         | test | 01 | 2 | passed | 2026-01-01T00:06:00Z |\n\
         | review | 01 | 2 | done | 2026-01-01T00:07:00Z |\n",
    );
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = refused_action(&host, &fixture.issue, 1, "Fix it.", &counts);
    assert!(
        reason.contains("spent its budget of 1") && reason.contains("verdict_changes"),
        "{reason}"
    );
    assert!(!fixture.issue.join("findings").exists());
}

#[test]
fn a_started_merge_is_refused_without_mutation_or_a_worker() {
    let fixture = Fixture::new("merge-started", REVIEW_MERGE_WORKFLOW);
    fixture.seed_reviewed_run(1);
    fixture.append_row("| merge | 01 | 1 | empty | 2026-01-01T00:04:00Z |");
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = refused_action(&host, &fixture.issue, 1, "Fix it.", &counts);
    assert!(
        reason.contains("merge") && reason.contains("started"),
        "{reason}"
    );
}

#[test]
fn a_landed_merge_is_refused_without_mutation_or_a_worker() {
    let fixture = Fixture::new("merge-landed", REVIEW_MERGE_WORKFLOW);
    fixture.seed_reviewed_run(1);
    fixture.append_row("| merge | 01 | 1 | merged | 2026-01-01T00:04:00Z |");
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = refused_action(&host, &fixture.issue, 1, "Fix it.", &counts);
    assert!(
        reason.contains("merge") && reason.contains("landed"),
        "{reason}"
    );
}

#[test]
fn a_merge_in_flight_is_refused_without_mutation_or_a_worker() {
    let fixture = Fixture::new("merge-in-flight", REVIEW_MERGE_WORKFLOW);
    fixture.seed_reviewed_run(1);
    let _live = hold_run_lock(&fixture);
    fixture.set_running("merge@01");
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = refused_action(&host, &fixture.issue, 1, "Fix it.", &counts);
    assert!(
        reason.contains("merge") && reason.contains("in flight"),
        "{reason}"
    );
}

/// RSK-06: a `running:` merge marker left by a crashed engine (no process
/// holds the run lock) must not block the review actions.
#[test]
fn a_stale_merge_in_flight_marker_is_ignored_without_a_live_holder() {
    let fixture = Fixture::new("merge-in-flight-stale", REVIEW_MERGE_WORKFLOW);
    fixture.seed_reviewed_run(1);
    fixture.set_running("merge@01");
    let (host, counts) = review_host(FakeHarness::new(), None);
    let query = eligible(&host, &fixture.issue, 1);
    assert!(
        matches!(query, RequestChangesEligibility::Eligible { .. }),
        "a stale marker must not block the action: {query:?}"
    );
    assert_eq!(counts.drivers(), 0, "the eligibility query built a driver");
}

#[test]
fn a_driving_worker_refuses_request_changes_and_the_eligibility_query_reports_it() {
    let fixture = Fixture::new("active-worker", REVIEW_HOLD_WORKFLOW);
    fixture.seed_reviewed_run(1);
    let mut harness = FakeHarness::new();
    harness.script(
        "hold",
        Scripted::Done {
            files: Vec::new(),
            text: "held".to_owned(),
        },
    );
    let gate = Arc::new(ProbeGate::default());
    let (host, counts) = review_host(harness, Some(Arc::clone(&gate)));

    host.resume(&fixture.issue)
        .expect("resume the reviewed run");
    wait_for_harness(&gate);
    assert_eq!(host.phase(&fixture.issue), Some(Phase::Running));
    let run_before = fs::read(fixture.issue.join("run.md")).expect("run.md");
    let review_before = fs::read(fixture.issue.join("review-01.md")).expect("review artifact");

    let query = eligible(&host, &fixture.issue, 1);
    let RequestChangesEligibility::Refused { reason } = query else {
        panic!("a driving worker makes the action unavailable; got {query:?}");
    };
    assert!(
        reason.contains("already driving")
            && reason.contains("demo")
            && reason.contains("(running)")
            && reason.contains("review action"),
        "{reason}"
    );

    let error = host
        .request_changes(&fixture.issue, 1, "Fix it.")
        .expect_err("the driving worker refuses the action");
    let driving_reason = match error {
        ReviewActionError::Driving { reason } => reason,
        other => panic!("expected a driving refusal, got {other:?}"),
    };
    assert_eq!(
        driving_reason, reason,
        "the action and the eligibility query give the same sentence"
    );
    let restart_query = restart_eligible(&host, &fixture.issue, 1);
    let RestartFromCodeEligibility::Refused {
        reason: restart_reason,
    } = restart_query
    else {
        panic!("a driving worker makes the restart unavailable; got {restart_query:?}");
    };
    assert_eq!(
        restart_reason, reason,
        "the restart eligibility query reports the same in-flight refusal"
    );
    let restart_error = host
        .restart_from_code(&fixture.issue, 1)
        .expect_err("the driving worker refuses the restart");
    let restart_driving_reason = match restart_error {
        ReviewActionError::Driving { reason } => reason,
        other => panic!("expected a driving refusal, got {other:?}"),
    };
    assert_eq!(restart_driving_reason, reason);
    let restore_query = restore_eligible(&host, &fixture.issue, 1);
    let RestoreLastGoodEligibility::Refused {
        reason: restore_reason,
    } = restore_query
    else {
        panic!("a driving worker makes the restore unavailable; got {restore_query:?}");
    };
    assert_eq!(
        restore_reason, reason,
        "the restore eligibility query reports the same in-flight refusal"
    );
    let restore_error = host
        .restore_last_good(&fixture.issue, 1)
        .expect_err("the driving worker refuses the restore");
    let restore_driving_reason = match restore_error {
        ReviewActionError::Driving { reason } => reason,
        other => panic!("expected a driving refusal, got {other:?}"),
    };
    assert_eq!(restore_driving_reason, reason);
    let held_query = held_eligible(&host, &fixture.issue);
    let ApproveHeldResultEligibility::Refused {
        reason: held_reason,
    } = held_query
    else {
        panic!("a driving worker makes the held approval unavailable; got {held_query:?}");
    };
    assert_eq!(
        held_reason, reason,
        "the held-result eligibility query reports the same in-flight refusal"
    );
    assert_eq!(
        held_from_task_query(&host, &fixture.issue, 1),
        ApproveHeldResultEligibility::Refused {
            reason: reason.clone(),
        },
        "the task-scoped eligibility query reports the same held refusal"
    );
    let held_error = host
        .approve_held_result(&fixture.issue)
        .expect_err("the driving worker refuses the held approval");
    let held_driving_reason = match held_error {
        ReviewActionError::Driving { reason } => reason,
        other => panic!("expected a driving refusal, got {other:?}"),
    };
    assert_eq!(held_driving_reason, reason);
    assert_eq!(
        fs::read(fixture.issue.join("run.md")).expect("run.md"),
        run_before,
        "the refused action wrote run.md while the engine was driving"
    );
    assert_eq!(
        fs::read(fixture.issue.join("review-01.md")).expect("review artifact"),
        review_before
    );
    assert!(!fixture.issue.join("findings").exists());
    assert_eq!(counts.drivers(), 1, "no second driver was built");
    assert_eq!(counts.live(), 1, "the driving worker is still the only one");
    let snapshot = host.snapshot();
    assert_eq!(snapshot.runs.len(), 1);
    assert_eq!(snapshot.driving().count(), 1);

    // The driving worker was not raced: it still finishes when released, and
    // the refused action left no second worker or finding behind.
    gate.release.store(true, Ordering::SeqCst);
    wait_for_phase(&host, &fixture.issue, Phase::Done);
    assert_eq!(run_status(&fixture.issue).as_deref(), Some("done"));
    assert_eq!(counts.drivers(), 1);
    assert_eq!(counts.live(), 0);
    assert_eq!(host.snapshot().driving().count(), 0);
    assert!(!fixture.issue.join("findings").exists());
    host.shutdown_within(Duration::from_millis(500));
}

#[test]
fn a_driving_worker_in_the_same_repository_refuses_another_issues_action_until_it_stops() {
    let fixture = Fixture::new("repo-worker", REVIEW_WORKFLOW);
    fixture.seed_reviewed_run(1);
    let second = fixture.add_issue("second", HOLD_WORKFLOW);

    let mut harness = FakeHarness::new();
    harness.script(
        "hold",
        Scripted::Done {
            files: Vec::new(),
            text: "held".to_owned(),
        },
    );
    harness.script(
        "code",
        Scripted::Done {
            files: Vec::new(),
            text: "coded after the stop".to_owned(),
        },
    );
    harness.script(
        "review",
        Scripted::Done {
            files: vec![(fixture.issue.join("review-01.md"), review_document("ready"))],
            text: "reviewed after the stop".to_owned(),
        },
    );
    let observer = harness.clone();
    let gate = Arc::new(ProbeGate::default());
    let (host, counts) = review_host(harness, Some(Arc::clone(&gate)));

    host.start(&second).expect("start the second issue's run");
    wait_for_harness(&gate);
    let first_before = snapshot(&fixture.issue);
    let query = eligible(&host, &fixture.issue, 1);
    let RequestChangesEligibility::Refused { reason } = query else {
        panic!("the repository's worker makes the action unavailable; got {query:?}");
    };
    assert!(
        reason.contains("already driving")
            && reason.contains("second")
            && reason.contains("(running)"),
        "{reason}"
    );
    let error = host
        .request_changes(&fixture.issue, 1, "Send it back.")
        .expect_err("another issue's worker refuses the action");
    let driving_reason = match error {
        ReviewActionError::Driving { reason } => reason,
        other => panic!("expected a driving refusal, got {other:?}"),
    };
    assert_eq!(driving_reason, reason);
    let restore_query = restore_eligible(&host, &fixture.issue, 1);
    let RestoreLastGoodEligibility::Refused {
        reason: restore_reason,
    } = restore_query
    else {
        panic!("the repository's worker makes the restore unavailable; got {restore_query:?}");
    };
    assert_eq!(restore_reason, reason);
    let restore_error = host
        .restore_last_good(&fixture.issue, 1)
        .expect_err("another issue's worker refuses the restore");
    let restore_driving_reason = match restore_error {
        ReviewActionError::Driving { reason } => reason,
        other => panic!("expected a driving refusal, got {other:?}"),
    };
    assert_eq!(restore_driving_reason, reason);
    assert_eq!(
        snapshot(&fixture.issue),
        first_before,
        "the refused action wrote the first issue folder while another run drove the repo"
    );
    assert_eq!(counts.drivers(), 1, "no second driver was built");
    assert_eq!(host.snapshot().driving().count(), 1);

    gate.release.store(true, Ordering::SeqCst);
    wait_for_phase(&host, &second, Phase::Done);
    assert_eq!(run_status(&second).as_deref(), Some("done"));
    assert_eq!(counts.drivers(), 1);
    assert_eq!(counts.live(), 0);

    // The UI can offer the action again once the repository's worker stops.
    assert_eq!(
        eligible(&host, &fixture.issue, 1),
        RequestChangesEligibility::Eligible {
            review_step: "review".to_owned(),
            target: "code".to_owned(),
            round: 1,
            budget: 2,
        }
    );
    let second_before = snapshot(&second);
    let applied = host
        .request_changes(&fixture.issue, 1, "Send it back.")
        .expect("the action applies once the repo is free");
    assert_eq!(applied.task, 1);
    assert_eq!(applied.finding, PathBuf::from("findings/01.md"));
    wait_for_phase(&host, &fixture.issue, Phase::Blocked);
    assert_eq!(
        counts.drivers(),
        2,
        "the action built its continuation driver"
    );
    assert_eq!(counts.live(), 0);
    assert_eq!(
        snapshot(&second),
        second_before,
        "the action for task 01 wrote the other issue folder"
    );
    let calls = observer.calls();
    let code = calls
        .iter()
        .find(|call| call.step.id == "code")
        .expect("the selected task's code reran");
    assert_eq!(code.task, Some(1));
    assert!(
        code.prompt.contains("findings/01.md"),
        "the next code attempt names the finding: {}",
        code.prompt
    );
    host.shutdown_within(Duration::from_millis(500));
}

#[test]
fn a_turn_failure_after_the_action_surfaces_through_the_snapshot() {
    let fixture = Fixture::new("turn-failure", REVIEW_WORKFLOW);
    fixture.seed_reviewed_run(1);
    let host = Host::with_factory(|_| Ok(Box::new(FailingDriver) as Box<dyn Driver + Send>));

    let applied = host
        .request_changes(&fixture.issue, 1, "Fix it.")
        .expect("the action itself applies");
    assert_eq!(applied.finding, PathBuf::from("findings/01.md"));
    assert!(fixture.issue.join("findings/01.md").is_file());

    wait_for_phase(&host, &fixture.issue, Phase::Failed);
    let snapshot = host.snapshot();
    let run = snapshot
        .run(&fixture.issue)
        .expect("the run stays in the snapshot");
    assert_eq!(run.phase, Phase::Failed);
    let error = run
        .error
        .as_deref()
        .expect("a failed run carries its error");
    assert!(
        error.contains("the door dropped the turn: probe"),
        "{error}"
    );
    assert_eq!(snapshot.driving().count(), 0);
    host.shutdown_within(Duration::from_millis(500));
}

#[test]
fn restart_from_code_applies_through_a_worker_drives_the_run_and_records_a_fresh_window() {
    let fixture = Fixture::new("restart-success", REVIEW_WORKFLOW);
    fixture.task(2, "Second task");
    fixture.seed_reviewed_run_with_a_code_retry(2);
    let spec_before = fs::read(fixture.issue.join("spec.md")).expect("spec");
    let workflow_before =
        fs::read(warp_flow_core::layout::pinned_workflow(&fixture.issue)).expect("workflow");
    let review_two_before = fs::read(fixture.issue.join("review-02.md")).expect("review 02");
    let run_before = Document::read(fixture.issue.join("run.md")).expect("run.md");
    let task_two_before = rows_for_task(&run_before, 2);
    assert_eq!(
        rows_for_task(&run_before, 1).len(),
        4,
        "task 01 records a failed code attempt, a successful one, test and review"
    );

    let mut harness = FakeHarness::new();
    harness.script(
        "code",
        Scripted::Done {
            files: Vec::new(),
            text: "coded after restart".to_owned(),
        },
    );
    harness.script(
        "review",
        Scripted::Done {
            files: vec![(fixture.issue.join("review-01.md"), review_document("ready"))],
            text: "reviewed after restart".to_owned(),
        },
    );
    let observer = harness.clone();
    let (host, counts) = review_host(harness, None);

    assert_eq!(
        restart_eligible(&host, &fixture.issue, 1),
        RestartFromCodeEligibility::Eligible {
            code_step: "code".to_owned(),
            reopened: vec!["code".to_owned(), "test".to_owned(), "review".to_owned()],
        }
    );
    let applied = host
        .restart_from_code(&fixture.issue, 1)
        .expect("the restart applies");
    assert_eq!(applied.task, 1);
    assert_eq!(applied.code_step, "code");
    assert_eq!(
        applied.reopened,
        vec!["code".to_owned(), "test".to_owned(), "review".to_owned()]
    );
    assert_eq!(
        applied.attempt_window, 7,
        "the window starts after the seven rows already recorded"
    );
    assert!(
        applied.record.contains("code@01") && applied.record.contains("restart from code"),
        "the applied record names the task and reason: {}",
        applied.record
    );

    wait_for_phase(&host, &fixture.issue, Phase::Blocked);
    assert_eq!(counts.drivers(), 1, "the continuation used one driver");
    assert_eq!(
        counts.live(),
        0,
        "the worker finished and released its driver"
    );
    assert_eq!(host.snapshot().driving().count(), 0);
    let calls = observer.calls();
    assert_eq!(
        calls.len(),
        2,
        "only task 01's code and review reran: {calls:?}"
    );
    assert_eq!(calls[0].step.id, "code");
    assert_eq!(calls[0].task, Some(1));
    assert_eq!(
        calls[0].attempt, 1,
        "the fresh attempt window starts code again at attempt 1"
    );
    assert_eq!(calls[1].step.id, "review");
    assert_eq!(calls[1].task, Some(1));
    assert!(
        !calls.iter().any(|call| call.task == Some(2)),
        "task 02 must not run again: {calls:?}"
    );

    let run = Document::read(fixture.issue.join("run.md")).expect("run.md");
    assert_eq!(
        run.front.get("task_attempt_windows"),
        Some("code@01=7"),
        "the fresh window is durable in run.md"
    );
    assert!(
        run.front
            .get("restarted")
            .is_some_and(|value| value.contains("code@01") && value.contains("restart from code")),
        "the restart reason is durable in run.md: {:?}",
        run.front.get("restarted")
    );
    assert!(
        run.body.contains("| code | 01 | 1 | blocked |"),
        "the earlier failed attempt stays in the journal: {}",
        run.body
    );
    assert!(
        run.body.contains("| code | 01 | 2 | done |"),
        "the earlier successful attempt stays in the journal: {}",
        run.body
    );
    assert!(
        run.body.contains("| code | 01 | 1 | done |"),
        "the restarted code attempt is recorded at attempt 1: {}",
        run.body
    );
    assert_eq!(
        rows_for_task(&run, 2),
        task_two_before,
        "task 02's rows are untouched: {}",
        run.body
    );
    assert_eq!(
        fs::read(fixture.issue.join("spec.md")).expect("spec"),
        spec_before
    );
    assert_eq!(
        fs::read(warp_flow_core::layout::pinned_workflow(&fixture.issue)).expect("workflow"),
        workflow_before
    );
    assert_eq!(
        fs::read(fixture.issue.join("review-02.md")).expect("review 02"),
        review_two_before
    );
    assert_eq!(
        eligible(&host, &fixture.issue, 2),
        RequestChangesEligibility::Eligible {
            review_step: "review".to_owned(),
            target: "code".to_owned(),
            round: 1,
            budget: 2,
        },
        "task 02's review budget is untouched by restarting task 01"
    );
    host.shutdown_within(Duration::from_millis(500));
}

#[test]
fn restart_from_code_survives_a_failed_turn_and_resumes_on_a_fresh_host() {
    let fixture = Fixture::new("restart-resume", REVIEW_WORKFLOW);
    fixture.task(2, "Second task");
    fixture.seed_reviewed_run_with_a_code_retry(2);
    let review_two_before = fs::read(fixture.issue.join("review-02.md")).expect("review 02");
    let run_before = Document::read(fixture.issue.join("run.md")).expect("run.md");
    let task_two_before = rows_for_task(&run_before, 2);

    // The first host applies the action and then the continuation's driver
    // fails before it can write a row. The action itself must already be
    // durable on disk for the next host.
    let first = Host::with_factory(|_| Ok(Box::new(FailingDriver) as Box<dyn Driver + Send>));
    let applied = first
        .restart_from_code(&fixture.issue, 1)
        .expect("the action itself applies");
    assert_eq!(applied.attempt_window, 7);
    wait_for_phase(&first, &fixture.issue, Phase::Failed);
    let run = Document::read(fixture.issue.join("run.md")).expect("run.md");
    assert_eq!(run.front.get("task_attempt_windows"), Some("code@01=7"));
    assert!(
        run.front
            .get("restarted")
            .is_some_and(|value| value.contains("code@01")),
        "{:?}",
        run.front.get("restarted")
    );
    assert!(run.body.contains("| code | 01 | 2 | done |"));
    assert_eq!(
        run_status(&fixture.issue).as_deref(),
        Some("running"),
        "the action leaves the open record for the next driver"
    );
    first.shutdown_within(Duration::from_millis(500));

    // A fresh host replays the durable window: task 01's review is un-completed
    // so Request changes is unavailable, while the restart itself is still
    // available, and resuming the run reruns only task 01's lane at attempt 1.
    let mut harness = FakeHarness::new();
    harness.script(
        "code",
        Scripted::Done {
            files: Vec::new(),
            text: "coded after the restart".to_owned(),
        },
    );
    harness.script(
        "review",
        Scripted::Done {
            files: vec![(fixture.issue.join("review-01.md"), review_document("ready"))],
            text: "reviewed after the restart".to_owned(),
        },
    );
    let observer = harness.clone();
    let (second, counts) = review_host(harness, None);
    let RequestChangesEligibility::Refused { reason } = eligible(&second, &fixture.issue, 1) else {
        panic!("the fresh host should see task 01's review un-completed");
    };
    assert!(reason.contains("no completed review step"), "{reason}");
    assert_eq!(
        restart_eligible(&second, &fixture.issue, 1),
        RestartFromCodeEligibility::Eligible {
            code_step: "code".to_owned(),
            reopened: vec!["code".to_owned(), "test".to_owned(), "review".to_owned()],
        }
    );
    second
        .resume(&fixture.issue)
        .expect("resume the restarted run");
    wait_for_phase(&second, &fixture.issue, Phase::Blocked);
    assert_eq!(counts.drivers(), 1);
    assert_eq!(counts.live(), 0);
    let calls = observer.calls();
    assert_eq!(
        calls.len(),
        2,
        "the fresh host reran only task 01's code and review: {calls:?}"
    );
    assert_eq!(calls[0].step.id, "code");
    assert_eq!(calls[0].task, Some(1));
    assert_eq!(
        calls[0].attempt, 1,
        "the replayed window starts task 01's code at attempt 1"
    );
    assert_eq!(calls[1].step.id, "review");
    assert_eq!(calls[1].task, Some(1));
    let after = Document::read(fixture.issue.join("run.md")).expect("run.md");
    assert!(
        after.body.contains("| code | 01 | 1 | done |"),
        "{}",
        after.body
    );
    assert_eq!(rows_for_task(&after, 2), task_two_before);
    assert_eq!(
        fs::read(fixture.issue.join("review-02.md")).expect("review 02"),
        review_two_before
    );
    second.shutdown_within(Duration::from_millis(500));
}

#[test]
fn restart_from_code_refuses_an_unstarted_run_without_mutation_or_a_worker() {
    let fixture = Fixture::new("restart-no-run", REVIEW_WORKFLOW);
    let (host, counts) = review_host(FakeHarness::new(), None);
    let before = snapshot(&fixture.issue);
    let reason = restart_refused_action(&host, &fixture.issue, 1, &counts);
    assert!(reason.contains("no run record"), "{reason}");
    assert_eq!(
        snapshot(&fixture.issue),
        before,
        "the refused restart wrote the unstarted issue folder"
    );
}

#[test]
fn restart_from_code_refuses_an_unknown_task_without_mutation_or_a_worker() {
    let fixture = Fixture::new("restart-unknown-task", REVIEW_WORKFLOW);
    fixture.seed_reviewed_run(1);
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = restart_refused_action(&host, &fixture.issue, 99, &counts);
    assert!(
        reason.contains("task 99") && reason.contains("not in"),
        "{reason}"
    );
}

#[test]
fn restart_from_code_refuses_a_closed_record_without_mutation_or_a_worker() {
    let fixture = Fixture::new("restart-closed", REVIEW_WORKFLOW);
    fixture.seed_reviewed_run(1);
    fixture.set_run_status("done");
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = restart_refused_action(&host, &fixture.issue, 1, &counts);
    assert!(
        reason.contains("closed") && reason.contains("done"),
        "{reason}"
    );
}

#[test]
fn restart_from_code_refuses_an_open_question_without_mutation_or_a_worker() {
    let fixture = Fixture::new("restart-open-question", REVIEW_WORKFLOW);
    fixture.seed_reviewed_run(1);
    fixture.open_question();
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = restart_refused_action(&host, &fixture.issue, 1, &counts);
    assert!(
        reason.contains("question") && reason.contains("open"),
        "{reason}"
    );
}

#[test]
fn restart_from_code_refuses_a_workflow_without_a_code_step() {
    let fixture = Fixture::new("restart-no-code-step", REVIEW_NO_CODE_WORKFLOW);
    fixture.write_run("blocked", "");
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = restart_refused_action(&host, &fixture.issue, 1, &counts);
    assert!(
        reason.contains("pinned flow") && reason.contains("code step"),
        "{reason}"
    );
}

#[test]
fn restart_from_code_refuses_a_task_with_no_code_work_started() {
    let fixture = Fixture::new("restart-never-started", REVIEW_WORKFLOW);
    fixture.write_run("blocked", "");
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = restart_refused_action(&host, &fixture.issue, 1, &counts);
    assert!(
        reason.contains("no recorded branch") && reason.contains("restarting from code"),
        "{reason}"
    );
}

#[test]
fn restart_from_code_refuses_a_wrong_branch_state_without_mutation_or_a_worker() {
    let fixture = Fixture::new("restart-wrong-branch", REVIEW_WORKFLOW);
    fixture.seed_reviewed_run(1);
    fixture.set_branch(1, "agent/01-missing");
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = restart_refused_action(&host, &fixture.issue, 1, &counts);
    assert!(
        reason.contains("agent/01-missing")
            && reason.contains("branch")
            && reason.contains("does not exist")
            && reason.contains("restarting from code"),
        "{reason}"
    );
}

#[test]
fn restart_from_code_refuses_a_started_merge_without_mutation_or_a_worker() {
    let fixture = Fixture::new("restart-merge-started", REVIEW_MERGE_WORKFLOW);
    fixture.seed_reviewed_run(1);
    fixture.append_row("| merge | 01 | 1 | empty | 2026-01-01T00:04:00Z |");
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = restart_refused_action(&host, &fixture.issue, 1, &counts);
    assert!(
        reason.contains("merge") && reason.contains("started"),
        "{reason}"
    );
}

#[test]
fn restart_from_code_refuses_a_landed_merge_without_mutation_or_a_worker() {
    let fixture = Fixture::new("restart-merge-landed", REVIEW_MERGE_WORKFLOW);
    fixture.seed_reviewed_run(1);
    fixture.append_row("| merge | 01 | 1 | merged | 2026-01-01T00:04:00Z |");
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = restart_refused_action(&host, &fixture.issue, 1, &counts);
    assert!(
        reason.contains("merge") && reason.contains("landed"),
        "{reason}"
    );
}

#[test]
fn restart_from_code_refuses_an_in_flight_merge_without_mutation_or_a_worker() {
    let fixture = Fixture::new("restart-merge-in-flight", REVIEW_MERGE_WORKFLOW);
    fixture.seed_reviewed_run(1);
    let _live = hold_run_lock(&fixture);
    fixture.set_running("merge@01");
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = restart_refused_action(&host, &fixture.issue, 1, &counts);
    assert!(
        reason.contains("merge") && reason.contains("in flight"),
        "{reason}"
    );
}

#[test]
fn restore_last_good_applies_through_a_worker_pauses_at_code_and_survives_a_new_host() {
    let fixture = Fixture::new("restore-success", REVIEW_WORKFLOW);
    fixture.task(2, "Second task");
    fixture.seed_reviewed_run(2);
    let (branch_one, worktree_one) = create_task_worktree(&fixture, 1);
    let (branch_two, worktree_two) = create_task_worktree(&fixture, 2);

    fs::write(worktree_one.join("committed.txt"), "task one committed\n")
        .expect("task one committed file");
    run_git(&worktree_one, &["add", "committed.txt"]);
    run_git(&worktree_one, &["commit", "--quiet", "-m", "task one work"]);
    fs::write(worktree_one.join("dirty.txt"), "task one uncommitted\n")
        .expect("task one uncommitted file");

    fs::write(worktree_two.join("task-two.txt"), "task two work\n")
        .expect("task two committed file");
    run_git(&worktree_two, &["add", "task-two.txt"]);
    run_git(&worktree_two, &["commit", "--quiet", "-m", "task two work"]);
    fs::write(
        worktree_two.join("task-two-dirty.txt"),
        "task two uncommitted\n",
    )
    .expect("task two uncommitted file");

    // `main` advances after both branches forked: the restore resets task 01's
    // branch to its fork point and never moves `main`.
    fs::write(fixture.repo.join("main-only.txt"), "only on main\n").expect("main-only file");
    run_git(&fixture.repo, &["add", "main-only.txt"]);
    run_git(&fixture.repo, &["commit", "--quiet", "-m", "main advances"]);
    let main_head = git_stdout(&fixture.repo, &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    let base = git_stdout(&fixture.repo, &["merge-base", "main", &branch_one])
        .trim()
        .to_owned();
    let task_two_head = git_stdout(&fixture.repo, &["rev-parse", &branch_two])
        .trim()
        .to_owned();

    // A durable review finding the restore must preserve.
    match warp_flow_core::review::request_changes(&fixture.issue, 1, "Keep the finding.")
        .expect("request changes")
    {
        warp_flow_core::review::RequestChangesOutcome::Applied(_) => {}
        other => panic!("expected the finding to be written, got {other:?}"),
    }
    let before_issue = snapshot(&fixture.issue);
    let before_run = Document::read(fixture.issue.join("run.md")).expect("run.md");
    let rows_before = log_rows(&before_run).len();
    let task_two_rows = rows_for_task(&before_run, 2);

    let harness = FakeHarness::new();
    let observer = harness.clone();
    let (host, counts) = review_host(harness, None);
    assert_eq!(
        restore_eligible(&host, &fixture.issue, 1),
        RestoreLastGoodEligibility::Eligible {
            branch: branch_one.clone(),
            code_step: "code".to_owned(),
            reopened: vec!["code".to_owned(), "test".to_owned(), "review".to_owned()],
        }
    );
    assert_eq!(
        snapshot(&fixture.issue),
        before_issue,
        "the restore eligibility query wrote the issue folder"
    );
    let applied = host
        .restore_last_good(&fixture.issue, 1)
        .expect("the restore applies");
    assert_eq!(applied.task, 1);
    assert_eq!(applied.branch, branch_one);
    assert_eq!(applied.base, base);
    assert_eq!(applied.code_step, "code");
    assert_eq!(
        applied.reopened,
        vec!["code".to_owned(), "test".to_owned(), "review".to_owned()]
    );
    assert_eq!(
        applied.attempt_window, rows_before,
        "the window starts after the rows the record already holds"
    );
    assert!(
        applied.record.contains("code@01") && applied.record.contains("restore last good"),
        "the applied record names the task and the reason: {}",
        applied.record
    );
    assert_eq!(
        applied.removed_worktree.as_ref(),
        Some(&worktree_one),
        "the task's worktree was removed"
    );

    // No session starts: no driver, no harness call, no worker driving; the
    // host is paused at task 01's code step.
    assert_eq!(counts.drivers(), 0, "the restore built a driver");
    assert_eq!(counts.live(), 0, "the restore left a driver alive");
    assert!(
        observer.calls().is_empty(),
        "the restore started a session: {:?}",
        observer.calls()
    );
    assert_eq!(host.phase(&fixture.issue), Some(Phase::Paused));
    let host_snapshot = host.snapshot();
    assert_eq!(host_snapshot.driving().count(), 0);
    let run_snapshot = host_snapshot
        .run(&fixture.issue)
        .expect("the restore leaves the paused run in the host snapshot");
    assert_eq!(run_snapshot.phase, Phase::Paused);
    assert_eq!(
        run_snapshot.status,
        Some(warp_flow::store::RunState::Paused)
    );
    assert_eq!(run_status(&fixture.issue).as_deref(), Some("paused"));

    // The branch is at its base, its worktree and old files are gone; `main`
    // and task 02 keep their refs, worktrees and files.
    assert_eq!(
        git_stdout(&fixture.repo, &["rev-parse", &branch_one]).trim(),
        base
    );
    assert_eq!(
        git_stdout(
            &fixture.repo,
            &["rev-list", "--count", &format!("main..{branch_one}")]
        )
        .trim(),
        "0",
        "the task branch carries no commits over `main`"
    );
    assert!(!worktree_one.exists(), "the task worktree folder is gone");
    assert!(
        !git_stdout(&fixture.repo, &["worktree", "list", "--porcelain"])
            .contains(&worktree_one.display().to_string()),
        "the task worktree is still registered"
    );
    let repo = Repo::open(&fixture.repo).expect("repo opens");
    let issue = Issue::open(&fixture.issue).expect("issue opens");
    let task_one = issue.task(1).expect("task 01").clone();
    assert!(
        TaskWorktree::find(&repo, &task_one)
            .expect("worktree lookup")
            .is_none()
    );
    let diff = warp_flow_core::diff::task_diff(&repo, &task_one).expect("task diff");
    assert!(
        diff.files.is_empty(),
        "the task still has a diff: {:?}",
        diff.files
    );
    assert_eq!(diff.commits, 0);
    assert_eq!(
        git_stdout(&fixture.repo, &["rev-parse", "HEAD"]).trim(),
        main_head,
        "`main` moved during the restore"
    );
    assert!(
        fixture.repo.join("main-only.txt").is_file(),
        "the `main` file was discarded"
    );
    assert_eq!(
        git_stdout(&fixture.repo, &["rev-parse", &branch_two]).trim(),
        task_two_head,
        "task 02's branch moved"
    );
    assert!(worktree_two.join("task-two.txt").is_file());
    assert!(worktree_two.join("task-two-dirty.txt").is_file());

    // Only run.md changed under the issue folder: findings, review artifacts,
    // spec, pinned graph and task files are byte-for-byte intact.
    let after_issue = snapshot(&fixture.issue);
    for (path, bytes) in &before_issue {
        if path == &PathBuf::from("run.md") {
            continue;
        }
        assert_eq!(
            after_issue.get(path),
            Some(bytes),
            "the restore rewrote {}",
            path.display()
        );
    }
    for path in after_issue.keys() {
        assert!(
            before_issue.contains_key(path) || path == &PathBuf::from("run.md"),
            "the restore added {}",
            path.display()
        );
    }
    assert!(fixture.issue.join("findings/01.md").is_file());

    let run = Document::read(fixture.issue.join("run.md")).expect("run.md");
    assert_eq!(run.front.get("status"), Some("paused"));
    assert_eq!(run.front.get("running"), None);
    assert_eq!(
        run.front.get("paused_at"),
        Some("code@01"),
        "the paused position names the task's code step"
    );
    assert_eq!(
        run.front.get("task_attempt_windows"),
        Some(format!("code@01={rows_before}").as_str())
    );
    assert!(
        run.front
            .get("restored")
            .is_some_and(|value| value.contains("code@01") && value.contains("restore last good")),
        "the restore decision is durable: {:?}",
        run.front.get("restored")
    );
    assert_eq!(
        log_rows(&run),
        log_rows(&before_run),
        "the restore wrote a log row"
    );
    assert_eq!(
        rows_for_task(&run, 2),
        task_two_rows,
        "task 02's rows changed: {}",
        run.body
    );
    host.shutdown_within(Duration::from_millis(500));

    // A fresh host (the app restarted) resumes from the durable record: the
    // recorded branch is recreated at its base and code runs freshly in it.
    let mut harness = FakeHarness::new();
    harness.script(
        "code",
        Scripted::Done {
            files: vec![(PathBuf::from("fresh.txt"), "fresh code\n".to_owned())],
            text: "coded fresh".to_owned(),
        },
    );
    harness.script(
        "review",
        Scripted::Done {
            files: vec![(fixture.issue.join("review-01.md"), review_document("ready"))],
            text: "reviewed fresh".to_owned(),
        },
    );
    let observer = harness.clone();
    let (second, second_counts) = review_host(harness, None);
    second
        .resume(&fixture.issue)
        .expect("resume the restored run");
    wait_for_phase(&second, &fixture.issue, Phase::Blocked);
    assert_eq!(second_counts.drivers(), 1, "the resume used one driver");
    assert_eq!(second_counts.live(), 0);
    let calls = observer.calls();
    assert_eq!(
        calls.len(),
        2,
        "only task 01's code and review reran: {calls:?}"
    );
    assert_eq!(calls[0].step.id, "code");
    assert_eq!(calls[0].task, Some(1));
    assert_eq!(calls[0].attempt, 1, "the fresh code attempt starts at 1");
    assert_eq!(
        calls[0].workdir, worktree_one,
        "code ran in the recreated worktree of the recorded branch"
    );
    assert_eq!(calls[1].step.id, "review");
    assert_eq!(calls[1].task, Some(1));
    let worktree = TaskWorktree::find(&repo, &task_one)
        .expect("worktree lookup")
        .expect("the recorded branch was reattached");
    assert_eq!(worktree.branch, branch_one);
    assert_eq!(worktree.path, worktree_one);
    assert_eq!(
        git_stdout(&worktree.path, &["rev-parse", "HEAD"]).trim(),
        base,
        "the recreated worktree starts at the branch base"
    );
    assert!(!worktree.path.join("committed.txt").exists());
    assert!(!worktree.path.join("dirty.txt").exists());
    assert_eq!(
        fs::read_to_string(worktree.path.join("fresh.txt")).expect("fresh file"),
        "fresh code\n"
    );
    assert!(worktree.path.join("readme.md").is_file());
    assert_eq!(
        git_stdout(&fixture.repo, &["rev-parse", "HEAD"]).trim(),
        main_head,
        "the resume moved `main`"
    );
    assert_eq!(
        git_stdout(&fixture.repo, &["rev-parse", &branch_two]).trim(),
        task_two_head
    );
    assert!(worktree_two.join("task-two.txt").is_file());
    assert_eq!(
        fs::read(fixture.issue.join("review-02.md")).expect("review 02"),
        before_issue[&PathBuf::from("review-02.md")],
        "task 02's review artifact was rewritten"
    );
    assert!(fixture.issue.join("findings/01.md").is_file());
    let after = Document::read(fixture.issue.join("run.md")).expect("run.md");
    assert_eq!(after.front.get("status"), Some("blocked"));
    assert_eq!(
        after.front.get("task_attempt_windows"),
        Some(format!("code@01={rows_before}").as_str()),
        "the task window survives the resume"
    );
    assert!(
        after
            .front
            .get("restored")
            .is_some_and(|value| value.contains("code@01") && value.contains("restore last good")),
        "the restore decision survives the resume: {:?}",
        after.front.get("restored")
    );
    assert!(
        after
            .body
            .contains("| review | 01 | 1 | sent-back:code:verdict_changes |"),
        "the earlier review round stays in the journal: {}",
        after.body
    );
    assert_eq!(
        after.body.matches("| code | 01 | 1 | done |").count(),
        2,
        "the old attempt and the fresh attempt are both recorded: {}",
        after.body
    );
    assert_eq!(
        rows_for_task(&after, 2),
        task_two_rows,
        "task 02's rows changed after the resume: {}",
        after.body
    );
    second.shutdown_within(Duration::from_millis(500));
}

#[test]
fn restore_last_good_refuses_an_unstarted_run_without_mutation_or_a_worker() {
    let fixture = Fixture::new("restore-no-run", REVIEW_WORKFLOW);
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = restore_refused_action(&host, &fixture.issue, &fixture.repo, 1, &counts);
    assert!(reason.contains("no run record"), "{reason}");
}

#[test]
fn restore_last_good_refuses_an_unknown_task_without_mutation_or_a_worker() {
    let fixture = Fixture::new("restore-unknown-task", REVIEW_WORKFLOW);
    fixture.seed_reviewed_run(1);
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = restore_refused_action(&host, &fixture.issue, &fixture.repo, 99, &counts);
    assert!(
        reason.contains("task 99") && reason.contains("not in"),
        "{reason}"
    );
}

#[test]
fn restore_last_good_refuses_a_closed_record_without_mutation_or_a_worker() {
    let fixture = Fixture::new("restore-closed", REVIEW_WORKFLOW);
    fixture.seed_reviewed_run(1);
    fixture.set_run_status("done");
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = restore_refused_action(&host, &fixture.issue, &fixture.repo, 1, &counts);
    assert!(
        reason.contains("closed") && reason.contains("done"),
        "{reason}"
    );
}

#[test]
fn restore_last_good_refuses_an_open_question_without_mutation_or_a_worker() {
    let fixture = Fixture::new("restore-open-question", REVIEW_WORKFLOW);
    fixture.seed_reviewed_run(1);
    fixture.open_question();
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = restore_refused_action(&host, &fixture.issue, &fixture.repo, 1, &counts);
    assert!(
        reason.contains("question") && reason.contains("open"),
        "{reason}"
    );
}

#[test]
fn restore_last_good_refuses_a_task_without_a_recorded_branch_without_mutation_or_a_worker() {
    let fixture = Fixture::new("restore-no-branch", REVIEW_WORKFLOW);
    fixture.seed_reviewed_run(1);
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = restore_refused_action(&host, &fixture.issue, &fixture.repo, 1, &counts);
    assert!(
        reason.contains("no recorded branch") && reason.contains("restoring"),
        "{reason}"
    );
}

#[test]
fn restore_last_good_refuses_a_wrong_branch_state_without_mutation_or_a_worker() {
    let fixture = Fixture::new("restore-wrong-branch", REVIEW_WORKFLOW);
    fixture.seed_reviewed_run(1);
    fixture.set_branch(1, "agent/01-missing");
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = restore_refused_action(&host, &fixture.issue, &fixture.repo, 1, &counts);
    assert!(
        reason.contains("agent/01-missing")
            && reason.contains("does not exist")
            && reason.contains("restoring"),
        "{reason}"
    );
}

#[test]
fn restore_last_good_refuses_a_task_with_no_code_work_without_mutation_or_a_worker() {
    let fixture = Fixture::new("restore-no-code", REVIEW_WORKFLOW);
    let _ = create_task_worktree(&fixture, 1);
    fixture.write_run("blocked", "");
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = restore_refused_action(&host, &fixture.issue, &fixture.repo, 1, &counts);
    assert!(
        reason.contains("no code work") && reason.contains("restoring"),
        "{reason}"
    );
}

#[test]
fn restore_last_good_refuses_a_workflow_without_a_code_step() {
    let fixture = Fixture::new("restore-no-code-step", REVIEW_NO_CODE_WORKFLOW);
    fixture.write_run("blocked", "");
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = restore_refused_action(&host, &fixture.issue, &fixture.repo, 1, &counts);
    assert!(
        reason.contains("pinned flow") && reason.contains("code step"),
        "{reason}"
    );
}

#[test]
fn restore_last_good_refuses_a_started_merge_without_mutation_or_a_worker() {
    let fixture = Fixture::new("restore-merge-started", REVIEW_MERGE_WORKFLOW);
    fixture.seed_reviewed_run(1);
    fixture.append_row("| merge | 01 | 1 | empty | 2026-01-01T00:04:00Z |");
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = restore_refused_action(&host, &fixture.issue, &fixture.repo, 1, &counts);
    assert!(
        reason.contains("merge") && reason.contains("started"),
        "{reason}"
    );
}

#[test]
fn restore_last_good_refuses_a_landed_merge_without_mutation_or_a_worker() {
    let fixture = Fixture::new("restore-merge-landed", REVIEW_MERGE_WORKFLOW);
    fixture.seed_reviewed_run(1);
    fixture.append_row("| merge | 01 | 1 | merged | 2026-01-01T00:04:00Z |");
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = restore_refused_action(&host, &fixture.issue, &fixture.repo, 1, &counts);
    assert!(
        reason.contains("merge") && reason.contains("landed"),
        "{reason}"
    );
}

#[test]
fn restore_last_good_refuses_an_in_flight_merge_without_mutation_or_a_worker() {
    let fixture = Fixture::new("restore-merge-in-flight", REVIEW_MERGE_WORKFLOW);
    fixture.seed_reviewed_run(1);
    let _live = hold_run_lock(&fixture);
    fixture.set_running("merge@01");
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = restore_refused_action(&host, &fixture.issue, &fixture.repo, 1, &counts);
    assert!(
        reason.contains("merge") && reason.contains("in flight"),
        "{reason}"
    );
}

#[test]
fn an_approve_result_no_holds_the_result_through_the_host_and_a_later_approval_runs_cleanup() {
    let fixture = Fixture::new("held-flow", HELD_CLEANUP_WORKFLOW);
    let (branch, worktree) = fixture.seed_held_ready();
    let mut harness = FakeHarness::new();
    harness.script(
        "summary",
        Scripted::Done {
            files: vec![(
                fixture.issue.join("summary.md"),
                "# Summary\n\nOne landed task.\n".to_owned(),
            )],
            text: "summarized".to_owned(),
        },
    );
    let (host, counts) = review_host(harness, None);
    host.start(&fixture.issue).expect("start the run");
    wait_for_phase(&host, &fixture.issue, Phase::Waiting);

    let question = fixture.issue.join("questions/01.md");
    let open = Document::read(&question).expect("question parses");
    assert_eq!(open.front.get("asked_by"), Some("approve-result"));
    assert_eq!(open.front.get("state"), Some("open"));

    host.answer(&fixture.issue, &question, "no")
        .expect("answer no");
    wait_for_phase(&host, &fixture.issue, Phase::Blocked);

    let held = Document::read(fixture.issue.join("run.md")).expect("run.md parses");
    assert_eq!(held.front.get("status"), Some("blocked"));
    assert_eq!(
        held.front.get("held_result"),
        Some("true"),
        "the host's answer path writes the durable held marker"
    );
    assert!(
        !held.body.contains("| cleanup |"),
        "cleanup must not start while the result is held:\n{}",
        held.body
    );
    assert!(
        !held.body.contains("| approve-result | - | 1 | done |"),
        "a `no` is never recorded as approval:\n{}",
        held.body
    );
    let consumed = Document::read(&question).expect("question parses");
    assert_eq!(consumed.front.get("state"), Some("consumed"));
    assert_eq!(
        consumed.front.get("answer"),
        Some("no"),
        "the `no` is preserved, not rewritten as yes"
    );
    assert!(
        !fixture.issue.join("questions/02.md").exists(),
        "no new open question is written"
    );
    assert!(fixture.issue.join("summary.md").is_file());
    assert!(
        !git_stdout(&fixture.repo, &["branch", "--list", &branch])
            .trim()
            .is_empty(),
        "the recorded branch is preserved"
    );
    assert!(worktree.is_dir(), "the worktree is preserved");
    assert_eq!(run_status(&fixture.issue).as_deref(), Some("blocked"));
    assert_eq!(
        counts.live(),
        0,
        "the answering worker stopped at the block"
    );
    assert_eq!(host.phase(&fixture.issue), Some(Phase::Blocked));

    let scanned_snapshot = warp_flow::store::scan(std::slice::from_ref(&fixture.repo));
    let scanned = scanned_snapshot
        .runs()
        .find(|run| run.key.id == "demo")
        .expect("the held run is scanned");
    assert!(
        scanned.held_result,
        "the store scans the durable `held_result: true` marker"
    );
    assert_eq!(scanned.status, warp_flow::store::RunState::Blocked);

    let before_query = snapshot(&fixture.issue);
    let query = held_eligible(&host, &fixture.issue);
    assert_eq!(
        query,
        ApproveHeldResultEligibility::Eligible {
            gate: "approve-result".to_owned(),
        }
    );
    assert_eq!(held_from_task_query(&host, &fixture.issue, 1), query);
    assert_eq!(
        snapshot(&fixture.issue),
        before_query,
        "the eligibility query is read-only"
    );
    let before_git = repo_state(&fixture.repo);
    host.shutdown_within(Duration::from_millis(500));

    // A fresh host sees the same durable held state and can approve it: the
    // action and its continuation survive a restart.
    let (second, second_counts) = review_host(FakeHarness::new(), None);
    assert_eq!(repo_state(&fixture.repo), before_git);
    assert_eq!(held_eligible(&second, &fixture.issue), query);
    let applied = second
        .approve_held_result(&fixture.issue)
        .expect("approve the held result");
    assert_eq!(applied.gate, "approve-result");
    assert!(
        applied.record.contains("held result approved"),
        "{}",
        applied.record
    );
    wait_for_phase(&second, &fixture.issue, Phase::Done);

    let done = Document::read(fixture.issue.join("run.md")).expect("run.md parses");
    assert_eq!(done.front.get("status"), Some("done"));
    assert_eq!(
        done.front.get("held_result"),
        None,
        "the later approval clears the held marker"
    );
    assert!(
        done.body.contains(&applied.record),
        "the approval is durable in the record:\n{}",
        done.body
    );
    assert!(
        done.body.contains("| cleanup | - | 1 | done |"),
        "cleanup follows the approval:\n{}",
        done.body
    );
    let rows = log_rows(&done);
    let at = |needle: &str| {
        rows.iter()
            .position(|row| row.contains(needle))
            .unwrap_or_else(|| panic!("missing row `{needle}`: {rows:?}"))
    };
    let summary_at = at("| summary | - | 1 | done |");
    let waiting_at = at("| approve-result | - | 1 | waiting |");
    let held_at = at("| approve-result | - | 1 | held |");
    let approved_at = at("| approve-result | - | 1 | done |");
    let cleanup_at = at("| cleanup | - | 1 | done |");
    assert!(
        summary_at < waiting_at
            && waiting_at < held_at
            && held_at < approved_at
            && approved_at < cleanup_at,
        "cleanup follows summary -> approve-result -> cleanup: {rows:?}"
    );
    let after = Document::read(&question).expect("question parses");
    assert_eq!(after.front.get("state"), Some("consumed"));
    assert_eq!(
        after.front.get("answer"),
        Some("no"),
        "the approval does not rewrite the earlier no as a new question or yes"
    );
    assert!(
        !fixture.issue.join("questions/02.md").exists(),
        "no new question is opened"
    );
    assert!(
        git_stdout(&fixture.repo, &["branch", "--list", &branch])
            .trim()
            .is_empty(),
        "cleanup deleted the merged task branch"
    );
    assert!(
        !worktree.exists(),
        "cleanup removed the merged task worktree"
    );
    assert!(
        fixture.issue.join("summary.md").is_file(),
        "cleanup leaves the summary alone"
    );
    let scanned_snapshot = warp_flow::store::scan(std::slice::from_ref(&fixture.repo));
    let scanned = scanned_snapshot
        .runs()
        .find(|run| run.key.id == "demo")
        .expect("the finished run is scanned");
    assert!(
        !scanned.held_result,
        "the store scan sees the held marker cleared"
    );
    assert_eq!(scanned.status, warp_flow::store::RunState::Done);
    assert_eq!(
        second_counts.drivers(),
        1,
        "the approval built one driver for the cleanup continuation"
    );
    assert_eq!(second_counts.live(), 0, "the approval's driver finished");
    second.shutdown_within(Duration::from_millis(500));
}

#[test]
fn approve_held_result_refuses_an_ordinary_blocked_run_without_mutation_or_a_worker() {
    let fixture = Fixture::new("held-ordinary", HELD_CLEANUP_WORKFLOW);
    fixture.write_run(
        "blocked",
        "| summary | - | 1 | done | 2026-01-01T00:01:00Z |\n\
         | approve-result | - | 1 | waiting | 2026-01-01T00:01:01Z |\n",
    );
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = held_refused_action(&host, &fixture.issue, &fixture.repo, &counts, &["held"]);
    assert!(reason.contains("approve-result"), "{reason}");
}

#[test]
fn approve_held_result_refuses_a_closed_record_without_mutation_or_a_worker() {
    let fixture = Fixture::new("held-closed", HELD_CLEANUP_WORKFLOW);
    fixture.write_run(
        "done",
        "| summary | - | 1 | done | 2026-01-01T00:01:00Z |\n\
         | approve-result | - | 1 | done | 2026-01-01T00:01:01Z |\n\
         | cleanup | - | 1 | done | 2026-01-01T00:01:02Z |\n",
    );
    fixture.set_held(true);
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = held_refused_action(&host, &fixture.issue, &fixture.repo, &counts, &["closed"]);
    assert!(reason.contains("done"), "{reason}");
}

#[test]
fn approve_held_result_refuses_after_cleanup_without_mutation_or_a_worker() {
    let fixture = Fixture::new("held-cleaned", HELD_CLEANUP_WORKFLOW);
    fixture.write_run(
        "blocked",
        "| summary | - | 1 | done | 2026-01-01T00:01:00Z |\n\
         | approve-result | - | 1 | done | 2026-01-01T00:01:01Z |\n\
         | cleanup | - | 1 | done | 2026-01-01T00:01:02Z |\n",
    );
    fixture.set_held(true);
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = held_refused_action(&host, &fixture.issue, &fixture.repo, &counts, &["cleanup"]);
    assert!(reason.contains("cleanup"), "{reason}");
}

#[test]
fn approve_held_result_refuses_an_open_question_without_mutation_or_a_worker() {
    let fixture = Fixture::new("held-open-question", HELD_CLEANUP_WORKFLOW);
    fixture.write_run(
        "blocked",
        "| summary | - | 1 | done | 2026-01-01T00:01:00Z |\n\
         | approve-result | - | 1 | held | 2026-01-01T00:01:01Z |\n",
    );
    fixture.set_held(true);
    fixture.open_question();
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = held_refused_action(
        &host,
        &fixture.issue,
        &fixture.repo,
        &counts,
        &["still open"],
    );
    assert!(reason.contains("question"), "{reason}");
}

#[test]
fn approve_held_result_refuses_an_in_flight_merge_without_mutation_or_a_worker() {
    let fixture = Fixture::new("held-merge-in-flight", REVIEW_MERGE_WORKFLOW);
    fixture.write_run(
        "blocked",
        "| code | 01 | 1 | done | 2026-01-01T00:01:00Z |\n\
         | test | 01 | 1 | passed | 2026-01-01T00:02:00Z |\n\
         | review | 01 | 1 | done | 2026-01-01T00:03:00Z |\n",
    );
    fixture.set_held(true);
    let _live = hold_run_lock(&fixture);
    fixture.set_running("merge@01");
    let (host, counts) = review_host(FakeHarness::new(), None);
    let reason = held_refused_action(
        &host,
        &fixture.issue,
        &fixture.repo,
        &counts,
        &["merge", "in flight"],
    );
    assert!(reason.contains("in flight"), "{reason}");
}

#[test]
fn refusals_point_at_a_new_run_when_the_pinned_flow_lacks_a_feature() {
    let no_edge = Fixture::new("refusal-copy-no-edge", REVIEW_NO_EDGE_WORKFLOW);
    no_edge.seed_reviewed_run(1);
    let (host, _counts) = review_host(FakeHarness::new(), None);
    let reason = match eligible(&host, &no_edge.issue, 1) {
        RequestChangesEligibility::Refused { reason } => reason,
        other => panic!("the no-edge flow must refuse Request changes, got {other:?}"),
    };
    assert!(
        reason.contains("pinned flow is fixed for this run") && reason.contains("start a new run"),
        "the no-edge refusal explains the immutable pin and names the real way forward: {reason}"
    );
    assert!(reason.contains("verdict_changes"), "{reason}");
    for unfollowable in [
        "add one",
        "add a harness",
        "add a `code`",
        "raise the edge",
        "restore the pinned",
    ] {
        assert!(
            !reason.contains(unfollowable),
            "the refusal must not send a person to edit the pinned flow ({unfollowable}): {reason}"
        );
    }
    host.shutdown_within(Duration::from_millis(500));

    let no_code = Fixture::new("refusal-copy-no-code", REVIEW_NO_CODE_WORKFLOW);
    no_code.seed_reviewed_run(1);
    let (host, _counts) = review_host(FakeHarness::new(), None);
    let restart = match restart_eligible(&host, &no_code.issue, 1) {
        RestartFromCodeEligibility::Refused { reason } => reason,
        other => panic!("the no-code flow must refuse Restart from code, got {other:?}"),
    };
    assert!(
        restart.contains("pinned flow is fixed for this run")
            && restart.contains("start a new run")
            && restart.contains("code step"),
        "the no-code restart refusal names the immutable pin and a new run: {restart}"
    );
    let restore = match restore_eligible(&host, &no_code.issue, 1) {
        RestoreLastGoodEligibility::Refused { reason } => reason,
        other => panic!("the no-code flow must refuse Restore last good, got {other:?}"),
    };
    assert!(
        restore.contains("pinned flow is fixed for this run")
            && restore.contains("start a new run")
            && restore.contains("code step"),
        "the no-code restore refusal names the immutable pin and a new run: {restore}"
    );
    for reason in [&restart, &restore] {
        assert!(
            !reason.contains("add a `code`"),
            "the refusal must not send a person to edit the pinned flow: {reason}"
        );
    }
    host.shutdown_within(Duration::from_millis(500));
}

#[test]
fn the_post_merge_refusal_explains_the_limit_and_a_new_run_file() {
    let fixture = Fixture::new("refusal-copy-merge", REVIEW_MERGE_WORKFLOW);
    fixture.seed_reviewed_run(1);
    fixture.append_row("| merge | 01 | 1 | merged | 2026-01-01T00:04:00Z |");
    let (host, _counts) = review_host(FakeHarness::new(), None);
    let request = match eligible(&host, &fixture.issue, 1) {
        RequestChangesEligibility::Refused { reason } => reason,
        other => panic!("a landed merge must refuse Request changes, got {other:?}"),
    };
    let restart = match restart_eligible(&host, &fixture.issue, 1) {
        RestartFromCodeEligibility::Refused { reason } => reason,
        other => panic!("a landed merge must refuse Restart from code, got {other:?}"),
    };
    let restore = match restore_eligible(&host, &fixture.issue, 1) {
        RestoreLastGoodEligibility::Refused { reason } => reason,
        other => panic!("a landed merge must refuse Restore last good, got {other:?}"),
    };
    for reason in [&request, &restart, &restore] {
        assert!(
            reason.contains("landed a merge"),
            "the refusal names the real merged row: {reason}"
        );
        assert!(
            reason.contains("for the rest of this run"),
            "the refusal says the restriction lasts the whole run: {reason}"
        );
        assert!(
            reason.contains("Start a new run"),
            "the refusal names the real way to do more work: {reason}"
        );
        assert!(
            !reason.contains("add ") && !reason.contains("raise the edge"),
            "the refusal does not send a person to edit the pinned flow: {reason}"
        );
    }
    host.shutdown_within(Duration::from_millis(500));
}

const SKIP_HOST_WORKFLOW: &str = r#"
schema = 3
name = "skip-host-probe"
revision = 1
max_parallel = 1

[[step]]
id = "check"
kind = "gate"
command = "touch .scratch/demo/checked"
cwd = "."
timeout_secs = 30
per_task = true
"#;

const RERUN_HOST_WORKFLOW: &str = r#"
schema = 3
name = "rerun-host-probe"
revision = 1
max_parallel = 1

[[step]]
id = "a"
kind = "gate"
command = "touch .scratch/demo/a-ran"
cwd = "."
timeout_secs = 30

[[step]]
id = "b"
kind = "gate"
command = "touch .scratch/demo/b-ran"
cwd = "."
timeout_secs = 30
depends_on = ["a"]
"#;

#[test]
fn skip_task_applies_through_a_worker_continues_the_run_and_refuses_bad_states() {
    let fixture = Fixture::new("host-skip", SKIP_HOST_WORKFLOW);
    fixture.write_run("blocked", "");
    let (host, counts) = review_host(FakeHarness::new(), None);

    // An empty reason is refused before any worker starts.
    let before = snapshot(&fixture.issue);
    match host.skip_task(&fixture.issue, 1, "   ") {
        Err(ReviewActionError::Refused { reason }) => {
            assert!(reason.contains("Write why"), "{reason}");
        }
        other => panic!("an empty skip reason must be refused: {other:?}"),
    }
    assert_eq!(snapshot(&fixture.issue), before);
    assert_eq!(counts.drivers(), 0);

    let applied = host
        .skip_task(&fixture.issue, 1, "not worth building")
        .expect("skip applies");
    assert_eq!(applied.task, 1);
    assert_eq!(applied.reason, "not worth building");
    assert_eq!(applied.record, "task 01 skipped: not worth building");
    wait_for_phase(&host, &fixture.issue, Phase::Done);
    let task = fs::read_to_string(fixture.issue.join("issues/01-first.md")).expect("task");
    assert!(task.contains("**Status:** wontfix"), "{task}");
    assert!(
        task.contains("**Skipped:** not worth building · "),
        "{task}"
    );
    let run = Document::read(fixture.issue.join("run.md")).expect("run.md");
    assert_eq!(run.front.get("status"), Some("done"));
    assert!(
        run.body
            .contains("**Record:** task 01 skipped: not worth building"),
        "{}",
        run.body
    );
    assert!(
        !run.body.contains("| check | 01 |"),
        "no work ran: {}",
        run.body
    );
    assert!(
        !fixture.issue.join("checked").exists(),
        "the skipped task's gate never ran"
    );
    assert_eq!(counts.live(), 0);
    host.shutdown_within(Duration::from_millis(500));

    // A closed record and an already-skipped task are refused without mutation.
    let fixture = Fixture::new("host-skip-closed", SKIP_HOST_WORKFLOW);
    fixture.write_run("done", "");
    let (host, _counts) = review_host(FakeHarness::new(), None);
    let before = snapshot(&fixture.issue);
    match host.skip_task(&fixture.issue, 1, "parked") {
        Err(ReviewActionError::Refused { reason }) => {
            assert!(reason.contains("closed"), "{reason}");
        }
        other => panic!("a closed record must refuse skip: {other:?}"),
    }
    assert_eq!(snapshot(&fixture.issue), before);
    host.shutdown_within(Duration::from_millis(500));
}

#[test]
fn rerun_from_step_applies_through_a_worker_reruns_the_closure_and_refuses_bad_steps() {
    let fixture = Fixture::new("host-rerun", RERUN_HOST_WORKFLOW);
    fixture.write_run(
        "blocked",
        "| a | - | 1 | done | 2026-01-01T00:01:00Z |\n\
         | b | - | 1 | failed | 2026-01-01T00:02:00Z |\n",
    );
    let (host, counts) = review_host(FakeHarness::new(), None);

    match host
        .rerun_from_step_eligibility(&fixture.issue, "a")
        .expect("eligibility")
    {
        RerunFromStepEligibility::Eligible { step, reopened } => {
            assert_eq!(step, "a");
            assert_eq!(reopened, vec!["a".to_owned(), "b".to_owned()]);
        }
        other => panic!("rerun from a must be eligible: {other:?}"),
    }
    let before = snapshot(&fixture.issue);
    match host.rerun_from_step(&fixture.issue, "nope") {
        Err(ReviewActionError::Refused { reason }) => {
            assert!(reason.contains("no step `nope`"), "{reason}");
        }
        other => panic!("an unknown step must be refused: {other:?}"),
    }
    assert_eq!(snapshot(&fixture.issue), before);
    assert_eq!(counts.drivers(), 0);

    let applied = host
        .rerun_from_step(&fixture.issue, "a")
        .expect("rerun applies");
    assert_eq!(applied.step, "a");
    assert_eq!(applied.reopened, vec!["a".to_owned(), "b".to_owned()]);
    assert_eq!(applied.attempt_window, 2);
    assert_eq!(applied.window, "a@2");
    wait_for_phase(&host, &fixture.issue, Phase::Done);
    let run = Document::read(fixture.issue.join("run.md")).expect("run.md");
    assert_eq!(run.front.get("step_windows"), Some("a@2"));
    assert_eq!(run.front.get("status"), Some("done"));
    assert_eq!(run.body.matches("| a | - |").count(), 2, "{}", run.body);
    assert_eq!(run.body.matches("| b | - |").count(), 2, "{}", run.body);
    assert!(fixture.issue.join("a-ran").exists());
    assert!(fixture.issue.join("b-ran").exists());
    assert_eq!(counts.live(), 0);

    // A closed record refuses a rerun without mutation.
    let before = snapshot(&fixture.issue);
    match host.rerun_from_step(&fixture.issue, "a") {
        Err(ReviewActionError::Refused { reason }) => {
            assert!(reason.contains("closed"), "{reason}");
        }
        other => panic!("a closed record must refuse rerun: {other:?}"),
    }
    assert_eq!(snapshot(&fixture.issue), before);
    assert_eq!(counts.drivers(), 1, "no driver was built for the refusal");
    host.shutdown_within(Duration::from_millis(500));
}
