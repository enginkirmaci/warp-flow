//! Probe: the engine's Request changes review action over real scratch issue
//! folders and repositories, with fake harnesses and real gates.
//!
//! The proof is what survives on disk: the durable finding, the `sent-back`
//! row that consumes one round of the review step's `verdict_changes` edge, the
//! review artifact the action never rewrites, and the next code attempt's
//! prompt naming the finding after the runner is rebuilt from `run.md`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use warp_flow_core::artifact::{Document, Issue, Status};
use warp_flow_core::diff::task_diff;
use warp_flow_core::graph::Workflow;
use warp_flow_core::harness::{FakeHarness, Scripted, StepRequest};
use warp_flow_core::layout;
use warp_flow_core::review::{
    ApproveHeldResultApplied, ApproveHeldResultEligibility, ApproveHeldResultOutcome,
    RequestChangesEligibility, RequestChangesOutcome, RestartFromCodeEligibility,
    RestartFromCodeOutcome, RestoreLastGoodApplied, RestoreLastGoodEligibility,
    RestoreLastGoodOutcome, approve_held_result, eligibility, held_result_eligibility,
    request_changes, restart_from_code, restore_last_good,
};
use warp_flow_core::run::{MemoryLog, RunStatus, Runner, RunnerConfig, is_closed_status};
use warp_flow_core::worktree::{Repo, TaskWorktree};

/// A temp directory that removes itself.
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
            "warp-flow-review-probe-{}-{nanos}-{}",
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

/// A scratch issue folder (no repository) holding one pinned workflow.
struct World {
    _dir: ScratchDir,
    root: PathBuf,
    issue: PathBuf,
}

impl World {
    fn new(workflow: &str) -> Self {
        let dir = ScratchDir::new();
        let root = dir.path().to_path_buf();
        let issue = root.join(".scratch/review-probe");
        fs::create_dir_all(issue.join("issues")).expect("issue folder");
        fs::write(issue.join("spec.md"), "# Spec\n\nThe plan stays.\n").expect("spec");
        fs::write(layout::pinned_workflow(&issue), workflow).expect("workflow");
        Self {
            _dir: dir,
            root,
            issue,
        }
    }

    fn task(&self, number: u32, title: &str) -> PathBuf {
        let path = self
            .issue
            .join("issues")
            .join(format!("{number:02}-task.md"));
        fs::write(&path, task_text(number, title)).expect("task file");
        path
    }

    fn task_with_branch(&self, number: u32, title: &str, branch: &str) -> PathBuf {
        let path = self
            .issue
            .join("issues")
            .join(format!("{number:02}-task.md"));
        fs::write(&path, task_text_with_branch(number, title, branch)).expect("task file");
        path
    }

    fn runner(&self, harness: FakeHarness, max_attempts: u32) -> Runner<FakeHarness> {
        let workflow =
            Workflow::read(layout::pinned_workflow(&self.issue)).expect("workflow parses");
        let mut config = RunnerConfig::new(&self.issue, workflow, harness);
        config.workdir = self.root.clone();
        config.max_attempts = max_attempts;
        config.log = Box::new(MemoryLog::new());
        Runner::new(config).expect("runner")
    }

    fn resumed_runner(&self, harness: FakeHarness, max_attempts: u32) -> Runner<FakeHarness> {
        let workflow =
            Workflow::read(layout::pinned_workflow(&self.issue)).expect("workflow parses");
        let mut config = RunnerConfig::new(&self.issue, workflow, harness);
        config.workdir = self.root.clone();
        config.max_attempts = max_attempts;
        config.log = Box::new(MemoryLog::new());
        Runner::resume(config).expect("resume")
    }

    fn run_md(&self) -> Document {
        Document::read(self.issue.join("run.md")).expect("run.md parses")
    }

    /// Write a minimal open run record with `rows` as its log table.
    fn write_run(&self, status: &str, rows: &str) {
        let workflow =
            Workflow::read(layout::pinned_workflow(&self.issue)).expect("workflow parses");
        let text = format!(
            "---\nissue: review-probe\nworkflow: {}\nrevision: {}\nstatus: {status}\n\
             started: 2026-01-01T00:00:00Z\nupdated: 2026-01-05T00:00:00Z\n---\n\n\
             # Run: {}\n\n## Log\n\n\
             | Step | Task | Attempt | Outcome | At |\n\
             | --- | --- | --- | --- | --- |\n{rows}\n",
            workflow.name, workflow.revision, workflow.name
        );
        fs::write(self.issue.join("run.md"), text).expect("run.md written");
    }

    /// Run the shared `code -> test -> review` lane and assert the stopping
    /// status the workflow is built for.
    fn run_reviewed(&self, task_count: u32, expected: RunStatus) -> FakeHarness {
        let harness = script_reviewed_harness(&self.issue, task_count);
        let observer = harness.clone();
        let mut runner = self.runner(harness, 1);
        assert_eq!(runner.run().expect("initial review run"), expected);
        observer
    }

    /// Like [`World::run_reviewed`], but task 01's first code attempt fails so
    /// its recorded code attempt reaches 2 before the review finishes.
    fn run_reviewed_after_a_code_failure(&self, task_count: u32) -> FakeHarness {
        let mut harness = FakeHarness::new();
        harness.script(
            "code",
            Scripted::Blocked {
                reason: "first code attempt failed".to_owned(),
            },
        );
        for _ in 1..=task_count {
            harness.script(
                "code",
                Scripted::Done {
                    files: Vec::new(),
                    text: "coded".to_owned(),
                },
            );
        }
        for number in 1..=task_count {
            harness.script(
                "review",
                Scripted::Done {
                    files: vec![(
                        self.issue.join(format!("review-{number:02}.md")),
                        review_document("ready"),
                    )],
                    text: "reviewed".to_owned(),
                },
            );
        }
        let observer = harness.clone();
        let mut runner = self.runner(harness, 2);
        assert_eq!(
            runner.run().expect("initial review run"),
            RunStatus::Blocked
        );
        observer
    }
}

/// A scratch git repository with an issue folder; the merge tests need a real
/// `main` and real task branches.
struct RepoWorld {
    _scratch: ScratchDir,
    root: PathBuf,
    issue: PathBuf,
    empty_config: PathBuf,
}

