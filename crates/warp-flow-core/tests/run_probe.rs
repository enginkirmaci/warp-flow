//! End-to-end probe: the engine loop over a real temp issue folder, with a
//! scripted harness and real gates. No model, no network, no repository.
//!
//! The probe is the specification for the run's observable record: task order
//! follows `Blocked by:`, `run.md` carries every attempt, a failed gate leaves a
//! repair and stops at the attempt budget, and a question pauses the run.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use warp_flow_core::artifact::{Document, Issue, Status};
use warp_flow_core::control::{Control, Signal};
use warp_flow_core::graph::Workflow;
use warp_flow_core::harness::{FakeHarness, Harness, Scripted, StepOutcome, StepRequest};
use warp_flow_core::layout;
use warp_flow_core::run::{MemoryLog, RunStatus, Runner, RunnerConfig};
use warp_flow_core::worktree::Repo;

/// A temp directory that removes itself. The engine has no dev-dependencies so
/// that `cargo test -p warp-flow-core` works on the non-member path package.
struct ScratchDir {
    path: PathBuf,
}

impl ScratchDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "warp-flow-probe-{}-{nanos}-{}",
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

/// A temp repository holding one issue folder.
struct World {
    _dir: ScratchDir,
    root: PathBuf,
    issue: PathBuf,
}

impl World {
    fn new(workflow: &str) -> Self {
        let dir = ScratchDir::new();
        let root = dir.path().to_path_buf();
        let issue = root.join(".scratch/warpflow-probe");
        fs::create_dir_all(issue.join("issues")).expect("issue folder");
        fs::write(issue.join("spec.md"), "# Spec\n").expect("spec");
        fs::write(layout::pinned_workflow(&issue), workflow).expect("workflow.toml");
        Self {
            _dir: dir,
            root,
            issue,
        }
    }

    /// Write task `number` and return its path and exact contents.
    fn task(&self, number: u32, title: &str, blocked_by: &str) -> (PathBuf, String) {
        let path = self
            .issue
            .join("issues")
            .join(format!("{number:02}-task.md"));
        let text = task_text(number, title, blocked_by);
        fs::write(&path, &text).expect("task file");
        (path, text)
    }

    fn runner(&self, harness: FakeHarness) -> Runner<FakeHarness> {
        let workflow =
            Workflow::read(layout::pinned_workflow(&self.issue)).expect("workflow parses");
        let mut config = RunnerConfig::new(&self.issue, workflow, harness);
        config.workdir = self.root.clone();
        Runner::new(config).expect("runner")
    }

    /// Make the temp root a git repository with one commit, so a merge step has
    /// a checkout to land a branch in.
    ///
    /// The commit includes the issue folder `World::new` wrote, so `main` starts
    /// clean: anything dirty later is the test's own doing, not setup debris.
    fn git_repo(&self) {
        init_repository(&self.root);
        run_git(&self.root, &["add", "-A"]);
        run_git(&self.root, &["commit", "--quiet", "-m", "probe issue"]);
    }

    /// A runner whose repository is `repo_root`, with a log to read back.
    ///
    /// The engine's own dirty-tree check stays on: a probe that wants to start
    /// over an uncommitted file must say so with [`World::repo_runner_dirty`],
    /// which is the same opt-out a real caller would need.
    fn repo_runner<H>(&self, repo_root: &Path, harness: H) -> (Runner<H>, MemoryLog)
    where
        H: Harness + Clone + Send + Sync + 'static,
    {
        self.repo_runner_with(repo_root, harness, true)
    }

    /// [`World::repo_runner`] with the engine's dirty-tree check turned off.
    ///
    /// `Runner::build` refuses a checkout dirty outside `.scratch/` because a
    /// merge over it would fail mid-run. A probe proving that merge-time
    /// `DirtyMain` repair has to reach that state on purpose, so it opts out
    /// here the way the flag is meant to be used.
    fn repo_runner_dirty<H>(&self, repo_root: &Path, harness: H) -> (Runner<H>, MemoryLog)
    where
        H: Harness + Clone + Send + Sync + 'static,
    {
        self.repo_runner_with(repo_root, harness, false)
    }