impl RepoWorld {
    fn new(workflow: &str) -> Self {
        let scratch = ScratchDir::new();
        let empty_config = scratch.path().join("gitconfig-empty");
        fs::write(&empty_config, "").expect("empty git config");
        let root = scratch.path().join("repo");
        fs::create_dir(&root).expect("repository directory");
        let issue = root.join(".scratch/review-probe");
        fs::create_dir_all(issue.join("issues")).expect("issue folder");
        fs::write(issue.join("spec.md"), "# Spec\n\nThe plan stays.\n").expect("spec");
        fs::write(layout::pinned_workflow(&issue), workflow).expect("workflow");
        let world = Self {
            _scratch: scratch,
            root,
            issue,
            empty_config,
        };
        world.git(&world.root, &["init", "--initial-branch=main", "--quiet"]);
        world.git(&world.root, &["config", "user.email", "review@example.com"]);
        world.git(&world.root, &["config", "user.name", "Review Probe"]);
        world.git(&world.root, &["config", "commit.gpgsign", "false"]);
        fs::write(world.root.join("readme.md"), "probe\n").expect("readme");
        world.git(&world.root, &["add", "readme.md"]);
        world.git(&world.root, &["commit", "--quiet", "-m", "first"]);
        world
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", &self.empty_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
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

    fn task(&self, number: u32, title: &str) -> PathBuf {
        let path = self
            .issue
            .join("issues")
            .join(format!("{number:02}-task.md"));
        fs::write(&path, task_text(number, title)).expect("task file");
        path
    }

    fn task_with_branch(&self, number: u32, title: &str, branch: &str) -> PathBuf {
        let path = self
            .issue
            .join("issues")
            .join(format!("{number:02}-task.md"));
        fs::write(&path, task_text_with_branch(number, title, branch)).expect("task file");
        path
    }

    fn commit_fixture(&self) {
        self.git(&self.root, &["add", "-A"]);
        self.git(&self.root, &["commit", "--quiet", "-m", "fixture"]);
    }

    fn repo(&self) -> Repo {
        Repo::open(&self.root).expect("the fixture is a git repository")
    }

    /// Give task 01 a recorded branch with one commit, so its merge lands.
    /// Task 02 is left to create an empty branch: its merge fails after 01
    /// has already landed.
    fn branch_task_one(&self) {
        let mut issue = Issue::open(&self.issue).expect("issue opens");
        let repo = self.repo();
        let worktree =
            TaskWorktree::create(&repo, issue.task(1).expect("task 01")).expect("task 01 worktree");
        issue
            .set_branch(1, &worktree.branch)
            .expect("task 01 branch recorded");
        fs::write(worktree.path.join("feature.txt"), "from task 01\n").expect("feature file");
        self.git(&worktree.path, &["add", "feature.txt"]);
        self.git(
            &worktree.path,
            &["commit", "--quiet", "-m", "task one work"],
        );
    }

    /// Seed task `task` as genuinely landed on `main` (ADR-0031): a task
    /// worktree with one commit, a squash commit carrying the engine's
    /// `Flow-Branch`/`Flow-Tip` trailers, the task file resolved with its
    /// `**Merged:**` commit, and a `run.md` whose log records the `merged` row.
    ///
    /// A bare `resolved` line no longer settles a task, so probes that need a
    /// finished task lane must seed this state and resume the runner.
    fn seed_verified_merge(&self, task: u32, run_status: &str) -> (String, TaskWorktree) {
        let repo = self.repo();
        let mut issue = Issue::open(&self.issue).expect("issue opens");
        let named = issue.task(task).expect("the task exists").clone();
        let worktree = TaskWorktree::create(&repo, &named).expect("task worktree");
        let branch = worktree.branch.clone();
        issue.set_branch(task, &branch).expect("branch recorded");
        fs::write(
            worktree.path.join(format!("feature-{task:02}.txt")),
            "merged work\n",
        )
        .expect("feature file");
        self.git(&worktree.path, &["add", "."]);
        self.git(&worktree.path, &["commit", "--quiet", "-m", "task work"]);
        let tip = self
            .git(&worktree.path, &["rev-parse", "HEAD"])
            .trim()
            .to_owned();
        self.git(&self.root, &["merge", "--squash", "--quiet", &branch]);
        let message = format!(
            "flow: merge task {task:02} ({branch})\n\nSquashed task branch `{branch}` at \
             {tip}.\n\nFlow-Branch: {branch}\nFlow-Tip: {tip}\n"
        );
        self.git(&self.root, &["commit", "--quiet", "-m", &message]);
        let commit = self
            .git(&self.root, &["rev-parse", "HEAD"])
            .trim()
            .to_owned();
        issue.set_merged(task, &commit).expect("merged recorded");
        issue
            .set_status(task, Status::Resolved)
            .expect("task resolved");
        self.write_run(
            run_status,
            &format!("| merge | {task:02} | 1 | merged | 2026-01-01T00:01:00Z |\n"),
        );
        self.commit_fixture();
        (branch, worktree)
    }

    fn runner(&self, harness: FakeHarness, max_attempts: u32) -> Runner<FakeHarness> {
        let workflow =
            Workflow::read(layout::pinned_workflow(&self.issue)).expect("workflow parses");
        let mut config = RunnerConfig::new(&self.issue, workflow, harness);
        config.workdir = self.root.clone();
        config.repo = Some(self.repo());
        config.max_attempts = max_attempts;
        config.log = Box::new(MemoryLog::new());
        Runner::new(config).expect("runner")
    }

    fn resumed_runner(&self, harness: FakeHarness, max_attempts: u32) -> Runner<FakeHarness> {
        let workflow =
            Workflow::read(layout::pinned_workflow(&self.issue)).expect("workflow parses");
        let mut config = RunnerConfig::new(&self.issue, workflow, harness);
        config.workdir = self.root.clone();
        config.repo = Some(self.repo());
        config.max_attempts = max_attempts;
        config.log = Box::new(MemoryLog::new());
        Runner::resume(config).expect("resume")
    }

    fn run_md(&self) -> Document {
        Document::read(self.issue.join("run.md")).expect("run.md parses")
    }

    /// The commit `dir`'s `HEAD` points at.
    fn head(&self, dir: &Path) -> String {
        self.git(dir, &["rev-parse", "HEAD"]).trim().to_owned()
    }

    /// The commit a branch points at.
    fn branch_head(&self, branch: &str) -> String {
        self.git(&self.root, &["rev-parse", branch])
            .trim()
            .to_owned()
    }

    /// Every ref and worktree registration: a refusal must leave git untouched.
    fn git_state(&self) -> String {
        let refs = self.git(
            &self.root,
            &["for-each-ref", "--format=%(refname) %(objectname)"],
        );
        let worktrees = self.git(&self.root, &["worktree", "list", "--porcelain"]);
        format!("{refs}\n{worktrees}")
    }

    /// The worktree registered for `task`'s recorded branch.
    fn worktree_for(&self, task: u32) -> TaskWorktree {
        let issue = Issue::open(&self.issue).expect("issue opens");
        let record = issue.task(task).expect("the task exists");
        TaskWorktree::find(&self.repo(), record)
            .expect("worktree lookup")
            .expect("the task has a worktree")
    }

    /// Write a minimal open run record with `rows` as its log table.
    fn write_run(&self, status: &str, rows: &str) {
        let workflow =
            Workflow::read(layout::pinned_workflow(&self.issue)).expect("workflow parses");
        let text = format!(
            "---\nissue: review-probe\nworkflow: {}\nrevision: {}\nstatus: {status}\n\
             started: 2026-01-01T00:00:00Z\nupdated: 2026-01-05T00:00:00Z\n---\n\n\
             # Run: {}\n\n## Log\n\n\
             | Step | Task | Attempt | Outcome | At |\n\
             | --- | --- | --- | --- | --- |\n{rows}\n",
            workflow.name, workflow.revision, workflow.name
        );
        fs::write(self.issue.join("run.md"), text).expect("run.md written");
    }
}

fn task_text(number: u32, title: &str) -> String {
    format!(
        "# {number:02}: {title}\n\n\
         **What to build:** a change that survives review.\n\
         **Blocked by:** None\n\
         **Status:** ready-for-agent\n\
         **Category:** feature\n\n\
         - [ ] Acceptance criterion 1\n"
    )
}

fn task_text_with_branch(number: u32, title: &str, branch: &str) -> String {
    format!(
        "# {number:02}: {title}\n\n\
         **What to build:** a change that survives review.\n\
         **Blocked by:** None\n\
         **Status:** ready-for-agent\n\
         **Category:** feature\n\
         **Branch:** {branch}\n\n\
         - [ ] Acceptance criterion 1\n"
    )
}

fn review_document(verdict: &str) -> String {
    format!("---\nverdict: {verdict}\n---\n\n# Review\n\nOne finding.\n")
}

/// The shared review lane; `tail` adds whatever should stop or land the run.
fn workflow(edge: Option<u32>, tail: &str) -> String {
    let edge = edge
        .map(|max| {
            format!("\n[[step.edges]]\nto = \"code\"\nwhen = \"verdict_changes\"\nmax = {max}\n")
        })
        .unwrap_or_default();
    format!(
        r#"
schema = 3
name = "review"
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
timeout_secs = 5
per_task = true
depends_on = ["code"]

[[step]]
id = "review"
kind = "harness"
skill = "review"
per_task = true
produces = "review.md"
depends_on = ["test"]
{edge}
{tail}
"#
    )
}

const STOP_TAIL: &str = r#"
[[step]]
id = "stop"
kind = "gate"
command = "false"
cwd = "."
timeout_secs = 5
depends_on = ["review"]
"#;

const QUESTION_TAIL: &str = r#"
[[step]]
id = "approve-result"
kind = "question"
depends_on = ["review"]
"#;

const HELD_TAIL: &str = r#"
[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
depends_on = ["review"]

[[step]]
id = "summary"
kind = "harness"
skill = "summary"
produces = "summary.md"
depends_on = ["review"]

[[step]]
id = "approve-result"
kind = "question"
depends_on = ["summary"]

[[step]]
id = "cleanup"
kind = "cleanup"
depends_on = ["approve-result"]
"#;

/// A result gate whose id is not the canonical role, preceded by an unrelated
/// question and followed by a cleanup that inherits its dependencies from the
/// file order.
const RESULT_GATE_TAIL: &str = r#"
[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
depends_on = ["review"]

[[step]]
id = "plan-gate"
kind = "question"
depends_on = ["review"]

[[step]]
id = "summary"
kind = "harness"
skill = "summary"
produces = "summary.md"
depends_on = ["plan-gate"]

[[step]]
id = "ship-it"
kind = "question"
depends_on = ["summary"]

[[step]]
id = "cleanup"
kind = "cleanup"
"#;

const NO_CODE_WORKFLOW: &str = r#"
schema = 3
name = "review"
revision = 1
max_parallel = 1

[[step]]
id = "test"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 5
per_task = true

[[step]]
id = "review"
kind = "harness"
skill = "review"
per_task = true
produces = "review.md"
depends_on = ["test"]
"#;

const MERGE_TAIL: &str = r#"
[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
depends_on = ["review"]
"#;

const MERGE_AFTER_STOP_TAIL: &str = r#"
[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
depends_on = ["stop"]
"#;

/// The scripted harness every reviewed run shares: `code` once per task, then
/// `review` writing each task's own `review-NN.md` with `verdict: ready`.
fn script_reviewed_harness(issue: &Path, task_count: u32) -> FakeHarness {
    let mut harness = FakeHarness::new();
    for _ in 0..task_count {
        harness.script(
            "code",
            Scripted::Done {
                files: Vec::new(),
                text: "coded".to_owned(),
            },
        );
    }
    for number in 1..=task_count {
        harness.script(
            "review",
            Scripted::Done {
                files: vec![(
                    issue.join(format!("review-{number:02}.md")),
                    review_document("ready"),
                )],
                text: "reviewed".to_owned(),
            },
        );
    }
    harness
}

/// Rebuild the runner from `run.md` after a request changes, drive the one
/// task's code/review round and assert the next code prompt names `finding`.
fn drive_review_round(world: &World, task: u32, finding: &str) -> Vec<StepRequest> {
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
            files: vec![(
                world.issue.join(format!("review-{task:02}.md")),
                review_document("ready"),
            )],
            text: "reviewed again".to_owned(),
        },
    );
    let observer = harness.clone();
    let mut runner = world.resumed_runner(harness, 1);
    assert_eq!(runner.run().expect("resumed run"), RunStatus::Blocked);
    let calls = observer.calls();
    let code_calls: Vec<&StepRequest> =
        calls.iter().filter(|call| call.step.id == "code").collect();
    assert_eq!(
        code_calls.len(),
        1,
        "only the selected task's code lane reran: {calls:?}"
    );
    assert_eq!(code_calls[0].task, Some(task));
    assert!(
        code_calls[0].prompt.contains(finding),
        "the next code attempt names `{finding}`: {}",
        code_calls[0].prompt
    );
    calls
}

fn applied(outcome: RequestChangesOutcome) -> warp_flow_core::review::RequestChangesApplied {
    match outcome {
        RequestChangesOutcome::Applied(applied) => applied,
        other => panic!("expected the action to be applied, got {other:?}"),
    }
}

fn restart_applied(
    outcome: RestartFromCodeOutcome,
) -> warp_flow_core::review::RestartFromCodeApplied {
    match outcome {
        RestartFromCodeOutcome::Applied(applied) => applied,
        other => panic!("expected the restart to apply, got {other:?}"),
    }
}

fn restore_applied(outcome: RestoreLastGoodOutcome) -> RestoreLastGoodApplied {
    match outcome {
        RestoreLastGoodOutcome::Applied(applied) => applied,
        other => panic!("expected the restore to apply, got {other:?}"),
    }
}

fn held_applied(outcome: ApproveHeldResultOutcome) -> ApproveHeldResultApplied {
    match outcome {
        ApproveHeldResultOutcome::Applied(applied) => applied,
        other => panic!("expected the held result to be approved, got {other:?}"),
    }
}

/// Put the durable `held_result` marker into a `run.md` fixture.
fn set_run_held(issue: &Path, held: bool) {
    let path = issue.join("run.md");
    let mut document = Document::read(&path).expect("run.md parses");
    document
        .front
        .set("held_result", if held { "true" } else { "false" });
    document.write_atomic(&path).expect("run.md written");
}

/// Assert both the run-scoped and task-scoped queries and the action refuse an
/// approve-held-result with `needles` in their sentence, and leave every file
/// and every branch/worktree untouched.
fn assert_held_refused_in_repo(world: &RepoWorld, needles: &[&str]) -> String {
    let before = snapshot(&world.issue);
    let before_git = world.git_state();
    let query = held_result_eligibility(&world.issue).expect("held-result eligibility");
    let ApproveHeldResultEligibility::Refused { reason } = &query else {
        panic!("expected a held-result refusal, got {query:?}");
    };
    for needle in needles {
        assert!(
            reason.contains(needle),
            "eligibility reason `{reason}` is missing `{needle}`"
        );
    }
    assert_eq!(
        eligibility(&world.issue, 1)
            .expect("task-scoped eligibility")
            .approve_held_result,
        query,
        "the task-scoped query carries the same run-scoped held verdict"
    );
    let outcome = approve_held_result(&world.issue).expect("approve held result");
    let ApproveHeldResultOutcome::Refused {
        reason: action_reason,
    } = outcome
    else {
        panic!("expected a refusal, got {outcome:?}");
    };
    assert_eq!(
        action_reason, *reason,
        "the query and the action give the same refusal sentence"
    );
    for needle in needles {
        assert!(
            action_reason.contains(needle),
            "action reason `{action_reason}` is missing `{needle}`"
        );
    }
    assert_eq!(
        snapshot(&world.issue),
        before,
        "a refused held approval mutated the issue folder"
    );
    assert_eq!(
        world.git_state(),
        before_git,
        "a refused held approval mutated branches or worktrees"
    );
    action_reason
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

/// Assert both the read-only query and the action refuse with `needles` in
/// their sentence and leave every file under `issue` byte-for-byte unchanged.
fn assert_refused_without_mutation(
    issue: &Path,
    task: u32,
    note: &str,
    needles: &[&str],
) -> String {
    let before = snapshot(issue);
    let query = eligibility(issue, task).expect("eligibility query");
    let RequestChangesEligibility::Refused { reason } = &query.request_changes else {
        panic!("expected a refusal, got {:?}", query.request_changes);
    };
    for needle in needles {
        assert!(
            reason.contains(needle),
            "eligibility reason `{reason}` is missing `{needle}`"
        );
    }
    let outcome = request_changes(issue, task, note).expect("request changes");
    let RequestChangesOutcome::Refused {
        reason: action_reason,
    } = outcome
    else {
        panic!("expected a refusal, got {outcome:?}");
    };
    for needle in needles {
        assert!(
            action_reason.contains(needle),
            "action reason `{action_reason}` is missing `{needle}`"
        );
    }
    assert_eq!(
        snapshot(issue),
        before,
        "a refusal mutated the issue folder"
    );
    action_reason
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

/// Assert both the read-only query and the action refuse Restart from code with
/// `needles` in their sentence and leave every file under `issue` untouched.
fn assert_restart_refused_without_mutation(issue: &Path, task: u32, needles: &[&str]) -> String {
    let before = snapshot(issue);
    let query = eligibility(issue, task).expect("eligibility query");
    let RestartFromCodeEligibility::Refused { reason } = &query.restart_from_code else {
        panic!(
            "expected a restart refusal, got {:?}",
            query.restart_from_code
        );
    };
    for needle in needles {
        assert!(
            reason.contains(needle),
            "eligibility reason `{reason}` is missing `{needle}`"
        );
    }
    let outcome = restart_from_code(issue, task).expect("restart from code");
    let RestartFromCodeOutcome::Refused {
        reason: action_reason,
    } = outcome
    else {
        panic!("expected a refusal, got {outcome:?}");
    };
    for needle in needles {
        assert!(
            action_reason.contains(needle),
            "action reason `{action_reason}` is missing `{needle}`"
        );
    }
    assert_eq!(
        snapshot(issue),
        before,
        "a refusal mutated the issue folder"
    );
    action_reason
}

/// Assert both the read-only query and the action refuse Restore last good with
/// `needles` in their sentence and leave every file under `issue` untouched.
fn assert_restore_refused_without_mutation(issue: &Path, task: u32, needles: &[&str]) -> String {
    let before = snapshot(issue);
    let query = eligibility(issue, task).expect("eligibility query");
    let RestoreLastGoodEligibility::Refused { reason } = &query.restore_last_good else {
        panic!(
            "expected a restore refusal, got {:?}",
            query.restore_last_good
        );
    };
    for needle in needles {
        assert!(
            reason.contains(needle),
            "eligibility reason `{reason}` is missing `{needle}`"
        );
    }
    let outcome = restore_last_good(issue, task).expect("restore last good");
    let RestoreLastGoodOutcome::Refused {
        reason: action_reason,
    } = outcome
    else {
        panic!("expected a refusal, got {outcome:?}");
    };
    for needle in needles {
        assert!(
            action_reason.contains(needle),
            "action reason `{action_reason}` is missing `{needle}`"
        );
    }
    assert_eq!(
        action_reason, *reason,
        "the query and the action give the same refusal sentence"
    );
    assert_eq!(
        snapshot(issue),
        before,
        "a refusal mutated the issue folder"
    );
    action_reason
}

/// [`assert_restore_refused_without_mutation`] for a repository fixture: the
/// refs and worktree registrations must be untouched too.
fn assert_restore_refused_in_repo(world: &RepoWorld, task: u32, needles: &[&str]) -> String {
    let before = world.git_state();
    let reason = assert_restore_refused_without_mutation(&world.issue, task, needles);
    assert_eq!(
        world.git_state(),
        before,
        "a refused restore mutated branches or worktrees"
    );
    reason
}

/// A reviewed two-task repository with a recorded branch and worktree for each
/// task, ready for a Restore last good.
fn restore_ready_world() -> RepoWorld {
    let world = RepoWorld::new(&workflow(Some(2), STOP_TAIL));
    world.task(1, "First task");
    world.task(2, "Second task");
    world.commit_fixture();
    let harness = script_reviewed_harness(&world.issue, 2);
    let mut runner = world.runner(harness, 1);
    assert_eq!(runner.run().expect("initial run"), RunStatus::Blocked);
    world
}

/// The state a restore test needs before the action runs.
struct RestoreSetup {
    branch_one: String,
    branch_two: String,
    worktree_one: TaskWorktree,
    worktree_two: TaskWorktree,
    base: String,
    main_head: String,
    task_two_head: String,
    rows_before: usize,
    before_run: Document,
    issue_before: BTreeMap<PathBuf, Vec<u8>>,
}

/// Give task 01 a committed and an uncommitted change, task 02 its own
/// committed and uncommitted work, advance `main` past both branch points, and
/// add a review finding and a repair the restore must preserve.
fn prepare_restore(world: &RepoWorld) -> RestoreSetup {
    let issue = Issue::open(&world.issue).expect("issue opens");
    let branch_one = issue
        .task(1)
        .expect("task 01")
        .branch
        .clone()
        .expect("task 01 recorded a branch");
    let branch_two = issue
        .task(2)
        .expect("task 02")
        .branch
        .clone()
        .expect("task 02 recorded a branch");
    let worktree_one = world.worktree_for(1);
    let worktree_two = world.worktree_for(2);
    assert_eq!(worktree_one.branch, branch_one);
    assert_eq!(worktree_two.branch, branch_two);

    fs::write(
        worktree_one.path.join("committed.txt"),
        "task one committed\n",
    )
    .expect("task one committed file");
    world.git(&worktree_one.path, &["add", "committed.txt"]);
    world.git(
        &worktree_one.path,
        &["commit", "--quiet", "-m", "task one work"],
    );
    fs::write(
        worktree_one.path.join("dirty.txt"),
        "task one uncommitted\n",
    )
    .expect("task one uncommitted file");

    fs::write(worktree_two.path.join("task-two.txt"), "task two work\n")
        .expect("task two committed file");
    world.git(&worktree_two.path, &["add", "task-two.txt"]);
    world.git(
        &worktree_two.path,
        &["commit", "--quiet", "-m", "task two work"],
    );
    fs::write(
        worktree_two.path.join("task-two-dirty.txt"),
        "task two uncommitted\n",
    )
    .expect("task two uncommitted file");

    // `main` advances after both branches forked: the restore resets the task
    // branch to its fork point and never moves or rewrites `main`.
    fs::write(world.root.join("main-only.txt"), "only on main\n").expect("main-only file");
    world.git(&world.root, &["add", "main-only.txt"]);
    world.git(&world.root, &["commit", "--quiet", "-m", "main advances"]);
    let main_head = world.head(&world.root);
    let base = world
        .git(&world.root, &["merge-base", "main", &branch_one])
        .trim()
        .to_owned();
    let task_two_head = world.branch_head(&branch_two);

    applied(request_changes(&world.issue, 1, "Keep the finding.").expect("request changes"));
    assert!(world.issue.join("findings/01.md").is_file());
    assert!(
        world.issue.join("repairs").is_dir(),
        "the failed stop gate left a repair"
    );
    let before_run = world.run_md();
    let rows_before = log_rows(&before_run).len();
    let issue_before = snapshot(&world.issue);
    RestoreSetup {
        branch_one,
        branch_two,
        worktree_one,
        worktree_two,
        base,
        main_head,
        task_two_head,
        rows_before,
        before_run,
        issue_before,
    }
}

/// The files under `dir` that differ between two snapshots.
fn changed_paths(
    before: &BTreeMap<PathBuf, Vec<u8>>,
    after: &BTreeMap<PathBuf, Vec<u8>>,
) -> Vec<PathBuf> {
    let mut changed: Vec<PathBuf> = Vec::new();
    for (path, bytes) in before {
        if after.get(path) != Some(bytes) {
            changed.push(path.clone());
        }
    }
    for path in after.keys() {
        if !before.contains_key(path) {
            changed.push(path.clone());
        }
    }
    changed.sort();
    changed.dedup();
    changed
}

#[test]
fn restart_from_code_reopens_only_the_selected_task_lane_and_starts_a_fresh_window() {
    let world = World::new(&workflow(Some(2), STOP_TAIL));
    world.task(1, "First task");
    world.task(2, "Second task");
    world.run_reviewed_after_a_code_failure(2);

    let before_run = world.run_md();
    let before_rows_task_two = rows_for_task(&before_run, 2);
    let before_spec = fs::read(world.issue.join("spec.md")).expect("spec");
    let before_workflow = fs::read(layout::pinned_workflow(&world.issue)).expect("workflow");
    let before_review_one = fs::read(world.issue.join("review-01.md")).expect("review 01");
    let before_review_two = fs::read(world.issue.join("review-02.md")).expect("review 02");
    let rows_before = log_rows(&before_run);
    assert!(
        before_run.body.contains("| code | 01 | 1 | blocked |"),
        "task 01's first code attempt failed:\n{}",
        before_run.body
    );
    assert!(
        before_run.body.contains("| code | 01 | 2 | done |"),
        "task 01's code succeeded on attempt 2:\n{}",
        before_run.body
    );

    let query = eligibility(&world.issue, 1).expect("eligibility");
    assert_eq!(
        query.restart_from_code,
        RestartFromCodeEligibility::Eligible {
            code_step: "code".to_owned(),
            reopened: vec!["code".to_owned(), "test".to_owned(), "review".to_owned()],
        }
    );
    assert!(
        matches!(
            query.request_changes,
            RequestChangesEligibility::Eligible { .. }
        ),
        "adding Restart from code leaves Request changes eligible"
    );

    let applied = restart_applied(restart_from_code(&world.issue, 1).expect("restart"));
    assert_eq!(applied.task, 1);
    assert_eq!(applied.code_step, "code");
    assert_eq!(
        applied.reopened,
        vec!["code".to_owned(), "test".to_owned(), "review".to_owned()]
    );
    assert_eq!(
        applied.attempt_window,
        rows_before.len(),
        "the window starts at the number of rows already recorded"
    );
    assert!(
        applied.record.contains("code@01") && applied.record.contains("restart from code"),
        "the durable record names the task and reason: {}",
        applied.record
    );

    let after_action = world.run_md();
    assert_eq!(
        after_action.front.get("task_attempt_windows"),
        Some(format!("code@01={}", rows_before.len()).as_str()),
        "the fresh task attempt window is durable"
    );
    assert!(
        after_action.front.get("restarted").is_some_and(|value| {
            value.contains("code@01") && value.contains("restart from code")
        }),
        "the restart reason is durable: {:?}",
        after_action.front.get("restarted")
    );
    assert!(
        !is_closed_status(after_action.front.get("status").unwrap_or("running")),
        "the action leaves the run open"
    );
    assert_eq!(
        log_rows(&after_action),
        rows_before,
        "the action writes no log row and keeps every prior row"
    );
    assert_eq!(
        rows_for_task(&after_action, 2),
        before_rows_task_two,
        "task 02's rows are untouched: {}",
        after_action.body
    );
    assert_eq!(
        fs::read(world.issue.join("spec.md")).expect("spec"),
        before_spec
    );
    assert_eq!(
        fs::read(layout::pinned_workflow(&world.issue)).expect("workflow"),
        before_workflow,
        "the pinned graph is not rewritten"
    );
    assert_eq!(
        fs::read(world.issue.join("review-01.md")).expect("review 01"),
        before_review_one
    );
    assert_eq!(
        fs::read(world.issue.join("review-02.md")).expect("review 02"),
        before_review_two
    );
    let RequestChangesEligibility::Refused { reason } = eligibility(&world.issue, 1)
        .expect("eligibility after restart")
        .request_changes
    else {
        panic!("task 01's review is un-completed until it reruns");
    };
    assert!(reason.contains("no completed review step"), "{reason}");
    assert_eq!(
        eligibility(&world.issue, 2)
            .expect("eligibility for the other task")
            .request_changes,
        RequestChangesEligibility::Eligible {
            review_step: "review".to_owned(),
            target: "code".to_owned(),
            round: 1,
            budget: 2,
        },
        "task 02's review completion and budget are untouched"
    );

    // A rebuilt runner replays the fresh window: only task 01's code and review
    // run again, and its code attempt starts at 1 rather than 3.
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
            files: vec![(world.issue.join("review-01.md"), review_document("ready"))],
            text: "reviewed after restart".to_owned(),
        },
    );
    let observer = harness.clone();
    let mut runner = world.resumed_runner(harness, 2);
    assert_eq!(runner.run().expect("resumed restart"), RunStatus::Blocked);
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

    let after_resume = world.run_md();
    assert_eq!(
        rows_for_task(&after_resume, 2),
        before_rows_task_two,
        "task 02's rows remain untouched after resume: {}",
        after_resume.body
    );
    assert!(
        after_resume.body.contains("| code | 01 | 1 | blocked |"),
        "the earlier failed code attempt stays in the journal: {}",
        after_resume.body
    );
    assert!(
        after_resume.body.contains("| code | 01 | 2 | done |"),
        "the earlier successful code attempt stays in the journal: {}",
        after_resume.body
    );
    assert!(
        after_resume.body.contains("| code | 01 | 3 | done |"),
        "the fresh window's row carries its durable round (3): {}",
        after_resume.body
    );
    assert_eq!(
        after_resume.front.get("task_attempt_windows"),
        Some(format!("code@01={}", rows_before.len()).as_str()),
        "the window boundary survives the resume"
    );
    assert!(
        after_resume
            .front
            .get("restarted")
            .is_some_and(|value| value.contains("code@01")),
        "the restart reason survives the resume"
    );
    assert_eq!(
        fs::read(world.issue.join("review-02.md")).expect("review 02"),
        before_review_two
    );
}

#[test]
fn restart_from_code_keeps_prior_review_findings_visible_to_the_next_code_session() {
    let world = World::new(&workflow(Some(2), STOP_TAIL));
    world.task(1, "Only task");
    world.run_reviewed(1, RunStatus::Blocked);
    applied(
        request_changes(
            &world.issue,
            1,
            "Handle the empty list in rework and return the spawn error.",
        )
        .expect("request changes"),
    );

    assert_eq!(
        eligibility(&world.issue, 1)
            .expect("eligibility")
            .restart_from_code,
        RestartFromCodeEligibility::Eligible {
            code_step: "code".to_owned(),
            reopened: vec!["code".to_owned(), "test".to_owned(), "review".to_owned()],
        }
    );
    restart_applied(restart_from_code(&world.issue, 1).expect("restart"));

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
            files: vec![(world.issue.join("review-01.md"), review_document("ready"))],
            text: "reviewed again".to_owned(),
        },
    );
    let observer = harness.clone();
    let mut runner = world.resumed_runner(harness, 1);
    assert_eq!(runner.run().expect("resumed run"), RunStatus::Blocked);
    let calls = observer.calls();
    let code = calls
        .iter()
        .find(|call| call.step.id == "code")
        .expect("task 01's code reran");
    assert_eq!(code.task, Some(1));
    assert!(
        code.prompt.contains("findings/01.md"),
        "the next code session is told about the prior review finding: {}",
        code.prompt
    );
    assert!(
        code.prompt.contains("restarted"),
        "the next code session is told the task was restarted: {}",
        code.prompt
    );
    let run = world.run_md();
    assert!(
        run.body
            .contains("| review | 01 | 1 | sent-back:code:verdict_changes |"),
        "the journal keeps the earlier review round: {}",
        run.body
    );
    assert!(world.issue.join("findings/01.md").is_file());
}

#[test]
fn restart_from_code_resets_only_the_selected_tasks_edge_window() {
    let world = World::new(&workflow(Some(2), STOP_TAIL));
    world.task(1, "First task");
    world.task(2, "Second task");

    // Task 02's review sends its work back once and then passes; its
    // `verdict_changes` edge has spent one of its two rounds. Task 01's review
    // passes without using a round.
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
    harness.script(
        "review",
        Scripted::Done {
            files: vec![(world.issue.join("review-01.md"), review_document("ready"))],
            text: "reviewed".to_owned(),
        },
    );
    harness.script(
        "review",
        Scripted::Done {
            files: vec![(world.issue.join("review-02.md"), review_document("changes"))],
            text: "changes".to_owned(),
        },
    );
    harness.script(
        "review",
        Scripted::Done {
            files: vec![(world.issue.join("review-02.md"), review_document("ready"))],
            text: "reviewed".to_owned(),
        },
    );
    let mut runner = world.runner(harness, 1);
    assert_eq!(runner.run().expect("initial run"), RunStatus::Blocked);
    drop(runner);
    assert_eq!(
        eligibility(&world.issue, 2)
            .expect("task 02 eligibility before restart")
            .request_changes,
        RequestChangesEligibility::Eligible {
            review_step: "review".to_owned(),
            target: "code".to_owned(),
            round: 2,
            budget: 2,
        }
    );

    restart_applied(restart_from_code(&world.issue, 1).expect("restart task 01"));
    assert_eq!(
        eligibility(&world.issue, 2)
            .expect("task 02 eligibility after restart")
            .request_changes,
        RequestChangesEligibility::Eligible {
            review_step: "review".to_owned(),
            target: "code".to_owned(),
            round: 2,
            budget: 2,
        },
        "restarting task 01 does not reset task 02's spent edge round"
    );

    let mut after = FakeHarness::new();
    after.script(
        "code",
        Scripted::Done {
            files: Vec::new(),
            text: "coded after restart".to_owned(),
        },
    );
    after.script(
        "review",
        Scripted::Done {
            files: vec![(world.issue.join("review-01.md"), review_document("ready"))],
            text: "reviewed after restart".to_owned(),
        },
    );
    let observer = after.clone();
    let mut runner = world.resumed_runner(after, 1);
    assert_eq!(runner.run().expect("resumed run"), RunStatus::Blocked);
    drop(runner);
    assert!(
        !observer.calls().iter().any(|call| call.task == Some(2)),
        "task 02 did not rerun: {:?}",
        observer.calls()
    );
    assert_eq!(
        eligibility(&world.issue, 1)
            .expect("task 01 eligibility after restart rerun")
            .request_changes,
        RequestChangesEligibility::Eligible {
            review_step: "review".to_owned(),
            target: "code".to_owned(),
            round: 1,
            budget: 2,
        },
        "task 01's own edge window starts again at round 1"
    );
    assert_eq!(
        eligibility(&world.issue, 2)
            .expect("task 02 eligibility after resume")
            .request_changes,
        RequestChangesEligibility::Eligible {
            review_step: "review".to_owned(),
            target: "code".to_owned(),
            round: 2,
            budget: 2,
        },
        "task 02's edge round is still spent after the resume"
    );
}

#[test]
fn restart_from_code_accepts_a_recorded_branch_before_the_first_code_row() {
    let world = World::new(&workflow(Some(2), STOP_TAIL));
    world.task_with_branch(1, "Only task", "agent/01-only-task");
    world.write_run(
        "blocked",
        "| stop | - | 1 | blocked | 2026-01-01T00:01:00Z |",
    );
    assert_eq!(
        eligibility(&world.issue, 1)
            .expect("eligibility")
            .restart_from_code,
        RestartFromCodeEligibility::Eligible {
            code_step: "code".to_owned(),
            reopened: vec!["code".to_owned(), "test".to_owned(), "review".to_owned()],
        },
        "a recorded branch counts as code work started"
    );
    let applied = restart_applied(restart_from_code(&world.issue, 1).expect("restart"));
    assert_eq!(applied.attempt_window, 1);
    let run = world.run_md();
    assert_eq!(
        run.front.get("task_attempt_windows"),
        Some("code@01=1"),
        "the recorded branch opens a durable window"
    );
    assert!(
        run.front
            .get("restarted")
            .is_some_and(|value| value.contains("code@01")),
        "{:?}",
        run.front.get("restarted")
    );
}

#[test]
fn restart_from_code_refuses_a_never_started_run_without_mutation() {
    let world = World::new(&workflow(Some(2), STOP_TAIL));
    world.task(1, "Only task");
    assert_restart_refused_without_mutation(&world.issue, 1, &["no run record"]);
}

#[test]
fn restart_from_code_refuses_an_unknown_task_without_mutation() {
    let world = World::new(&workflow(Some(2), STOP_TAIL));
    world.task(1, "Only task");
    world.run_reviewed(1, RunStatus::Blocked);
    assert_restart_refused_without_mutation(&world.issue, 99, &["task 99", "not in"]);
}

#[test]
fn restart_from_code_refuses_a_closed_record_without_mutation() {
    let world = World::new(&workflow(Some(2), ""));
    world.task(1, "Only task");
    world.run_reviewed(1, RunStatus::Done);
    assert_restart_refused_without_mutation(&world.issue, 1, &["closed", "done"]);
}

#[test]
fn restart_from_code_refuses_an_open_question_without_mutation() {
    let world = World::new(&workflow(Some(2), QUESTION_TAIL));
    world.task(1, "Only task");
    world.run_reviewed(1, RunStatus::Waiting);
    assert_restart_refused_without_mutation(&world.issue, 1, &["question", "open"]);
}

#[test]
fn restart_from_code_refuses_a_missing_code_step_without_mutation() {
    let world = World::new(NO_CODE_WORKFLOW);
    world.task(1, "Only task");
    world.write_run("blocked", "");
    assert_restart_refused_without_mutation(&world.issue, 1, &["pinned flow", "code step"]);
}

#[test]
fn restart_from_code_refuses_a_never_started_code_lane_without_mutation() {
    let world = World::new(&workflow(Some(2), STOP_TAIL));
    world.task(1, "Only task");
    world.write_run("blocked", "");
    assert_restart_refused_without_mutation(
        &world.issue,
        1,
        &["no recorded branch", "restarting from code"],
    );
}

#[test]
fn restart_from_code_refuses_a_wrong_branch_state_without_mutation() {
    let world = RepoWorld::new(&workflow(Some(2), STOP_TAIL));
    world.task_with_branch(1, "Only task", "agent/01-missing");
    world.commit_fixture();
    world.write_run(
        "blocked",
        "| code | 01 | 1 | done | 2026-01-01T00:01:00Z |\n\
         | test | 01 | 1 | passed | 2026-01-01T00:02:00Z |\n\
         | review | 01 | 1 | done | 2026-01-01T00:03:00Z |",
    );
    assert_restart_refused_without_mutation(
        &world.issue,
        1,
        &["agent/01-missing", "does not exist", "restarting from code"],
    );
}

#[test]
fn restart_from_code_refuses_a_merge_that_started_without_mutation() {
    let world = RepoWorld::new(&workflow(Some(2), MERGE_TAIL));
    world.task(1, "Merge started");
    world.commit_fixture();
    let harness = script_reviewed_harness(&world.issue, 1);
    let mut runner = world.runner(harness, 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    assert_restart_refused_without_mutation(&world.issue, 1, &["merge", "started"]);
}

#[test]
fn restart_from_code_refuses_a_landed_merge_without_mutation() {
    let world = RepoWorld::new(&workflow(Some(2), MERGE_TAIL));
    world.task(1, "First task");
    world.task(2, "Second task");
    world.commit_fixture();
    world.branch_task_one();
    let harness = script_reviewed_harness(&world.issue, 2);
    let mut runner = world.runner(harness, 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    assert_restart_refused_without_mutation(&world.issue, 2, &["merge", "landed"]);
}

#[test]
fn restart_from_code_refuses_an_in_flight_merge_without_mutation() {
    let tail = format!("{STOP_TAIL}\n{MERGE_AFTER_STOP_TAIL}");
    let world = RepoWorld::new(&workflow(Some(2), &tail));
    world.task(1, "Merge in flight");
    world.commit_fixture();
    let harness = script_reviewed_harness(&world.issue, 1);
    let mut runner = world.runner(harness, 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let mut document = Document::read(world.issue.join("run.md")).expect("run.md parses");
    document.front.set("running", "merge@01");
    document
        .write_atomic(world.issue.join("run.md"))
        .expect("run.md written");
    assert_restart_refused_without_mutation(&world.issue, 1, &["merge", "in flight"]);
}

#[test]
fn restore_last_good_discards_committed_and_uncommitted_changes_and_pauses_at_code() {
    let world = restore_ready_world();
    let setup = prepare_restore(&world);

    let issue_before_query = snapshot(&world.issue);
    let git_before_query = world.git_state();
    let query = eligibility(&world.issue, 1).expect("eligibility");
    assert_eq!(
        query.restore_last_good,
        RestoreLastGoodEligibility::Eligible {
            branch: setup.branch_one.clone(),
            code_step: "code".to_owned(),
            reopened: vec!["code".to_owned(), "test".to_owned(), "review".to_owned()],
        }
    );
    assert!(
        matches!(
            query.request_changes,
            RequestChangesEligibility::Refused { .. }
        ),
        "the finding un-completed task 01's review: {:?}",
        query.request_changes
    );
    assert!(
        matches!(
            query.restart_from_code,
            RestartFromCodeEligibility::Eligible { .. }
        ),
        "Restart from code stays eligible for the recorded branch: {:?}",
        query.restart_from_code
    );
    assert_eq!(
        snapshot(&world.issue),
        issue_before_query,
        "the restore eligibility query mutated the issue folder"
    );
    assert_eq!(
        world.git_state(),
        git_before_query,
        "the restore eligibility query mutated git state"
    );

    let applied = restore_applied(restore_last_good(&world.issue, 1).expect("restore"));
    assert_eq!(applied.task, 1);
    assert_eq!(applied.branch, setup.branch_one);
    assert_eq!(applied.base, setup.base);
    assert_eq!(applied.code_step, "code");
    assert_eq!(
        applied.reopened,
        vec!["code".to_owned(), "test".to_owned(), "review".to_owned()]
    );
    assert_eq!(
        applied.attempt_window, setup.rows_before,
        "the window starts after the rows the record already holds"
    );
    assert!(
        applied.record.contains("code@01") && applied.record.contains("restore last good"),
        "the durable record names the task and the reason: {}",
        applied.record
    );
    assert_eq!(
        applied.removed_worktree.as_ref(),
        Some(&setup.worktree_one.path),
        "the task's worktree was removed"
    );

    // The selected task's branch is back at its base and no diff remains; its
    // worktree and registration are gone.
    assert_eq!(
        world.branch_head(&setup.branch_one),
        setup.base,
        "the recorded branch points at its base again"
    );
    let repo = world.repo();
    let issue = Issue::open(&world.issue).expect("issue opens");
    let task_one = issue.task(1).expect("task 01").clone();
    assert!(
        TaskWorktree::find(&repo, &task_one)
            .expect("worktree lookup")
            .is_none(),
        "the task's worktree registration is gone"
    );
    assert!(
        !setup.worktree_one.path.exists(),
        "the task's worktree folder is gone"
    );
    let diff = task_diff(&repo, &task_one).expect("task diff");
    assert!(diff.exists, "the recorded branch still exists at its base");
    assert_eq!(diff.commits, 0, "no task commits remain over `main`");
    assert!(
        diff.files.is_empty(),
        "no task files remain: {:?}",
        diff.files
    );
    assert_eq!(diff.worktree, None, "the task has no checked-out worktree");

    // `main` and every other task keep their work and their refs.
    assert_eq!(
        world.head(&world.root),
        setup.main_head,
        "`main` moved during the restore"
    );
    assert_eq!(
        world
            .git(&world.root, &["rev-parse", "--abbrev-ref", "HEAD"])
            .trim(),
        "main"
    );
    assert!(
        world.root.join("main-only.txt").is_file(),
        "the `main` file was discarded"
    );
    assert_eq!(
        world.branch_head(&setup.branch_two),
        setup.task_two_head,
        "task 02's branch moved"
    );
    assert!(setup.worktree_two.path.join("task-two.txt").is_file());
    assert!(setup.worktree_two.path.join("task-two-dirty.txt").is_file());
    assert_eq!(
        world.worktree_for(2).path,
        setup.worktree_two.path,
        "task 02's worktree is still registered"
    );

    // Only `run.md` changed under the issue folder: findings, repairs, review
    // artifacts, spec, pinned graph and task files are byte-for-byte intact.
    let after_issue = snapshot(&world.issue);
    assert_eq!(
        changed_paths(&setup.issue_before, &after_issue),
        vec![PathBuf::from("run.md")],
        "the restore rewrote a durable file other than run.md"
    );

    // The run is durably paused at task 01's code step, with the restored
    // decision and task window recorded and every journal row kept.
    let run = world.run_md();
    assert_eq!(run.front.get("status"), Some("paused"));
    assert_eq!(
        run.front.get("running"),
        None,
        "a paused record carries no live running label"
    );
    assert_eq!(
        run.front.get("paused_at"),
        Some("code@01"),
        "paused resume position is recorded separately from running:"
    );
    assert_eq!(
        run.front.get("task_attempt_windows"),
        Some(format!("code@01={}", setup.rows_before).as_str()),
        "the fresh task window is durable"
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
        log_rows(&setup.before_run),
        "the restore writes no log row and keeps every prior row"
    );
    assert_eq!(
        rows_for_task(&run, 2),
        rows_for_task(&setup.before_run, 2),
        "task 02's rows are untouched: {}",
        run.body
    );
    assert!(
        run.body
            .contains("| review | 01 | 1 | sent-back:code:verdict_changes |"),
        "the review round stays in the journal: {}",
        run.body
    );
    assert!(
        run.body.contains("| code | 01 | 1 | done |"),
        "the prior code attempt stays in the journal: {}",
        run.body
    );
    assert!(
        run.body.contains("**Run stopped:**") && run.body.to_ascii_lowercase().contains("restor"),
        "the paused record says what happened: {}",
        run.body
    );

    // The paused record has un-completed task 01's review until code reruns.
    let RequestChangesEligibility::Refused { reason } = eligibility(&world.issue, 1)
        .expect("eligibility after restore")
        .request_changes
    else {
        panic!("task 01's review is un-completed until code reruns");
    };
    assert!(reason.contains("no completed review step"), "{reason}");
}

#[test]
fn restore_last_good_resume_recreates_the_recorded_branch_at_base_and_runs_code_fresh() {
    let world = restore_ready_world();
    let setup = prepare_restore(&world);
    let applied = restore_applied(restore_last_good(&world.issue, 1).expect("restore"));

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
            files: vec![(world.issue.join("review-01.md"), review_document("ready"))],
            text: "reviewed fresh".to_owned(),
        },
    );
    let observer = harness.clone();
    let mut runner = world.resumed_runner(harness, 1);
    assert_eq!(runner.run().expect("resumed restore"), RunStatus::Blocked);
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
        "the restored window starts code again at attempt 1"
    );
    assert_eq!(
        calls[0].workdir, setup.worktree_one.path,
        "code runs in the recreated worktree of the recorded branch"
    );
    assert_eq!(calls[1].step.id, "review");
    assert_eq!(calls[1].task, Some(1));
    assert!(
        !calls.iter().any(|call| call.task == Some(2)),
        "task 02 must not run again: {calls:?}"
    );

    // The recorded branch is reattached at its base: discarded committed and
    // uncommitted files are gone and the new session starts from the base tree.
    let repo = world.repo();
    let issue = Issue::open(&world.issue).expect("issue opens");
    let task_one = issue.task(1).expect("task 01");
    let worktree = TaskWorktree::find(&repo, task_one)
        .expect("worktree lookup")
        .expect("the recorded branch was reattached");
    assert_eq!(worktree.branch, setup.branch_one);
    assert_eq!(worktree.path, setup.worktree_one.path);
    assert_eq!(
        world.head(&worktree.path),
        setup.base,
        "the recreated worktree starts at the branch base"
    );
    assert!(
        !worktree.path.join("committed.txt").exists(),
        "the discarded commit's file is gone"
    );
    assert!(
        !worktree.path.join("dirty.txt").exists(),
        "the discarded uncommitted file is gone"
    );
    assert_eq!(
        fs::read_to_string(worktree.path.join("fresh.txt")).expect("fresh file"),
        "fresh code\n"
    );
    assert!(
        worktree.path.join("readme.md").is_file(),
        "the base tree is present"
    );
    assert_eq!(
        world.branch_head(&setup.branch_one),
        setup.base,
        "the branch carries none of the discarded commit"
    );

    // `main` and task 02 are untouched by the resume.
    assert_eq!(world.head(&world.root), setup.main_head, "`main` moved");
    assert!(world.root.join("main-only.txt").is_file());
    assert_eq!(world.branch_head(&setup.branch_two), setup.task_two_head);
    assert!(setup.worktree_two.path.join("task-two.txt").is_file());
    assert!(setup.worktree_two.path.join("task-two-dirty.txt").is_file());
    assert_eq!(
        fs::read(world.issue.join("review-02.md")).expect("review 02"),
        setup.issue_before[&PathBuf::from("review-02.md")],
        "task 02's review artifact stayed"
    );
    assert_eq!(
        applied.base, setup.base,
        "the applied payload named the base the resume used"
    );

    // The journal keeps the prior attempt, the review round and the restore's
    // durable decision; the fresh code attempt starts at attempt 1.
    let run = world.run_md();
    assert_eq!(run.front.get("status"), Some("blocked"));
    assert_eq!(
        run.front.get("running"),
        None,
        "the resumed run clears the paused position when it stops"
    );
    assert_eq!(
        run.front.get("task_attempt_windows"),
        Some(format!("code@01={}", setup.rows_before).as_str()),
        "the window survives the resume"
    );
    assert!(
        run.front
            .get("restored")
            .is_some_and(|value| value.contains("code@01") && value.contains("restore last good")),
        "the restore decision survives the resume: {:?}",
        run.front.get("restored")
    );
    assert!(
        run.body
            .contains("| review | 01 | 1 | sent-back:code:verdict_changes |"),
        "the earlier review round stays in the journal: {}",
        run.body
    );
    assert_eq!(
        run.body.matches("| code | 01 | 1 | done |").count(),
        1,
        "the old attempt stays in the journal: {}",
        run.body
    );
    assert!(
        run.body.contains("| code | 01 | 2 | done |"),
        "the fresh code attempt carries its durable round: {}",
        run.body
    );
    assert!(
        run.body.contains("| review | 01 | 2 | done |"),
        "the fresh review row carries its durable round: {}",
        run.body
    );
    assert_eq!(
        rows_for_task(&run, 2),
        rows_for_task(&setup.before_run, 2),
        "task 02's rows changed after the resume: {}",
        run.body
    );
    let workflow_relative = layout::pinned_workflow(&world.issue)
        .strip_prefix(&world.issue)
        .expect("the pinned workflow is under the issue folder")
        .to_path_buf();
    for (relative, bytes) in &setup.issue_before {
        let preserved = relative == &PathBuf::from("spec.md")
            || relative == &PathBuf::from("findings/01.md")
            || relative.starts_with("repairs")
            || relative.starts_with("issues")
            || relative == &workflow_relative;
        if preserved {
            assert_eq!(
                fs::read(world.issue.join(relative)).expect("preserved file"),
                *bytes,
                "{} was rewritten by the restore or its resume",
                relative.display()
            );
        }
    }
}

/// The first executable `git` on the current `PATH`, for the wrapper script.
#[cfg(unix)]
fn real_git_path() -> String {
    use std::os::unix::fs::PermissionsExt as _;

    let path = std::env::var_os("PATH").expect("PATH is set");
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join("git");
        let executable = fs::metadata(&candidate)
            .map(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
            .unwrap_or(false);
        if executable {
            return candidate.to_string_lossy().into_owned();
        }
    }
    panic!("git must be on PATH");
}

/// RSK-08: the paused record exists before the destructive branch reset.
///
/// The child probe runs with a `git` wrapper on `PATH` that refuses
/// `git branch -f`. The wrapper first checks that `run.md` already carries the
/// paused state and the `**Record:** restore of task 01 requested` note; only
/// then does it inject the failure. So a successful child probe proves both
/// that the record was written before the reset was attempted and that a
/// failed reset leaves the Paused record and a naming repair behind.
#[cfg(unix)]
#[test]
fn restore_last_good_records_before_it_destroys() {
    if std::env::var_os("WARP_FLOW_TEST_RESTORE_CHILD").is_some() {
        restore_records_before_destroy_child();
        return;
    }
    use std::os::unix::fs::PermissionsExt as _;

    let scratch = ScratchDir::new();
    let wrapper_dir = scratch.path().join("git-wrapper");
    fs::create_dir_all(&wrapper_dir).expect("wrapper folder");
    let real_git = real_git_path();
    let script = concat!(
        "#!/bin/sh\n",
        "branch=0\n",
        "force=0\n",
        "for arg in \"$@\"; do\n",
        "    if [ \"$arg\" = \"branch\" ]; then branch=1; fi\n",
        "    if [ \"$branch\" = \"1\" ] && [ \"$arg\" = \"-f\" ]; then force=1; fi\n",
        "done\n",
        "if [ \"$force\" = \"1\" ]; then\n",
        "    repo=\"\"\n",
        "    prev=\"\"\n",
        "    for arg in \"$@\"; do\n",
        "        if [ \"$prev\" = \"-C\" ]; then repo=\"$arg\"; fi\n",
        "        prev=\"$arg\"\n",
        "    done\n",
        "    seen=0\n",
        "    for file in \"$repo\"/.scratch/*/run.md; do\n",
        "        if [ -f \"$file\" ] && grep -q '^status: paused$' \"$file\" && ",
        "grep -q -F '**Record:** restore of task 01 requested' \"$file\"; then\n",
        "            seen=1\n",
        "        fi\n",
        "    done\n",
        "    if [ \"$seen\" != \"1\" ]; then\n",
        "        echo \"injected failure: restore record missing before branch reset\" >&2\n",
        "        exit 43\n",
        "    fi\n",
        "    echo \"injected failure: refusing the branch reset\" >&2\n",
        "    exit 1\n",
        "fi\n",
        "exec \"REAL_GIT\" \"$@\"\n",
    )
    .replace("REAL_GIT", &real_git);
    let wrapper = wrapper_dir.join("git");
    fs::write(&wrapper, script).expect("wrapper git");
    let mut permissions = fs::metadata(&wrapper)
        .expect("wrapper metadata")
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&wrapper, permissions).expect("wrapper executable");