    fn repo_runner_with<H>(
        &self,
        repo_root: &Path,
        harness: H,
        require_clean: bool,
    ) -> (Runner<H>, MemoryLog)
    where
        H: Harness + Clone + Send + Sync + 'static,
    {
        let workflow =
            Workflow::read(layout::pinned_workflow(&self.issue)).expect("workflow parses");
        let mut config = RunnerConfig::new(&self.issue, workflow, harness);
        config.workdir = repo_root.to_path_buf();
        config.repo = Some(Repo::open(repo_root).expect("repo opens"));
        config.require_clean = require_clean;
        let log = MemoryLog::new();
        config.log = Box::new(log.clone());
        (Runner::new(config).expect("runner"), log)
    }

    fn run_md(&self) -> Document {
        Document::read(self.issue.join("run.md")).expect("run.md parses")
    }
}

/// Run one git command and return its stdout, failing the test on error.
fn run_git(dir: &Path, args: &[&str]) -> String {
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

/// Make `root` a git repository with one commit and a local identity.
fn init_repository(root: &Path) {
    fs::create_dir_all(root).expect("repository directory");
    run_git(root, &["init", "--initial-branch=main", "--quiet"]);
    run_git(root, &["config", "user.email", "probe@example.com"]);
    run_git(root, &["config", "user.name", "Run Probe"]);
    run_git(root, &["config", "commit.gpgsign", "false"]);
    fs::write(root.join("readme.md"), "probe\n").expect("readme");
    run_git(root, &["add", "readme.md"]);
    run_git(root, &["commit", "--quiet", "-m", "first"]);
}

fn task_text(number: u32, title: &str, blocked_by: &str) -> String {
    format!(
        "# {number:02}: {title}\n\n\
         **What to build:** the selected commit survives a refresh.\n\
         **Blocked by:** {blocked_by}\n\
         **Status:** ready-for-agent\n\
         **Category:** feature\n\n\
         - [ ] Acceptance criterion 1\n"
    )
}

fn position(body: &str, row: &str) -> usize {
    body.find(row)
        .unwrap_or_else(|| panic!("run.md is missing `{row}` in:\n{body}"))
}

/// A task lane: a gate per task after coding, then a merge that resolves it.
const LANE: &str = r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "test"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 5
per_task = true

[[step]]
id = "merge"
kind = "harness"
skill = "code"
depends_on = ["test"]
per_task = true
"#;

#[test]
fn tasks_run_in_blocker_order() {
    // A task is settled only by a verified merge (ADR-0031), so the lane runs
    // against a real repository: code commits each task's branch and the
    // merge queue lands it; 02 may start only once 01's merge landed and
    // verified.
    let world = World::new(MERGE_LANE);
    world.task(1, "Rail keeps the selected commit", "None");
    world.task(2, "Rail keeps the selection after restart", "01");
    world.git_repo();

    let harness = OrderedCommittingHarness {
        calls: Arc::new(Mutex::new(Vec::new())),
    };
    let calls = Arc::clone(&harness.calls);
    let (mut runner, _log) = world.repo_runner(&world.root, harness);
    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    // 01 coded and merged before 02's session started.
    let seen = calls.lock().expect("calls lock").clone();
    assert_eq!(
        seen,
        vec![("code".to_owned(), Some(1)), ("code".to_owned(), Some(2)),],
        "one code session per task, blocker first"
    );

    let issue = Issue::open(&world.issue).expect("issue reopens");
    assert!(
        issue
            .tasks()
            .iter()
            .all(|task| task.status == Status::Resolved),
        "{:?}",
        issue.tasks()
    );
    assert!(
        issue.tasks().iter().all(|task| task.merged.is_some()),
        "each landed task records its merge commit: {:?}",
        issue.tasks()
    );

    let run = world.run_md();
    assert_eq!(run.front.get("status"), Some("done"));
    let code_one = position(&run.body, "| code | 01 | 1 | done |");
    let merge_one = position(&run.body, "| merge | 01 | 1 | merged |");
    let code_two = position(&run.body, "| code | 02 | 1 | done |");
    let merge_two = position(&run.body, "| merge | 02 | 1 | merged |");
    assert!(code_one < merge_one, "{}", run.body);
    assert!(merge_one < code_two, "{}", run.body);
    assert!(code_two < merge_two, "{}", run.body);
}

/// A committing harness that records which step and task each session ran for.
#[derive(Clone)]
struct OrderedCommittingHarness {
    calls: Arc<Mutex<Vec<(String, Option<u32>)>>>,
}

impl Harness for OrderedCommittingHarness {
    fn run(&mut self, request: &StepRequest) -> warp_flow_core::Result<StepOutcome> {
        self.calls
            .lock()
            .expect("calls lock")
            .push((request.step.id.clone(), request.task));
        if request.step.per_task {
            let name = format!("feature-{:02}.txt", request.task.unwrap_or(0));
            fs::write(request.workdir.join(&name), "done\n").expect("feature file");
            run_git(&request.workdir, &["add", &name]);
            run_git(&request.workdir, &["commit", "--quiet", "-m", "task work"]);
        }
        Ok(StepOutcome::Done {
            wrote: Vec::new(),
            text: "done".to_owned(),
        })
    }
}

#[test]
fn a_task_never_starts_while_its_blocker_is_unresolved() {
    let world = World::new(LANE);
    let (_first_path, _first_text) = world.task(1, "First", "None");
    let (_second_path, _second_text) = world.task(2, "Second", "01");

    let mut harness = FakeHarness::new();
    harness.script(
        "merge",
        Scripted::Done {
            files: Vec::new(),
            text: "merge did not resolve 01".to_owned(),
        },
    );

    let mut runner = world.runner(harness);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);

    let calls = runner.harness().calls();
    assert_eq!(calls.len(), 1, "02's merge must not be called");
    assert!(calls[0].prompt.contains("task 01"), "{}", calls[0].prompt);

    let run = world.run_md();
    assert_eq!(run.front.get("status"), Some("blocked"));
    assert!(
        run.body.contains("| test | 01 | 1 | passed |"),
        "{}",
        run.body
    );
    assert!(
        run.body.contains("| merge | 01 | 1 | done |"),
        "{}",
        run.body
    );
    assert!(!run.body.contains("| test | 02 |"), "{}", run.body);
    assert!(!run.body.contains("| merge | 02 |"), "{}", run.body);
    assert!(
        run.body
            .contains("tasks 01 `First` (ready-for-agent), 02 `Second` (ready-for-agent)"),
        "the blocked sentence names both tasks and their status: {}",
        run.body
    );

    let issue = Issue::open(&world.issue).expect("issue reopens");
    assert_eq!(issue.task(1).expect("task 1").status, Status::ReadyForAgent);
}

#[test]
fn a_failing_gate_writes_repairs_and_blocks_after_the_limit() {
    let world = World::new(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "guard"
kind = "gate"
command = "false"
cwd = "."
timeout_secs = 5
per_task = true
"#,
    );
    world.task(1, "Guard the rail", "None");
    let workflow = Workflow::read(layout::pinned_workflow(&world.issue)).expect("workflow parses");
    let mut config = RunnerConfig::new(&world.issue, workflow, FakeHarness::new());
    config.max_attempts = 2;
    config.workdir = world.root.clone();
    let log = MemoryLog::new();
    config.log = Box::new(log.clone());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);

    assert!(world.issue.join("repairs/01.md").is_file());
    assert!(world.issue.join("repairs/02.md").is_file());
    assert!(!world.issue.join("repairs/03.md").exists());

    let run = world.run_md();
    assert_eq!(run.front.get("status"), Some("blocked"));
    assert!(
        run.body.contains("| guard | 01 | 1 | failed |"),
        "{}",
        run.body
    );
    assert!(
        run.body.contains("| guard | 01 | 2 | failed |"),
        "{}",
        run.body
    );
    assert_eq!(
        run.body.matches("| guard | 01 |").count(),
        2,
        "{}",
        run.body
    );
    assert!(run.body.contains("Run stopped:"), "{}", run.body);
    assert!(
        log.lines()
            .iter()
            .any(|line| line.contains("attempt budget spent")),
        "{:?}",
        log.lines()
    );

    let repair = Document::read(world.issue.join("repairs/01.md")).expect("repair parses");
    assert_eq!(repair.front.get("step"), Some("guard"));
    assert_eq!(repair.front.get("task"), Some("01"));
    assert_eq!(repair.front.get("attempt"), Some("1"));
    assert_eq!(repair.front.get("of"), Some("2"));
    assert_eq!(repair.front.get("outcome"), Some("failed"));
    assert!(
        repair.body.contains("exited with code 1"),
        "{}",
        repair.body
    );

    let issue = Issue::open(&world.issue).expect("issue reopens");
    assert_eq!(issue.task(1).expect("task 1").status, Status::ReadyForAgent);
}