    let path = format!(
        "{}:{}",
        wrapper_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let status = Command::new(std::env::current_exe().expect("the test binary"))
        .args([
            "--exact",
            "restore_last_good_records_before_it_destroys",
            "--nocapture",
        ])
        .env("PATH", path)
        .env("WARP_FLOW_TEST_RESTORE_CHILD", "1")
        .status()
        .expect("the child probe runs");
    assert!(status.success(), "the child probe failed: {status}");
}

#[cfg(unix)]
fn restore_records_before_destroy_child() {
    let world = restore_ready_world();
    let setup = prepare_restore(&world);
    let task_one_head = world.branch_head(&setup.branch_one);
    let error = restore_last_good(&world.issue, 1)
        .expect_err("the injected branch reset failure must surface");
    let message = error.to_string();
    assert!(
        message.contains("injected failure: refusing the branch reset"),
        "the reset failure is surfaced: {message}"
    );
    assert!(
        !message.contains("restore record missing"),
        "the wrapper saw no record before the reset: {message}"
    );

    let run = world.run_md();
    assert_eq!(run.front.get("status"), Some("paused"));
    assert_eq!(run.front.get("running"), None);
    assert_eq!(run.front.get("paused_at"), Some("code@01"));
    assert!(
        run.body
            .contains("**Record:** restore of task 01 requested: resetting the branch"),
        "the paused record names the restore request: {}",
        run.body
    );
    assert!(
        run.body.contains("**Run stopped:**"),
        "the paused record keeps its stop note: {}",
        run.body
    );
    assert_eq!(
        world.branch_head(&setup.branch_one),
        task_one_head,
        "the failed reset did not move the branch"
    );
    let repairs: Vec<String> = fs::read_dir(world.issue.join("repairs"))
        .expect("repairs folder")
        .filter_map(Result::ok)
        .filter_map(|entry| fs::read_to_string(entry.path()).ok())
        .collect();
    assert!(
        repairs.iter().any(|repair| {
            repair.contains("restore of task 01") && repair.contains("refusing the branch reset")
        }),
        "a repair names the restore failure: {repairs:?}"
    );
}

#[test]
fn restore_last_good_refuses_a_never_started_run_without_mutation() {
    let world = World::new(&workflow(Some(2), STOP_TAIL));
    world.task(1, "Only task");
    assert_restore_refused_without_mutation(&world.issue, 1, &["no run record"]);
}

#[test]
fn restore_last_good_refuses_an_unknown_task_without_mutation() {
    let world = World::new(&workflow(Some(2), STOP_TAIL));
    world.task(1, "Only task");
    world.run_reviewed(1, RunStatus::Blocked);
    assert_restore_refused_without_mutation(&world.issue, 99, &["task 99", "not in"]);
}

#[test]
fn restore_last_good_refuses_a_closed_record_without_mutation() {
    let world = World::new(&workflow(Some(2), ""));
    world.task(1, "Only task");
    world.run_reviewed(1, RunStatus::Done);
    assert_restore_refused_without_mutation(&world.issue, 1, &["closed", "done"]);
}

#[test]
fn restore_last_good_refuses_an_open_question_without_mutation() {
    let world = World::new(&workflow(Some(2), QUESTION_TAIL));
    world.task(1, "Only task");
    world.run_reviewed(1, RunStatus::Waiting);
    assert!(
        world.issue.join("questions/01.md").is_file(),
        "the run is waiting on a real open question"
    );
    assert_restore_refused_without_mutation(&world.issue, 1, &["question", "open"]);
}

#[test]
fn restore_last_good_refuses_a_missing_code_step_without_mutation() {
    let world = World::new(NO_CODE_WORKFLOW);
    world.task(1, "Only task");
    world.write_run("blocked", "");
    assert_restore_refused_without_mutation(
        &world.issue,
        1,
        &["pinned flow", "code step", "Restore last good"],
    );
}

#[test]
fn restore_last_good_refuses_a_task_with_no_recorded_branch_without_mutation() {
    let world = World::new(&workflow(Some(2), STOP_TAIL));
    world.task(1, "Only task");
    world.write_run(
        "blocked",
        "| code | 01 | 1 | done | 2026-01-01T00:01:00Z |\n\
         | test | 01 | 1 | passed | 2026-01-01T00:02:00Z |\n\
         | review | 01 | 1 | done | 2026-01-01T00:03:00Z |",
    );
    assert_restore_refused_without_mutation(&world.issue, 1, &["no recorded branch", "restoring"]);
}

#[test]
fn restore_last_good_refuses_a_task_with_no_code_work_without_mutation() {
    let world = RepoWorld::new(&workflow(Some(2), STOP_TAIL));
    world.task_with_branch(1, "Only task", "agent/01-only-task");
    world.commit_fixture();
    world.git(&world.root, &["branch", "agent/01-only-task"]);
    world.write_run("blocked", "");
    assert_restore_refused_in_repo(&world, 1, &["no code work", "restoring"]);
}

#[test]
fn restore_last_good_never_adopts_an_unrecorded_branch_named_for_the_task() {
    let world = RepoWorld::new(&workflow(Some(2), STOP_TAIL));
    world.task(1, "Only task");
    world.commit_fixture();
    // A branch whose name is exactly what task 01's title would give, and a
    // worktree checking it out, are not this task's without the record on its
    // task file: the restore must neither adopt nor reset them.
    let repo = world.repo();
    let issue = Issue::open(&world.issue).expect("issue opens");
    let task = issue.task(1).expect("task 01");
    let unrecorded = TaskWorktree::create(&repo, task).expect("unrecorded worktree");
    assert_eq!(unrecorded.branch, "agent/01-only-task");
    fs::write(unrecorded.path.join("unowned.txt"), "unrecorded work\n").expect("unowned file");
    world.git(&unrecorded.path, &["add", "unowned.txt"]);
    world.git(
        &unrecorded.path,
        &["commit", "--quiet", "-m", "unrecorded work"],
    );
    let unrecorded_head = world.head(&unrecorded.path);
    world.write_run("blocked", "| code | 01 | 1 | done | 2026-01-01T00:01:00Z |");
    let reason = assert_restore_refused_in_repo(&world, 1, &["no recorded branch", "restoring"]);
    assert!(reason.contains("no recorded branch"), "{reason}");
    assert_eq!(
        world.branch_head("agent/01-only-task"),
        unrecorded_head,
        "the unrecorded branch moved"
    );
    assert!(
        unrecorded.path.join("unowned.txt").is_file(),
        "the unrecorded worktree was removed"
    );
}

#[test]
fn restore_last_good_refuses_a_missing_recorded_branch_without_mutation() {
    let world = RepoWorld::new(&workflow(Some(2), STOP_TAIL));
    world.task_with_branch(1, "Only task", "agent/01-missing");
    world.commit_fixture();
    world.write_run("blocked", "| code | 01 | 1 | done | 2026-01-01T00:01:00Z |");
    assert_restore_refused_in_repo(
        &world,
        1,
        &["agent/01-missing", "does not exist", "restoring"],
    );
}

#[test]
fn restore_last_good_refuses_a_task_without_a_repository_without_mutation() {
    let world = World::new(&workflow(Some(2), STOP_TAIL));
    world.task_with_branch(1, "Only task", "agent/01-only-task");
    world.write_run("blocked", "| code | 01 | 1 | done | 2026-01-01T00:01:00Z |");
    assert_restore_refused_without_mutation(
        &world.issue,
        1,
        &["not a git repository", "restoring"],
    );
}

#[test]
fn restore_last_good_refuses_a_merge_that_started_without_mutation() {
    let world = RepoWorld::new(&workflow(Some(2), MERGE_TAIL));
    world.task(1, "Merge started");
    world.commit_fixture();
    let harness = script_reviewed_harness(&world.issue, 1);
    let mut runner = world.runner(harness, 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let run = world.run_md();
    assert!(
        run.body.contains("| merge | 01 | 1 | empty |"),
        "the merge started and failed on an empty branch:\n{}",
        run.body
    );
    assert_restore_refused_in_repo(&world, 1, &["merge", "started"]);
}

#[test]
fn restore_last_good_refuses_a_landed_merge_without_mutation() {
    let world = RepoWorld::new(&workflow(Some(2), MERGE_TAIL));
    world.task(1, "First task");
    world.task(2, "Second task");
    world.commit_fixture();
    world.branch_task_one();
    let harness = script_reviewed_harness(&world.issue, 2);
    let mut runner = world.runner(harness, 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let issue = Issue::open(&world.issue).expect("issue opens");
    assert_eq!(
        issue.task(1).expect("task 01").status,
        Status::Resolved,
        "task 01 landed on `main`"
    );
    assert_restore_refused_in_repo(&world, 2, &["merge", "landed"]);
}

#[test]
fn restore_last_good_refuses_an_in_flight_merge_without_mutation() {
    let tail = format!("{STOP_TAIL}\n{MERGE_AFTER_STOP_TAIL}");
    let world = RepoWorld::new(&workflow(Some(2), &tail));
    world.task(1, "Merge in flight");
    world.commit_fixture();
    let harness = script_reviewed_harness(&world.issue, 1);
    let mut runner = world.runner(harness, 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let mut document = Document::read(world.issue.join("run.md")).expect("run.md parses");
    document.front.set("running", "merge@01");
    document
        .write_atomic(world.issue.join("run.md"))
        .expect("run.md written");
    assert_restore_refused_in_repo(&world, 1, &["merge", "in flight"]);
}

#[test]
fn request_changes_sends_only_the_selected_task_back_and_survives_resume() {
    let world = World::new(&workflow(Some(2), STOP_TAIL));
    world.task(1, "First task");
    world.task(2, "Second task");
    world.run_reviewed(2, RunStatus::Blocked);

    let before_review_one = fs::read(world.issue.join("review-01.md")).expect("review 01");
    let before_review_two = fs::read(world.issue.join("review-02.md")).expect("review 02");
    let before_plan = fs::read(world.issue.join("spec.md")).expect("plan");
    let before_workflow = fs::read(layout::pinned_workflow(&world.issue)).expect("workflow");
    let before_run =
        Document::parse(&fs::read_to_string(world.issue.join("run.md")).expect("run.md"))
            .expect("run.md parses");

    let query = eligibility(&world.issue, 1).expect("eligibility");
    assert_eq!(
        query.request_changes,
        RequestChangesEligibility::Eligible {
            review_step: "review".to_owned(),
            target: "code".to_owned(),
            round: 1,
            budget: 2,
        }
    );

    let action = applied(
        request_changes(
            &world.issue,
            1,
            "Handle the empty list in rework and return the spawn error.",
        )
        .expect("request changes"),
    );
    assert_eq!(action.task, 1);
    assert_eq!(action.review_step, "review");
    assert_eq!(action.target, "code");
    assert_eq!(action.round, 1);
    assert_eq!(action.budget, 2);
    assert_eq!(action.finding, PathBuf::from("findings/01.md"));

    // The note is the durable finding for this round, and the model's review
    // artifact is not rewritten by the action.
    let finding = Document::read(world.issue.join("findings/01.md")).expect("finding parses");
    assert_eq!(finding.front.get("step"), Some("review"));
    assert_eq!(finding.front.get("task"), Some("01"));
    assert_eq!(finding.front.get("round"), Some("1"));
    assert_eq!(finding.front.get("source"), Some("request-changes"));
    assert!(
        finding
            .body
            .contains("Handle the empty list in rework and return the spawn error."),
        "{}",
        finding.body
    );
    assert_eq!(
        fs::read(world.issue.join("review-01.md")).expect("review 01"),
        before_review_one,
        "the action must not rewrite the review artifact"
    );
    assert_eq!(
        fs::read(world.issue.join("review-02.md")).expect("review 02"),
        before_review_two
    );

    // Only the selected task went back: its `sent-back` row is the round, and
    // every other task's rows are untouched.
    let after_action = world.run_md();
    assert!(
        after_action
            .body
            .contains("| review | 01 | 1 | sent-back:code:verdict_changes |"),
        "{}",
        after_action.body
    );
    assert_eq!(
        rows_for_task(&after_action, 2),
        rows_for_task(&before_run, 2),
        "the other task's rows changed: {}",
        after_action.body
    );
    assert!(
        !after_action.body.contains("| review | 02 | 1 | sent-back"),
        "{}",
        after_action.body
    );
    assert_eq!(
        fs::read(world.issue.join("spec.md")).expect("plan"),
        before_plan
    );
    assert_eq!(
        fs::read(layout::pinned_workflow(&world.issue)).expect("workflow"),
        before_workflow
    );
    let status = after_action.front.get("status").unwrap_or("running");
    assert!(
        !is_closed_status(status),
        "the action leaves the run open: `{status}`"
    );
    assert_eq!(
        eligibility(&world.issue, 2)
            .expect("eligibility for the other task")
            .request_changes,
        RequestChangesEligibility::Eligible {
            review_step: "review".to_owned(),
            target: "code".to_owned(),
            round: 1,
            budget: 2,
        },
        "the other task's review completion and budget are untouched"
    );

    // A rebuilt runner replays the edge round from `run.md`: task 01's review
    // is un-completed, task 02's is not, and the next code attempt names the
    // finding.
    let calls = drive_review_round(&world, 1, "findings/01.md");
    assert!(
        !calls.iter().any(|call| call.task == Some(2)),
        "task 02 must not run again: {calls:?}"
    );
    let review_calls: Vec<&StepRequest> = calls
        .iter()
        .filter(|call| call.step.id == "review")
        .collect();
    assert_eq!(review_calls.len(), 1);
    assert_eq!(review_calls[0].task, Some(1));

    let after_resume = world.run_md();
    assert_eq!(
        rows_for_task(&after_resume, 2),
        rows_for_task(&before_run, 2),
        "task 02's rows changed after resume: {}",
        after_resume.body
    );
    assert!(
        after_resume.body.contains("| review | 01 | 2 | done |"),
        "{}",
        after_resume.body
    );
    assert_eq!(
        fs::read(world.issue.join("review-02.md")).expect("review 02"),
        before_review_two
    );
    assert!(
        !world.issue.join("findings/02.md").exists(),
        "no finding was written for the untouched task"
    );
    assert_eq!(
        eligibility(&world.issue, 1)
            .expect("eligibility after the round")
            .request_changes,
        RequestChangesEligibility::Eligible {
            review_step: "review".to_owned(),
            target: "code".to_owned(),
            round: 2,
            budget: 2,
        },
        "the consumed round survives the rebuild"
    );
}

#[test]
fn request_changes_consumes_the_edge_budget_round_by_round() {
    let world = World::new(&workflow(Some(2), STOP_TAIL));
    world.task(1, "Only task");
    world.run_reviewed(1, RunStatus::Blocked);

    let review_before = fs::read(world.issue.join("review-01.md")).expect("review");
    let first = applied(
        request_changes(&world.issue, 1, "First round: fix the empty list.").expect("first"),
    );
    assert_eq!(first.round, 1);
    assert_eq!(first.budget, 2);
    assert_eq!(first.finding, PathBuf::from("findings/01.md"));
    assert_eq!(
        fs::read(world.issue.join("review-01.md")).expect("review"),
        review_before,
        "the action must not rewrite the review artifact"
    );
    let query = eligibility(&world.issue, 1).expect("eligibility");
    let RequestChangesEligibility::Refused { reason } = query.request_changes else {
        panic!("task 01's review is un-completed until it reruns");
    };
    assert!(reason.contains("completed review"), "{reason}");

    drive_review_round(&world, 1, "findings/01.md");
    assert_eq!(
        eligibility(&world.issue, 1)
            .expect("eligibility after round one")
            .request_changes,
        RequestChangesEligibility::Eligible {
            review_step: "review".to_owned(),
            target: "code".to_owned(),
            round: 2,
            budget: 2,
        }
    );

    let review_before_second = fs::read(world.issue.join("review-01.md")).expect("review");
    let second = applied(
        request_changes(&world.issue, 1, "Second round: cover the error path.").expect("second"),
    );
    assert_eq!(second.round, 2);
    assert_eq!(second.finding, PathBuf::from("findings/02.md"));
    assert_eq!(
        fs::read(world.issue.join("review-01.md")).expect("review"),
        review_before_second,
        "the second action must not rewrite the review artifact"
    );

    drive_review_round(&world, 1, "findings/02.md");
    let spent = assert_refused_without_mutation(
        &world.issue,
        1,
        "Third round: fix the remaining finding.",
        &["spent its budget of 2", "verdict_changes"],
    );
    assert!(spent.contains("task 01"), "{spent}");
    assert!(world.issue.join("findings/01.md").is_file());
    assert!(world.issue.join("findings/02.md").is_file());
    assert!(!world.issue.join("findings/03.md").exists());
    let run = world.run_md();
    assert_eq!(
        run.body
            .matches("| review | 01 | 1 | sent-back:code:verdict_changes |")
            .count(),
        1,
        "{}",
        run.body
    );
    assert_eq!(
        run.body
            .matches("| review | 01 | 2 | sent-back:code:verdict_changes |")
            .count(),
        1,
        "{}",
        run.body
    );
    assert!(
        world.issue.join("findings/01.md").is_file()
            && Document::read(world.issue.join("findings/02.md"))
                .expect("finding 02")
                .front
                .get("round")
                == Some("2")
    );
}

#[test]
fn a_model_verdict_and_a_person_share_the_same_edge_budget() {
    let world = World::new(&workflow(Some(1), STOP_TAIL));
    world.task(1, "Only task");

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
        "review",
        Scripted::Done {
            files: vec![(world.issue.join("review-01.md"), review_document("changes"))],
            text: "changes".to_owned(),
        },
    );
    harness.script(
        "review",
        Scripted::Done {
            files: vec![(world.issue.join("review-01.md"), review_document("ready"))],
            text: "ready".to_owned(),
        },
    );
    let mut runner = world.runner(harness, 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    drop(runner);

    let run = world.run_md();
    assert!(
        run.body
            .contains("| review | 01 | 1 | sent-back:code:verdict_changes |"),
        "{}",
        run.body
    );
    assert!(
        run.body.contains("| review | 01 | 2 | done |"),
        "the second review round carries its durable round: {}",
        run.body
    );
    assert_eq!(
        eligibility(&world.issue, 1)
            .expect("eligibility")
            .request_changes,
        RequestChangesEligibility::Refused {
            reason: "`review`'s `verdict_changes` edge to `code` has spent its budget of 1 for \
                     task 01; the pinned flow is fixed for this run — start a new run with a \
                     larger edge budget."
                .to_owned(),
        },
        "the model's `changes` verdict already spent the only round"
    );

    assert_refused_without_mutation(
        &world.issue,
        1,
        "A person's note cannot buy an extra round.",
        &["spent its budget of 1", "verdict_changes"],
    );
    assert!(
        !world.issue.join("findings").exists(),
        "a refused action writes no finding"
    );
}

#[test]
fn an_empty_note_is_refused_without_mutation() {
    let world = World::new(&workflow(Some(2), STOP_TAIL));
    world.task(1, "Only task");
    world.run_reviewed(1, RunStatus::Blocked);
    let before = snapshot(&world.issue);

    let outcome = request_changes(&world.issue, 1, " \n\t ").expect("action");
    match outcome {
        RequestChangesOutcome::Refused { reason } => {
            assert!(reason.contains("Write what should change"), "{reason}");
        }
        other => panic!("expected an empty-note refusal, got {other:?}"),
    }
    assert_eq!(
        snapshot(&world.issue),
        before,
        "a refusal mutated the issue folder"
    );
    assert!(!world.issue.join("findings").exists());
    assert!(
        matches!(
            eligibility(&world.issue, 1)
                .expect("eligibility")
                .request_changes,
            RequestChangesEligibility::Eligible { .. }
        ),
        "the note is the action's condition, not the read-only query's"
    );
}

#[test]
fn a_missing_review_artifact_is_refused_without_mutation() {
    let world = World::new(&workflow(Some(2), STOP_TAIL));
    world.task(1, "Only task");
    world.run_reviewed(1, RunStatus::Blocked);
    fs::remove_file(world.issue.join("review-01.md")).expect("remove the review artifact");

    assert_refused_without_mutation(&world.issue, 1, "Fix it.", &["review-01.md", "missing"]);
    assert!(!world.issue.join("review-01.md").exists());
}

#[test]
fn a_missing_verdict_changes_edge_is_refused_without_mutation() {
    let world = World::new(&workflow(None, STOP_TAIL));
    world.task(1, "Only task");
    world.run_reviewed(1, RunStatus::Blocked);

    assert_refused_without_mutation(&world.issue, 1, "Fix it.", &["verdict_changes", "edge"]);
}

#[test]
fn an_open_question_is_refused_without_mutation() {
    let world = World::new(&workflow(Some(2), QUESTION_TAIL));
    world.task(1, "Only task");
    world.run_reviewed(1, RunStatus::Waiting);
    assert!(
        world.issue.join("questions/01.md").is_file(),
        "the run is waiting on a real open question"
    );

    assert_refused_without_mutation(&world.issue, 1, "Fix it.", &["question", "open"]);
}

#[test]
fn a_closed_record_is_refused_without_mutation() {
    let world = World::new(&workflow(Some(2), ""));
    world.task(1, "Only task");
    world.run_reviewed(1, RunStatus::Done);
    assert_eq!(world.run_md().front.get("status"), Some("done"));

    assert_refused_without_mutation(&world.issue, 1, "Fix it.", &["closed", "done"]);
}

#[test]
fn an_unstarted_run_is_refused_without_mutation() {
    let world = World::new(&workflow(Some(2), STOP_TAIL));
    world.task(1, "Only task");
    let before = snapshot(&world.issue);

    match eligibility(&world.issue, 1)
        .expect("eligibility")
        .request_changes
    {
        RequestChangesEligibility::Refused { reason } => {
            assert!(reason.contains("no run record"), "{reason}");
        }
        other => panic!("expected a no-record refusal, got {other:?}"),
    }
    match request_changes(&world.issue, 1, "Fix it.").expect("action") {
        RequestChangesOutcome::Refused { reason } => {
            assert!(reason.contains("no run record"), "{reason}");
        }
        other => panic!("expected a no-record refusal, got {other:?}"),
    }
    assert_eq!(
        snapshot(&world.issue),
        before,
        "a refusal mutated the issue folder"
    );
}

#[test]
fn an_unknown_task_is_refused_without_mutation() {
    let world = World::new(&workflow(Some(2), STOP_TAIL));
    world.task(1, "Only task");
    world.run_reviewed(1, RunStatus::Blocked);

    assert_refused_without_mutation(&world.issue, 99, "Fix it.", &["task 99", "not in"]);
}

#[test]
fn a_merge_that_started_refuses_request_changes() {
    let world = RepoWorld::new(&workflow(Some(2), MERGE_TAIL));
    world.task(1, "Merge started");
    world.commit_fixture();

    let harness = script_reviewed_harness(&world.issue, 1);
    let mut runner = world.runner(harness, 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);

    let run = world.run_md();
    assert!(
        run.body.contains("| merge | 01 | 1 | empty |"),
        "the merge started and failed on an empty branch:\n{}",
        run.body
    );
    assert!(
        !run.body.contains("| merge | 01 | 1 | merged |"),
        "nothing landed:\n{}",
        run.body
    );
    let issue = Issue::open(&world.issue).expect("issue opens");
    assert_eq!(
        issue.task(1).expect("task 01").status,
        Status::ReadyForAgent,
        "the failed merge did not resolve the task"
    );

    assert_refused_without_mutation(&world.issue, 1, "Fix it.", &["merge", "started"]);
}

#[test]
fn a_landed_merge_refuses_request_changes() {
    let world = RepoWorld::new(&workflow(Some(2), MERGE_TAIL));
    world.task(1, "First task");
    world.task(2, "Second task");
    world.commit_fixture();
    world.branch_task_one();

    let harness = script_reviewed_harness(&world.issue, 2);
    let mut runner = world.runner(harness, 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);

    let run = world.run_md();
    assert!(
        run.body.contains("| merge | 01 | 1 | merged |"),
        "task 01 landed:\n{}",
        run.body
    );
    assert!(
        run.body.contains("| merge | 02 | 1 | empty |"),
        "task 02's merge started after 01 landed:\n{}",
        run.body
    );
    let issue = Issue::open(&world.issue).expect("issue opens");
    assert_eq!(
        issue.task(1).expect("task 01").status,
        Status::Resolved,
        "the landed task is resolved"
    );
    assert_eq!(
        issue.task(2).expect("task 02").status,
        Status::ReadyForAgent
    );
    assert!(world.issue.join("review-02.md").is_file());

    assert_refused_without_mutation(&world.issue, 2, "Fix it.", &["merge", "landed"]);
}

#[test]
fn an_in_flight_merge_refuses_request_changes() {
    let tail = format!("{STOP_TAIL}\n{MERGE_AFTER_STOP_TAIL}");
    let world = RepoWorld::new(&workflow(Some(2), &tail));
    world.task(1, "Merge in flight");
    world.commit_fixture();

    let harness = script_reviewed_harness(&world.issue, 1);
    let mut runner = world.runner(harness, 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let run = world.run_md();
    assert!(
        !run.body.contains("| merge |"),
        "the stop gate blocked before any merge row:\n{}",
        run.body
    );

    // A run that crashed while the merge was running leaves the merge named in
    // the record's `running:` field.
    let mut document = Document::read(world.issue.join("run.md")).expect("run.md parses");
    document.front.set("running", "merge@01");
    document
        .write_atomic(world.issue.join("run.md"))
        .expect("run.md written");

    assert_refused_without_mutation(&world.issue, 1, "Fix it.", &["merge", "in flight"]);
}

#[test]
fn an_approve_result_no_holds_the_result_until_a_later_approval_runs_cleanup() {
    let world = RepoWorld::new(&workflow(Some(2), HELD_TAIL));
    world.task(1, "First task");
    world.commit_fixture();
    let (branch, worktree) = world.seed_verified_merge(1, "blocked");

    let mut harness = FakeHarness::new();
    harness.script(
        "summary",
        Scripted::Done {
            files: vec![(
                world.issue.join("summary.md"),
                "# Summary\n\nOne task landed.\n".to_owned(),
            )],
            text: "summarized".to_owned(),
        },
    );
    let mut runner = world.resumed_runner(harness, 1);
    assert_eq!(runner.run().expect("initial run"), RunStatus::Waiting);
    drop(runner);

    let question = world.issue.join("questions/01.md");
    let open = Document::read(&question).expect("question parses");
    assert_eq!(open.front.get("asked_by"), Some("approve-result"));
    assert_eq!(open.front.get("state"), Some("open"));

    let mut document = Document::read(&question).expect("question parses");
    document.front.set("answer", "no");
    document.front.set("state", "answered");
    document.write_atomic(&question).expect("answer written");

    let mut resumed = world.resumed_runner(FakeHarness::new(), 1);
    assert_eq!(resumed.run().expect("held run"), RunStatus::Blocked);
    drop(resumed);

    let held = world.run_md();
    assert_eq!(held.front.get("status"), Some("blocked"));
    assert_eq!(
        held.front.get("held_result"),
        Some("true"),
        "the `no` writes the durable held marker"
    );
    assert!(
        held.body.contains("| approve-result | - | 1 | held |"),
        "the result is recorded held, not approved:\n{}",
        held.body
    );
    assert!(
        !held.body.contains("| cleanup |"),
        "cleanup must not start on a held result:\n{}",
        held.body
    );
    assert!(
        !held.body.contains("| approve-result | - | 1 | done |"),
        "a `no` is never recorded as approval:\n{}",
        held.body
    );
    let held_rows = log_rows(&held);
    let answered = Document::read(&question).expect("question parses");
    assert_eq!(answered.front.get("state"), Some("consumed"));
    assert_eq!(answered.front.get("answer"), Some("no"));
    assert!(
        !world.issue.join("questions/02.md").exists(),
        "no new question is opened"
    );
    assert!(world.issue.join("summary.md").is_file());
    assert!(
        !world
            .git(&world.root, &["branch", "--list", &branch])
            .trim()
            .is_empty(),
        "the recorded branch is preserved"
    );
    assert!(worktree.path.is_dir(), "the worktree is preserved");
    let after_no_git = world.git_state();
    let after_no_question = fs::read(&question).expect("question bytes");

    // While the result is held, resuming must not run cleanup, ask a new
    // question or lose the marker.
    let mut still_held = world.resumed_runner(FakeHarness::new(), 1);
    assert_eq!(
        still_held.run().expect("resume while held"),
        RunStatus::Blocked
    );
    drop(still_held);
    let after_resume = world.run_md();
    assert_eq!(after_resume.front.get("held_result"), Some("true"));
    assert_eq!(log_rows(&after_resume), held_rows, "no row was appended");
    assert_eq!(world.git_state(), after_no_git, "nothing was cleaned up");
    assert_eq!(
        fs::read(&question).expect("question bytes"),
        after_no_question
    );
    assert!(!world.issue.join("questions/02.md").exists());

    let query = eligibility(&world.issue, 1).expect("eligibility");
    assert_eq!(
        query.approve_held_result,
        ApproveHeldResultEligibility::Eligible {
            gate: "approve-result".to_owned(),
        }
    );
    assert_eq!(
        held_result_eligibility(&world.issue).expect("run-scoped eligibility"),
        query.approve_held_result
    );

    let applied = held_applied(approve_held_result(&world.issue).expect("approve held result"));
    assert_eq!(applied.gate, "approve-result");
    assert!(
        applied.record.contains("approve-result")
            && applied.record.contains("held result approved"),
        "the approval names the gate and the hold: {}",
        applied.record
    );
    let after_approval = world.run_md();
    assert_eq!(
        after_approval.front.get("held_result"),
        None,
        "the later approval clears the held marker"
    );
    let answered = Document::read(&question).expect("question parses");
    assert_eq!(answered.front.get("state"), Some("consumed"));
    assert_eq!(
        answered.front.get("answer"),
        Some("no"),
        "the earlier `no` survives unchanged"
    );
    assert!(
        after_approval.body.contains(&applied.record),
        "the approval is durable in the record:\n{}",
        after_approval.body
    );
    assert!(
        after_approval
            .body
            .contains("| approve-result | - | 1 | done |"),
        "the later approval marks the result gate satisfied:\n{}",
        after_approval.body
    );
    assert!(
        !after_approval.body.contains("| cleanup |"),
        "the core action records the approval; the continuation runs cleanup:\n{}",
        after_approval.body
    );
    assert!(
        !world
            .git(&world.root, &["branch", "--list", &branch])
            .trim()
            .is_empty()
            && worktree.path.is_dir(),
        "cleanup has not run before the continuation"
    );
    assert!(!world.issue.join("questions/02.md").exists());
    let ApproveHeldResultEligibility::Refused { reason } =
        held_result_eligibility(&world.issue).expect("eligibility after approval")
    else {
        panic!("an approved result is no longer held");
    };
    assert!(reason.contains("held"), "{reason}");

    let mut cleanup = world.resumed_runner(FakeHarness::new(), 1);
    assert_eq!(cleanup.run().expect("cleanup run"), RunStatus::Done);
    drop(cleanup);
    let done = world.run_md();
    assert_eq!(done.front.get("status"), Some("done"));
    assert_eq!(done.front.get("held_result"), None);
    assert!(
        done.body.contains("| cleanup | - | 1 | done |"),
        "cleanup ran after the later approval:\n{}",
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
    assert!(
        world
            .git(&world.root, &["branch", "--list", &branch])
            .trim()
            .is_empty(),
        "cleanup deleted the merged task branch"
    );
    assert!(
        !worktree.path.exists(),
        "cleanup removed the merged worktree"
    );
    assert!(
        world.issue.join("summary.md").is_file(),
        "cleanup leaves the issue folder and summary alone"
    );
}

#[test]
fn held_result_approval_refuses_wrong_states_without_mutation() {
    let world = RepoWorld::new(&workflow(Some(2), HELD_TAIL));
    world.task(1, "First task");
    world.commit_fixture();

    // An ordinary blocked run: no durable held marker.
    world.write_run(
        "blocked",
        "| summary | - | 1 | done | 2026-01-01T00:01:00Z |\n\
         | approve-result | - | 1 | waiting | 2026-01-01T00:01:01Z |\n",
    );
    let reason = assert_held_refused_in_repo(&world, &["held"]);
    assert!(reason.contains("approve-result"), "{reason}");

    // A closed record refuses even if a stale marker somehow remains.
    world.write_run(
        "done",
        "| summary | - | 1 | done | 2026-01-01T00:01:00Z |\n\
         | approve-result | - | 1 | done | 2026-01-01T00:01:01Z |\n\
         | cleanup | - | 1 | done | 2026-01-01T00:01:02Z |\n",
    );
    set_run_held(&world.issue, true);
    let reason = assert_held_refused_in_repo(&world, &["closed"]);
    assert!(reason.contains("done"), "{reason}");

    // Cleanup that already started closes the approval door even while the
    // record is still open.
    world.write_run(
        "blocked",
        "| summary | - | 1 | done | 2026-01-01T00:01:00Z |\n\
         | approve-result | - | 1 | done | 2026-01-01T00:01:01Z |\n\
         | cleanup | - | 1 | done | 2026-01-01T00:01:02Z |\n",
    );
    set_run_held(&world.issue, true);
    let reason = assert_held_refused_in_repo(&world, &["cleanup"]);
    assert!(reason.contains("cleanup"), "{reason}");

    // An open question may not be bypassed by a held approval.
    world.write_run(
        "blocked",
        "| summary | - | 1 | done | 2026-01-01T00:01:00Z |\n\
         | approve-result | - | 1 | held | 2026-01-01T00:01:01Z |\n",
    );
    set_run_held(&world.issue, true);
    let questions = world.issue.join("questions");
    fs::create_dir_all(&questions).expect("questions folder");
    fs::write(
        questions.join("01.md"),
        "---\nkind: approve\nasked_by: approve-result\nstate: open\n---\n\n# Question 01\n",
    )
    .expect("open question");
    let reason = assert_held_refused_in_repo(&world, &["still open"]);
    assert!(reason.contains("question"), "{reason}");
}

#[test]
fn a_no_on_an_unrelated_question_is_not_a_held_result() {
    let world = RepoWorld::new(&workflow(Some(2), RESULT_GATE_TAIL));
    world.task(1, "First task");
    world.commit_fixture();
    let (_branch, _worktree) = world.seed_verified_merge(1, "blocked");

    let mut runner = world.resumed_runner(FakeHarness::new(), 1);
    assert_eq!(runner.run().expect("initial run"), RunStatus::Waiting);
    drop(runner);
    let question = world.issue.join("questions/01.md");
    assert_eq!(
        Document::read(&question)
            .expect("question parses")
            .front
            .get("asked_by"),
        Some("plan-gate"),
        "the unrelated question asked first"
    );
    let mut document = Document::read(&question).expect("question parses");
    document.front.set("answer", "no");
    document.front.set("state", "answered");
    document.write_atomic(&question).expect("answer written");

    let mut resumed = world.resumed_runner(FakeHarness::new(), 1);
    assert_eq!(resumed.run().expect("denied plan"), RunStatus::Blocked);
    drop(resumed);
    let run = world.run_md();
    assert_eq!(
        run.front.get("held_result"),
        None,
        "an unrelated question's `no` must not mark the result held"
    );
    assert!(
        run.body.contains("| plan-gate | - | 1 | blocked |"),
        "the unrelated rejection keeps the existing missing-edge block:\n{}",
        run.body
    );
    let repair = fs::read_to_string(world.issue.join("repairs/01.md")).expect("repair written");
    assert!(repair.contains("answer_no"), "{repair}");
    assert_eq!(
        Document::read(&question)
            .expect("question parses")
            .front
            .get("state"),
        Some("open"),
        "the unrelated rejection reopens the question rather than consuming it as a held result"
    );
}

#[test]
fn the_cleanup_dependency_names_a_non_canonical_result_gate() {
    let world = RepoWorld::new(&workflow(Some(2), RESULT_GATE_TAIL));
    world.task(1, "First task");
    world.commit_fixture();
    let (branch, worktree) = world.seed_verified_merge(1, "blocked");

    let mut runner = world.resumed_runner(FakeHarness::new(), 1);
    assert_eq!(runner.run().expect("initial run"), RunStatus::Waiting);
    drop(runner);
    let plan_question = world.issue.join("questions/01.md");
    let mut document = Document::read(&plan_question).expect("question parses");
    assert_eq!(document.front.get("asked_by"), Some("plan-gate"));
    document.front.set("answer", "yes");
    document.front.set("state", "answered");
    document
        .write_atomic(&plan_question)
        .expect("answer written");

    let mut harness = FakeHarness::new();
    harness.script(
        "summary",
        Scripted::Done {
            files: vec![(
                world.issue.join("summary.md"),
                "# Summary\n\nOne task landed.\n".to_owned(),
            )],
            text: "summarized".to_owned(),
        },
    );
    let mut resumed = world.resumed_runner(harness, 1);
    assert_eq!(resumed.run().expect("summary run"), RunStatus::Waiting);
    drop(resumed);
    let ship_question = world.issue.join("questions/02.md");
    let ship = Document::read(&ship_question).expect("result question parses");
    assert_eq!(
        ship.front.get("asked_by"),
        Some("ship-it"),
        "the question the cleanup waits for is the result gate"
    );
    let mut document = Document::read(&ship_question).expect("question parses");
    document.front.set("answer", "no");
    document.front.set("state", "answered");
    document
        .write_atomic(&ship_question)
        .expect("answer written");

    let mut held = world.resumed_runner(FakeHarness::new(), 1);
    assert_eq!(held.run().expect("held run"), RunStatus::Blocked);
    drop(held);
    let run = world.run_md();
    assert_eq!(run.front.get("held_result"), Some("true"));
    assert_eq!(
        held_result_eligibility(&world.issue).expect("held eligibility"),
        ApproveHeldResultEligibility::Eligible {
            gate: "ship-it".to_owned(),
        }
    );
    let applied = held_applied(approve_held_result(&world.issue).expect("approve held result"));
    assert_eq!(applied.gate, "ship-it");

    let mut cleanup = world.resumed_runner(FakeHarness::new(), 3);
    assert_eq!(cleanup.run().expect("cleanup run"), RunStatus::Done);
    drop(cleanup);
    let done = world.run_md();
    assert!(
        done.body.contains("| cleanup | - | 1 | done |"),
        "cleanup ran after approving the non-canonical gate:\n{}",
        done.body
    );
    assert!(
        world
            .git(&world.root, &["branch", "--list", &branch])
            .trim()
            .is_empty(),
        "the merged branch was cleaned"
    );
    assert!(!worktree.path.exists(), "the merged worktree was removed");
}

#[test]
fn without_a_cleanup_step_the_canonical_role_is_the_result_gate() {
    let world = World::new(&workflow(Some(2), QUESTION_TAIL));
    world.task(1, "First task");
    world.run_reviewed(1, RunStatus::Waiting);
    let question = world.issue.join("questions/01.md");
    let mut document = Document::read(&question).expect("question parses");
    assert_eq!(document.front.get("asked_by"), Some("approve-result"));
    document.front.set("answer", "no");
    document.front.set("state", "answered");
    document.write_atomic(&question).expect("answer written");

    let mut resumed = world.resumed_runner(FakeHarness::new(), 1);
    assert_eq!(resumed.run().expect("held run"), RunStatus::Blocked);
    drop(resumed);
    let run = world.run_md();
    assert_eq!(run.front.get("held_result"), Some("true"));
    assert!(
        !run.body.contains("| cleanup |"),
        "a workflow without cleanup has nothing to clean:\n{}",
        run.body
    );
    assert_eq!(
        held_result_eligibility(&world.issue).expect("held eligibility"),
        ApproveHeldResultEligibility::Eligible {
            gate: "approve-result".to_owned(),
        }
    );
    let applied = held_applied(approve_held_result(&world.issue).expect("approve held result"));
    assert_eq!(applied.gate, "approve-result");
    let mut done = world.resumed_runner(FakeHarness::new(), 1);
    assert_eq!(done.run().expect("approved run"), RunStatus::Done);
    drop(done);
    let done = world.run_md();
    assert_eq!(done.front.get("status"), Some("done"));
    assert_eq!(done.front.get("held_result"), None);
    assert!(
        done.body.contains("| approve-result | - | 1 | done |"),
        "{}",
        done.body
    );
}

#[test]
fn an_unknown_answer_at_the_result_gate_never_holds_or_approves() {
    let world = World::new(&workflow(Some(2), QUESTION_TAIL));
    world.task(1, "First task");
    world.run_reviewed(1, RunStatus::Waiting);
    let question = world.issue.join("questions/01.md");
    let mut document = Document::read(&question).expect("question parses");
    document.front.set("answer", "maybe");
    document.front.set("state", "answered");
    document.write_atomic(&question).expect("answer written");

    let mut resumed = world.resumed_runner(FakeHarness::new(), 1);
    assert_eq!(resumed.run().expect("unknown answer"), RunStatus::Blocked);
    drop(resumed);
    let run = world.run_md();
    assert_eq!(
        run.front.get("held_result"),
        None,
        "an unknown answer is neither approval nor a held result"
    );
    assert!(
        !run.body.contains("| approve-result | - | 1 | done |")
            && !run.body.contains("| approve-result | - | 1 | held |"),
        "{}",
        run.body
    );
    let repair = fs::read_to_string(world.issue.join("repairs/01.md")).expect("repair written");
    assert!(repair.contains("neither yes"), "{repair}");

    let before = snapshot(&world.issue);
    let ApproveHeldResultOutcome::Refused { reason } =
        approve_held_result(&world.issue).expect("held approval")
    else {
        panic!("an unknown answer must not leave a result approvable");
    };
    assert!(reason.contains("held"), "{reason}");
    assert_eq!(snapshot(&world.issue), before, "the refusal wrote nothing");
}

/// RSK-06: a `running:` field left behind by a crashed engine (no live process
/// holds the run lock) must not block a review action. Only a live holder —
/// here the runner kept alive in the earlier tests — makes it trustworthy.
#[test]
fn a_stale_running_merge_marker_does_not_block_request_changes() {
    let tail = format!("{STOP_TAIL}\n{MERGE_AFTER_STOP_TAIL}");
    let world = RepoWorld::new(&workflow(Some(2), &tail));
    world.task(1, "Merge in flight");
    world.commit_fixture();

    let harness = script_reviewed_harness(&world.issue, 1);
    let mut runner = world.runner(harness, 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    // The process from which the marker came is gone: the lock is released and
    // `run.md` still says `running: merge@01`.
    drop(runner);
    let mut document = Document::read(world.issue.join("run.md")).expect("run.md parses");
    document.front.set("running", "merge@01");
    document
        .write_atomic(world.issue.join("run.md"))
        .expect("run.md written");

    let query = eligibility(&world.issue, 1).expect("eligibility");
    assert!(
        matches!(
            query.request_changes,
            RequestChangesEligibility::Eligible { .. }
        ),
        "a stale merge marker must not block Request changes: {query:?}"
    );
    let applied =
        applied(request_changes(&world.issue, 1, "Fix it.").expect("request changes applies"));
    assert_eq!(applied.round, 1);
    assert_eq!(applied.target, "code");
}

/// The opposite half of RSK-06: while a live runner holds the run lock, its
/// `running:` merge turn is still refused.
#[test]
fn a_live_runner_holding_the_lock_makes_running_merge_refuse() {
    let tail = format!("{STOP_TAIL}\n{MERGE_AFTER_STOP_TAIL}");
    let world = RepoWorld::new(&workflow(Some(2), &tail));
    world.task(1, "Merge in flight");
    world.commit_fixture();

    let harness = script_reviewed_harness(&world.issue, 1);
    let mut runner = world.runner(harness, 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let mut document = Document::read(world.issue.join("run.md")).expect("run.md parses");
    document.front.set("running", "merge@01");
    document
        .write_atomic(world.issue.join("run.md"))
        .expect("run.md written");

    // `runner` is still alive and holds the run lock, so the marker is live.
    assert_refused_without_mutation(&world.issue, 1, "Fix it.", &["merge", "in flight"]);
    drop(runner);
}