/// The workflow a waiting run leaves behind: one harness step, then a question.
const WAITING_WORKFLOW: &str = r#"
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
"#;

#[test]
fn a_resume_whose_control_already_says_abandon_runs_no_step() {
    let world = World::new(WAITING_WORKFLOW);
    let mut harness = FakeHarness::new();
    harness.script(
        "analyze",
        Scripted::Done {
            files: vec![(
                world.issue.join("spec.md"),
                "# Spec\n\nA distilled request.\n".to_owned(),
            )],
            text: "distilled".to_owned(),
        },
    );

    let mut runner = world.runner(harness);
    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    let rows_before = world.run_md().body.matches("| ").count();

    // the app's host starts a resume worker whose control value is already
    // Abandon: the engine's first step-boundary check must see it and record
    // the abandon before the next step runs (decision 17's seam)
    let mut config = {
        let workflow =
            Workflow::read(layout::pinned_workflow(&world.issue)).expect("workflow parses");
        let mut config = RunnerConfig::new(&world.issue, workflow, FakeHarness::new());
        config.workdir = world.root.clone();
        config
    };
    config.control = Box::new(AlreadyAbandoning);
    drop(runner);
    let mut resumed = Runner::resume(config).expect("resume");
    assert_eq!(resumed.run().expect("resume"), RunStatus::Abandoned);

    let document = world.run_md();
    assert_eq!(document.front.get("status"), Some("abandoned"));
    assert_eq!(
        document.body.matches("| ").count(),
        rows_before,
        "no step ran after the abandon: {}",
        document.body
    );
    assert!(
        !world.issue.join("questions/02.md").exists(),
        "the question the run would have asked was not asked"
    );
}

/// A control that has already been asked to abandon, the way the host hands one
/// to a resume worker.
struct AlreadyAbandoning;

impl Control for AlreadyAbandoning {
    fn check(&mut self) -> Signal {
        Signal::Abandon
    }
}

#[test]
fn a_question_pauses_the_run_and_writes_the_file() {
    let world = World::new(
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
"#,
    );
    let mut harness = FakeHarness::new();
    harness.script(
        "analyze",
        Scripted::Done {
            files: vec![(
                world.issue.join("spec.md"),
                "# Spec\n\nA distilled request.\n".to_owned(),
            )],
            text: "distilled".to_owned(),
        },
    );

    let mut runner = world.runner(harness);
    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    assert_eq!(runner.status(), RunStatus::Waiting);

    let question = Document::read(world.issue.join("questions/01.md")).expect("question parses");
    assert_eq!(question.front.get("kind"), Some("approve"));
    assert_eq!(question.front.get("asked_by"), Some("approve-plan"));
    assert_eq!(question.front.get("state"), Some("open"));
    assert!(
        question
            .front
            .get("options")
            .is_some_and(|options| !options.is_empty()),
        "options are recorded"
    );
    assert!(question.body.contains("approve-plan"), "{}", question.body);

    let run = world.run_md();
    assert_eq!(run.front.get("status"), Some("waiting"));
    assert!(
        run.body.contains("| analyze | - | 1 | done |"),
        "{}",
        run.body
    );
    assert!(
        run.body.contains("| approve-plan | - | 1 | waiting |"),
        "{}",
        run.body
    );
    assert!(run.body.contains("questions/01.md"), "{}", run.body);

    let issue = Issue::open(&world.issue).expect("issue reopens");
    assert!(
        issue.tasks().is_empty(),
        "the analyze step has not written tasks yet"
    );
}

/// A task lane that ends in a merge: the code step writes the branch, the merge
/// lands it. The repository is the temp root, made one by `World::git_repo`.
const MERGE_LANE: &str = r#"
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
"#;

/// A harness that acts like a coding session: it commits in the task's
/// worktree, so the branch has something for the merge to land.
#[derive(Clone, Default)]
struct CommittingHarness;

impl Harness for CommittingHarness {
    fn run(&mut self, request: &StepRequest) -> warp_flow_core::Result<StepOutcome> {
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
fn a_dirty_main_checkout_writes_a_repair_naming_the_dirty_path() {
    let world = World::new(MERGE_LANE);
    world.task(1, "Dirty main", "None");
    world.git_repo();
    fs::write(world.root.join("someone-elses.txt"), "unsaved\n").expect("dirty file");

    let root = world.root.clone();
    // The engine refuses this checkout at build time now; the probe reaches
    // the merge with it on purpose to prove the queue's own repair, so it
    // opts out of the early check.
    let (mut runner, _log) = world.repo_runner_dirty(&root, CommittingHarness);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);

    // Every other refusal leaves a person a repair; this one used to leave a
    // red run and nothing else.
    let repair = Document::read(world.issue.join("repairs/01.md")).expect("repair written");
    assert_eq!(repair.front.get("step"), Some("merge"));
    assert_eq!(repair.front.get("task"), Some("01"));
    assert_eq!(repair.front.get("attempt"), Some("1"));
    assert_eq!(repair.front.get("outcome"), Some("dirty"));
    assert!(
        repair.body.contains("someone-elses.txt"),
        "the repair names the dirty path:\n{}",
        repair.body
    );

    let run = world.run_md();
    assert!(
        run.body.contains("| merge | 01 | 1 | dirty |"),
        "{}",
        run.body
    );
    assert!(
        !world.issue.join("repairs/02.md").exists(),
        "a dirty checkout is refused once, not retried into the budget"
    );
}

#[test]
fn an_empty_task_branch_fails_the_attempt_once_and_keeps_the_budget() {
    let world = World::new(MERGE_LANE);
    world.task(1, "Empty branch", "None");
    world.git_repo();

    // The code step commits nothing, so the branch is still at `main`: a
    // retried merge has nothing new to land.
    let mut harness = FakeHarness::new();
    harness.script(
        "code",
        Scripted::Done {
            files: Vec::new(),
            text: "coded nothing".to_owned(),
        },
    );

    let root = world.root.clone();
    let (mut runner, _log) = world.repo_runner(&root, harness);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);

    let run = world.run_md();
    assert_eq!(
        run.body.matches("| merge | 01 |").count(),
        1,
        "an empty branch cannot merge on retry, so one attempt fails it:\n{}",
        run.body
    );
    assert!(
        run.body.contains("| merge | 01 | 1 | empty |"),
        "{}",
        run.body
    );

    let repair = Document::read(world.issue.join("repairs/01.md")).expect("repair written");
    assert_eq!(repair.front.get("outcome"), Some("empty"));
    assert_eq!(repair.front.get("attempt"), Some("1"));
    assert_eq!(
        repair.front.get("of"),
        Some("3"),
        "the merge's budget is intact, not spent on the identical retry"
    );
    assert!(
        repair.body.contains("has no commits to merge"),
        "the repair says the branch is empty:\n{}",
        repair.body
    );
    assert!(
        repair.body.contains(&root.display().to_string()),
        "the repair names the repository the queue measured:\n{}",
        repair.body
    );
    assert!(
        !world.issue.join("repairs/02.md").exists(),
        "one failed attempt, not a spent budget"
    );
}

#[test]
fn a_run_whose_issue_folder_is_outside_the_repository_says_so() {
    let world = World::new(MERGE_LANE);
    world.task(1, "Outside the checkout", "None");
    // The repository is a sibling of the issue folder, not its parent: git
    // cannot stage a path outside its own worktree, and the engine used to
    // report the commit it could not make as if it had made it.
    let repo_root = world.root.join("repo");
    init_repository(&repo_root);

    let (mut runner, log) = world.repo_runner(&repo_root, CommittingHarness);
    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    assert!(
        log.lines()
            .iter()
            .any(|line| line.contains("outside the repository")),
        "the engine log says the record was not committed: {:?}",
        log.lines()
    );
    let run = world.run_md();
    assert!(
        run.body.contains("**Record:**"),
        "the run record carries the fact:\n{}",
        run.body
    );
    assert!(run.body.contains("outside the repository"), "{}", run.body);
}

#[test]
fn a_resumed_record_keeps_the_note_that_its_folder_is_outside_the_repository() {
    let world = World::new(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"

[[step]]
id = "approve-plan"
kind = "question"
depends_on = ["analyze"]
"#,
    );
    let repo_root = world.root.join("repo");
    init_repository(&repo_root);

    let mut harness = FakeHarness::new();
    harness.script(
        "analyze",
        Scripted::Done {
            files: Vec::new(),
            text: "analyzed".to_owned(),
        },
    );
    let (mut runner, _log) = world.repo_runner(&repo_root, harness);
    assert_eq!(runner.run().expect("first run"), RunStatus::Waiting);
    let first = world.run_md();
    assert!(
        first.body.contains("**Record:**"),
        "the opening record says the issue folder cannot be committed:\n{}",
        first.body
    );
    assert!(
        first.body.contains("outside the repository"),
        "{}",
        first.body
    );
    drop(runner);

    let workflow = Workflow::read(layout::pinned_workflow(&world.issue)).expect("workflow parses");
    let mut config = RunnerConfig::new(&world.issue, workflow, FakeHarness::new());
    config.workdir = repo_root.clone();
    config.repo = Some(Repo::open(&repo_root).expect("repo opens"));
    let mut resumed = Runner::resume(config).expect("resume");
    assert_eq!(resumed.run().expect("resumed run"), RunStatus::Waiting);

    let second = world.run_md();
    assert!(
        second.body.contains("**Record:**"),
        "the note survives a resume that rewrites run.md:\n{}",
        second.body
    );
    assert!(
        second.body.contains("outside the repository"),
        "{}",
        second.body
    );
}

// ---------------------------------------------------------------------------
// K12: task `Files:` lists and file-overlap serialization in the scheduler.
// ---------------------------------------------------------------------------

const FILES_WORKFLOW: &str = r#"
schema = 3
name = "implement"
revision = 1
max_parallel = 2

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true
"#;

/// A harness that holds each session until `expected` sessions are inside it
/// at once, and gives up waiting after a few seconds so a serial schedule
/// fails an assertion instead of hanging the test.
#[derive(Clone)]
struct FilesOverlapHarness {
    live: std::sync::Arc<std::sync::Mutex<usize>>,
    peak: std::sync::Arc<std::sync::Mutex<usize>>,
    release: std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    expected: usize,
}

impl FilesOverlapHarness {
    fn new(expected: usize) -> Self {
        Self {
            live: Default::default(),
            peak: Default::default(),
            release: std::sync::Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new())),
            expected,
        }
    }
}

impl Harness for FilesOverlapHarness {
    fn run(&mut self, _request: &StepRequest) -> warp_flow_core::Result<StepOutcome> {
        {
            let mut live = self.live.lock().expect("live lock");
            *live += 1;
            let mut peak = self.peak.lock().expect("peak lock");
            *peak = (*peak).max(*live);
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let (lock, ready) = &*self.release;
        let mut released = lock.lock().expect("release lock");
        while !*released {
            if *self.live.lock().expect("live lock") >= self.expected {
                *released = true;
                ready.notify_all();
                break;
            }
            if std::time::Instant::now() >= deadline {
                break;
            }
            released = ready
                .wait_timeout(released, std::time::Duration::from_millis(50))
                .expect("release wait")
                .0;
        }
        drop(released);
        *self.live.lock().expect("live lock") -= 1;
        Ok(StepOutcome::Done {
            wrote: Vec::new(),
            text: "done".to_owned(),
        })
    }
}

/// Two ready tasks with no blocker between them, each carrying `files`.
fn files_world(first: &str, second: &str) -> World {
    let world = World::new(FILES_WORKFLOW);
    world.git_repo();
    for (number, files) in [(1u32, first), (2u32, second)] {
        let mut text = task_text(number, &format!("Task {number:02}"), "None");
        if !files.is_empty() {
            text.push_str(files);
        }
        fs::write(
            world
                .issue
                .join("issues")
                .join(format!("{number:02}-task.md")),
            text,
        )
        .expect("task file");
    }
    run_git(&world.root, &["add", "-A"]);
    run_git(&world.root, &["commit", "--quiet", "-m", "tasks"]);
    world
}

fn files_peak(world: &World, expected: usize) -> usize {
    let harness = FilesOverlapHarness::new(expected);
    let peak = std::sync::Arc::clone(&harness.peak);
    let (mut runner, _log) = world.repo_runner(&world.root, harness);
    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    let peak = *peak.lock().expect("peak lock");
    peak
}

#[test]
fn tasks_with_overlapping_files_do_not_run_in_parallel() {
    let world = files_world(
        "\n**Files:**\n- `./src/shared.rs`\n- src/a.rs\n",
        "\n**Files:** src/b.rs, src/shared.rs\n",
    );
    assert_eq!(
        files_peak(&world, 1),
        1,
        "two tasks that both name src/shared.rs must not be in flight together"
    );
    let run = world.run_md();
    for row in ["| code | 01 | 1 | done |", "| code | 02 | 1 | done |"] {
        assert!(run.body.contains(row), "{row} missing:\n{}", run.body);
    }
}

#[test]
fn tasks_with_disjoint_files_run_in_parallel() {
    let world = files_world("\n**Files:**\n- src/a.rs\n", "\n## Files\n\n- `src/b.rs`\n");
    assert_eq!(
        files_peak(&world, 2),
        2,
        "tasks with disjoint Files lists run together when max_parallel is 2"
    );
}

#[test]
fn tasks_without_a_files_field_still_run_in_parallel() {
    let world = files_world("", "");
    assert_eq!(
        files_peak(&world, 2),
        2,
        "task files without Files keep the old parallel behaviour"
    );
}

#[test]
fn a_feature_branch_checkout_is_refused_before_any_session() {
    // EN-03: the preflight refuses a checkout that is not on `main` clearly,
    // naming the branch and how to fix it, and no session is started.
    let world = World::new(MERGE_LANE);
    world.task(1, "Off main", "None");
    world.git_repo();
    run_git(&world.root, &["checkout", "--quiet", "-b", "feature"]);
    let workflow = Workflow::read(layout::pinned_workflow(&world.issue)).expect("workflow");
    let harness = FakeHarness::new();
    let probe = harness.clone();
    let mut config = RunnerConfig::new(&world.issue, workflow, harness);
    config.workdir = world.root.clone();
    config.repo = Some(Repo::open(&world.root).expect("repo opens"));
    let error = match Runner::new(config) {
        Err(error) => error.to_string(),
        Ok(_) => panic!("a feature-branch checkout must be refused"),
    };
    assert!(error.contains("main"), "the refusal names main: {error}");
    assert!(
        error.contains("feature"),
        "the refusal names the branch: {error}"
    );
    assert!(
        error.contains("check out `main`"),
        "the refusal says how to fix it: {error}"
    );
    assert!(
        probe.calls().is_empty(),
        "no session was started on the refused checkout"
    );
}

#[test]
fn a_detached_head_is_refused_before_any_session() {
    let world = World::new(MERGE_LANE);
    world.task(1, "Detached", "None");
    world.git_repo();
    run_git(&world.root, &["checkout", "--quiet", "--detach", "HEAD"]);
    let workflow = Workflow::read(layout::pinned_workflow(&world.issue)).expect("workflow");
    let harness = FakeHarness::new();
    let probe = harness.clone();
    let mut config = RunnerConfig::new(&world.issue, workflow, harness);
    config.workdir = world.root.clone();
    config.repo = Some(Repo::open(&world.root).expect("repo opens"));
    let error = match Runner::new(config) {
        Err(error) => error.to_string(),
        Ok(_) => panic!("a detached HEAD must be refused"),
    };
    assert!(
        error.contains("detached HEAD"),
        "the refusal names the detached HEAD: {error}"
    );
    assert!(error.contains("main"), "the refusal names main: {error}");
    assert!(
        probe.calls().is_empty(),
        "no session was started on the detached checkout"
    );
}
