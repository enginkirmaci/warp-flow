//! Probe: ADR-0031 / ADR-0032 record-integrity guarantees.
//!
//! These tests pin the engine's trust boundaries end to end: a task counts as
//! settled only through a verified merge, cleanup never removes a branch on an
//! unverified `resolved`, answers are bound to the recorded question path and
//! nonce, pin digests are recorded and enforced, and the opening/closing
//! record commits are durable obligations retried after a failure or crash.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use warp_flow_core::artifact::{Document, FrontMatter, Issue, Status};
use warp_flow_core::control::{Control, KeepGoing, Signal};
use warp_flow_core::graph::Workflow;
use warp_flow_core::harness::{FakeHarness, Harness, Scripted, StepOutcome, StepRequest};
use warp_flow_core::hash::sha256_hex;
use warp_flow_core::isolation::Policy;
use warp_flow_core::layout;
use warp_flow_core::prepare::prepare;
use warp_flow_core::run::{
    MemoryLog, ResumeReason, RunStatus, Runner, RunnerConfig, is_closed_record,
};
use warp_flow_core::worktree::{Repo, TaskWorktree};

/// A temp directory that removes itself. The engine has no dev-dependencies.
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
            "warp-flow-trust-probe-{}-{nanos}-{}",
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

/// A temp repository holding the issue folder `.scratch/demo`.
struct World {
    _dir: ScratchDir,
    root: PathBuf,
    issue: PathBuf,
}

impl World {
    fn new(workflow: &str) -> Self {
        let dir = ScratchDir::new();
        let root = dir.path().join("repo");
        let issue = root.join(".scratch/demo");
        fs::create_dir_all(issue.join("issues")).expect("issue folder");
        fs::write(issue.join("spec.md"), "# Spec\n").expect("spec");
        fs::write(layout::pinned_workflow(&issue), workflow).expect("workflow.toml");
        Self {
            _dir: dir,
            root,
            issue,
        }
    }

    fn task(&self, number: u32, title: &str, status: &str) -> PathBuf {
        let path = self
            .issue
            .join("issues")
            .join(format!("{number:02}-task.md"));
        fs::write(
            &path,
            format!(
                "# {number:02}: {title}\n\n\
                 **What to build:** a thing.\n\
                 **Blocked by:** None\n\
                 **Status:** {status}\n\
                 **Category:** feature\n\n\
                 - [ ] done\n"
            ),
        )
        .expect("task file");
        path
    }

    fn git_repo(&self) {
        init_repository(&self.root);
        self.commit_all("probe fixture");
    }

    fn commit_all(&self, message: &str) {
        run_git(&self.root, &["add", "-A"]);
        run_git(&self.root, &["commit", "--quiet", "-m", message]);
    }

    fn workflow(&self) -> Workflow {
        Workflow::read(layout::pinned_workflow(&self.issue)).expect("workflow parses")
    }

    fn repo(&self) -> Repo {
        Repo::open(&self.root).expect("repo opens")
    }

    fn repo_config<H>(&self, harness: H) -> RunnerConfig<H>
    where
        H: Harness + Clone + Send + Sync + 'static,
    {
        let mut config = RunnerConfig::new(self.issue.clone(), self.workflow(), harness);
        config.workdir = self.root.clone();
        config.repo = Some(self.repo());
        config.log = Box::new(MemoryLog::new());
        config
    }

    fn plain_config<H>(&self, harness: H) -> RunnerConfig<H>
    where
        H: Harness + Clone + Send + Sync + 'static,
    {
        let mut config = RunnerConfig::new(self.issue.clone(), self.workflow(), harness);
        config.workdir = self.root.clone();
        config.log = Box::new(MemoryLog::new());
        config
    }

    fn run_md(&self) -> Document {
        Document::read(self.issue.join("run.md")).expect("run.md parses")
    }

    fn repairs(&self) -> Vec<String> {
        let mut repairs = Vec::new();
        let Ok(entries) = fs::read_dir(self.issue.join("repairs")) else {
            return repairs;
        };
        for entry in entries.flatten() {
            if let Ok(text) = fs::read_to_string(entry.path()) {
                repairs.push(text);
            }
        }
        repairs
    }
}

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

fn init_repository(root: &Path) {
    fs::create_dir_all(root).expect("repository directory");
    run_git(root, &["init", "--initial-branch=main", "--quiet"]);
    run_git(root, &["config", "user.email", "probe@example.com"]);
    run_git(root, &["config", "user.name", "Trust Probe"]);
    run_git(root, &["config", "commit.gpgsign", "false"]);
    fs::write(root.join("readme.md"), "probe\n").expect("readme");
    run_git(root, &["add", "readme.md"]);
    run_git(root, &["commit", "--quiet", "-m", "first"]);
}

/// Create the task's worktree and branch, record the branch on the task file,
/// and commit one file on the branch. The main checkout is left with the
/// branch-record change uncommitted for the caller to commit.
fn make_task_worktree(world: &World, number: u32) -> (String, TaskWorktree) {
    let repo = world.repo();
    let opened = Issue::open(&world.issue).expect("issue opens");
    let task = opened.task(number).expect("the task exists");
    let worktree = TaskWorktree::create(&repo, task).expect("worktree created");
    let branch = worktree.branch.clone();
    Issue::open(&world.issue)
        .expect("issue opens")
        .set_branch(number, &branch)
        .expect("branch recorded");
    let name = format!("feature-{number:02}.txt");
    fs::write(worktree.path.join(&name), "work\n").expect("feature file");
    run_git(&worktree.path, &["add", &name]);
    run_git(&worktree.path, &["commit", "--quiet", "-m", "task work"]);
    (branch, worktree)
}

/// Squash the branch into `main` with the engine's merge message and trailers.
/// `trailer` is the `Flow-Branch` value (the real run writes the branch name).
fn squash_land(world: &World, branch: &str, number: u32, trailer: &str) -> String {
    let tip = run_git(&world.root, &["rev-parse", branch])
        .trim()
        .to_owned();
    run_git(&world.root, &["merge", "--squash", "--quiet", branch]);
    let message = format!(
        "flow: merge task {number:02} ({trailer})\n\nSquashed task branch `{branch}` at \
         {tip}.\n\nFlow-Branch: {trailer}\nFlow-Tip: {tip}\n"
    );
    run_git(&world.root, &["commit", "--quiet", "-m", &message]);
    run_git(&world.root, &["rev-parse", "HEAD"])
        .trim()
        .to_owned()
}

/// Write a `run.md` record with the given status and log rows.
fn seed_run(world: &World, status: &str, rows: &str) {
    let mut front = FrontMatter::new();
    front.set("issue", "demo");
    front.set("workflow", "implement");
    front.set("revision", "1");
    front.set("max_attempts", "2");
    front.set("status", status);
    front.set("started", "2026-01-01T00:00:00Z");
    front.set("updated", "2026-01-01T00:00:01Z");
    let body = format!(
        "# Run: implement\n\n**Issue:** `{}`\n\n## Log\n\n\
         | Step | Task | Attempt | Outcome | At |\n\
         | --- | --- | --- | --- | --- |\n{rows}",
        world.issue.display()
    );
    Document::new(front, body)
        .write_atomic(world.issue.join("run.md"))
        .expect("run.md written");
}

fn list_branch(world: &World, branch: &str) -> String {
    run_git(&world.root, &["branch", "--list", branch])
}

const CLEANUP_ONLY_WORKFLOW: &str = r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "cleanup"
kind = "cleanup"
"#;

const MERGE_CLEANUP_WORKFLOW: &str = r#"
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

const CODE_MERGE_CLEANUP_WORKFLOW: &str = r#"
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

[[step]]
id = "cleanup"
kind = "cleanup"
depends_on = ["merge"]
"#;

#[derive(Clone)]
struct CommittingHarness;

impl Harness for CommittingHarness {
    fn run(&mut self, request: &StepRequest) -> warp_flow_core::Result<StepOutcome> {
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

/// A control that pauses at the first step boundary, so a test can inspect the
/// record after a load-time reconciliation without letting the next step run.
struct PauseAtBoundary;

impl Control for PauseAtBoundary {
    fn check(&mut self) -> Signal {
        Signal::Pause
    }
}

// ---------------------------------------------------------------------------
// (1) resolved without a verified merge is not settled
// ---------------------------------------------------------------------------

#[test]
fn resolved_tasks_without_a_verified_merge_are_reopened_and_keep_their_branch() {
    for case in ["no-merged", "forged-merged", "wrong-trailer", "not-on-main"] {
        let world = World::new(CLEANUP_ONLY_WORKFLOW);
        world.task(1, "First task", "ready-for-agent");
        world.git_repo();
        let (branch, worktree) = make_task_worktree(&world, 1);
        world.commit_all("record branch");

        match case {
            "no-merged" => {
                Issue::open(&world.issue)
                    .expect("issue opens")
                    .set_status(1, Status::Resolved)
                    .expect("status set");
            }
            "forged-merged" => {
                let mut issue = Issue::open(&world.issue).expect("issue opens");
                issue
                    .set_merged(1, "deadbeefdeadbeefdeadbeefdeadbeefdeadbeef")
                    .expect("merged set");
                issue.set_status(1, Status::Resolved).expect("status set");
            }
            "wrong-trailer" => {
                let banned = "agent/not-this-branch";
                let landed = squash_land(&world, &branch, 1, banned);
                let mut issue = Issue::open(&world.issue).expect("issue opens");
                issue.set_merged(1, &landed).expect("merged set");
                issue.set_status(1, Status::Resolved).expect("status set");
            }
            "not-on-main" => {
                let message = format!("unlanded work\n\nFlow-Branch: {branch}\n");
                run_git(
                    &worktree.path,
                    &["commit", "--allow-empty", "--quiet", "-m", &message],
                );
                let tip = run_git(&worktree.path, &["rev-parse", "HEAD"])
                    .trim()
                    .to_owned();
                let mut issue = Issue::open(&world.issue).expect("issue opens");
                issue.set_merged(1, &tip).expect("merged set");
                issue.set_status(1, Status::Resolved).expect("status set");
            }
            _ => unreachable!(),
        }
        world.commit_all("resolved state");

        let mut runner = Runner::new(world.repo_config(FakeHarness::new())).expect("runner builds");
        assert_eq!(runner.run().expect("run"), RunStatus::Done, "case {case}");
        drop(runner);

        let issue = Issue::open(&world.issue).expect("issue reopens");
        assert_eq!(
            issue.task(1).expect("task 1").status,
            Status::ReadyForAgent,
            "case {case}: an unverified resolved task is reopened"
        );
        let repairs = world.repairs();
        assert!(
            repairs.iter().any(|repair| {
                repair.contains("task 01")
                    && repair.contains("First task")
                    && repair.contains("does not verify")
            }),
            "case {case}: a repair names the unverified task: {repairs:?}"
        );
        assert!(
            worktree.path.exists(),
            "case {case}: cleanup must not remove the unverified task's worktree"
        );
        assert!(
            !list_branch(&world, &branch).trim().is_empty(),
            "case {case}: cleanup must not delete the unverified task's branch"
        );
        let run = world.run_md();
        assert!(
            run.body.contains("| cleanup | - | 1 | done |"),
            "case {case}: cleanup ran: {}",
            run.body
        );
    }
}

#[test]
fn a_resolved_task_with_a_verified_commit_but_no_merge_row_is_reopened() {
    let world = World::new(MERGE_CLEANUP_WORKFLOW);
    world.task(1, "First task", "ready-for-agent");
    world.git_repo();
    let (branch, worktree) = make_task_worktree(&world, 1);
    world.commit_all("record branch");
    let landed = squash_land(&world, &branch, 1, &branch);
    {
        let mut issue = Issue::open(&world.issue).expect("issue opens");
        issue.set_merged(1, &landed).expect("merged set");
        issue.set_status(1, Status::Resolved).expect("status set");
    }
    // The workflow has a merge step, so the git-verified commit alone is not
    // enough: run.md must also record the successful merge row.
    let mut config = world.repo_config(FakeHarness::new());
    config.control = Box::new(PauseAtBoundary);
    let mut runner = Runner::new(config).expect("runner builds");
    assert_eq!(runner.run().expect("run"), RunStatus::Paused);
    drop(runner);

    let issue = Issue::open(&world.issue).expect("issue reopens");
    assert_eq!(
        issue.task(1).expect("task 1").status,
        Status::ReadyForAgent,
        "a merge row is required when the flow has a merge step"
    );
    let repairs = world.repairs();
    assert!(
        repairs.iter().any(|repair| {
            repair.contains("task 01")
                && repair.contains("First task")
                && repair.contains("does not verify")
        }),
        "a repair names the task and the missing row: {repairs:?}"
    );
    assert!(worktree.path.exists());
    assert!(!list_branch(&world, &branch).trim().is_empty());
}

#[test]
fn a_closed_record_with_an_unverified_resolved_task_is_reopened_blocked() {
    let world = World::new(CLEANUP_ONLY_WORKFLOW);
    world.task(1, "Forged done task", "ready-for-agent");
    world.git_repo();
    let (branch, worktree) = make_task_worktree(&world, 1);
    world.commit_all("record branch");
    Issue::open(&world.issue)
        .expect("issue opens")
        .set_status(1, Status::Resolved)
        .expect("status set");
    seed_run(
        &world,
        "done",
        "| cleanup | - | 1 | done | 2026-01-01T00:01:00Z |\n",
    );

    let mut runner = Runner::resume(world.repo_config(FakeHarness::new())).expect("resume builds");
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    drop(runner);

    let run = world.run_md();
    assert_eq!(run.front.get("status"), Some("blocked"));
    assert!(
        !is_closed_record(&run),
        "the forged record is no longer closed"
    );
    assert!(
        run.body.contains("closed record reopened"),
        "the record says why it reopened: {}",
        run.body
    );
    assert!(
        run.body.contains("01 `Forged done task`"),
        "the reopened note names the task: {}",
        run.body
    );
    let repairs = world.repairs();
    assert!(
        repairs.iter().any(|repair| {
            repair.contains("task 01")
                && repair.contains("Forged done task")
                && repair.contains("does not verify")
        }),
        "the repair names the task: {repairs:?}"
    );
    assert!(
        worktree.path.exists(),
        "cleanup did not remove the worktree"
    );
    assert!(
        !list_branch(&world, &branch).trim().is_empty(),
        "cleanup did not delete the branch"
    );
}

// ---------------------------------------------------------------------------
// (2) a verified merge settles; cleanup removes it; forged rows do not count
// ---------------------------------------------------------------------------

#[test]
fn a_real_verified_merge_settles_and_cleanup_removes_branch_and_worktree() {
    let world = World::new(CODE_MERGE_CLEANUP_WORKFLOW);
    world.task(1, "First task", "ready-for-agent");
    world.git_repo();

    let mut runner = Runner::new(world.repo_config(CommittingHarness)).expect("runner builds");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    drop(runner);

    let issue = Issue::open(&world.issue).expect("issue reopens");
    let task = issue.task(1).expect("task 1");
    assert_eq!(task.status, Status::Resolved);
    let branch = task.branch.clone().expect("branch recorded");
    let merged = task.merged.clone().expect("merged recorded");
    let message = run_git(&world.root, &["log", "-1", "--format=%B", &merged]);
    assert!(
        message.contains(&format!("Flow-Branch: {branch}")),
        "the landed commit carries the branch trailer: {message}"
    );
    let worktree_path = warp_flow_core::worktree::path_for_branch(&world.root, &branch);
    assert!(
        !worktree_path.exists(),
        "cleanup removed the verified task's worktree"
    );
    assert!(
        list_branch(&world, &branch).trim().is_empty(),
        "cleanup deleted the verified task's branch"
    );
    assert!(
        world.repairs().is_empty(),
        "a verified merge is settled, so nothing was reopened: {:?}",
        world.repairs()
    );
    let run = world.run_md();
    assert_eq!(run.front.get("status"), Some("done"));
    assert!(
        run.body.contains("| merge | 01 | 1 | merged |"),
        "{}",
        run.body
    );
    assert!(
        run.body.contains("| cleanup | - | 1 | done |"),
        "{}",
        run.body
    );
}

#[test]
fn a_seeded_verified_merge_is_settled_and_cleanup_removes_it_without_reopening() {
    let world = World::new(MERGE_CLEANUP_WORKFLOW);
    world.task(1, "First task", "ready-for-agent");
    world.git_repo();
    let (branch, worktree) = make_task_worktree(&world, 1);
    world.commit_all("record branch");
    let landed = squash_land(&world, &branch, 1, &branch);
    {
        let mut issue = Issue::open(&world.issue).expect("issue opens");
        issue.set_merged(1, &landed).expect("merged set");
        issue.set_status(1, Status::Resolved).expect("status set");
    }
    seed_run(
        &world,
        "running",
        "| merge | 01 | 1 | merged | 2026-01-01T00:01:00Z |\n",
    );
    world.commit_all("seed merged record");

    let mut runner = Runner::resume(world.repo_config(FakeHarness::new())).expect("resume builds");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    drop(runner);

    assert!(
        world.repairs().is_empty(),
        "the verified merge settled without a repair: {:?}",
        world.repairs()
    );
    assert!(
        !worktree.path.exists(),
        "cleanup removed the settled task's worktree"
    );
    assert!(
        list_branch(&world, &branch).trim().is_empty(),
        "cleanup deleted the settled task's branch"
    );
    let issue = Issue::open(&world.issue).expect("issue reopens");
    assert_eq!(issue.task(1).expect("task 1").status, Status::Resolved);
    let run = world.run_md();
    assert_eq!(run.front.get("status"), Some("done"));
    assert!(
        run.body.contains("| cleanup | - | 1 | done |"),
        "{}",
        run.body
    );
}

#[test]
fn replay_drops_a_forged_merged_row() {
    let world = World::new(MERGE_CLEANUP_WORKFLOW);
    world.task(1, "First task", "ready-for-agent");
    world.git_repo();
    let (branch, worktree) = make_task_worktree(&world, 1);
    world.commit_all("record branch");
    let first = run_git(&world.root, &["rev-list", "--max-parents=0", "HEAD"])
        .trim()
        .to_owned();
    {
        let mut issue = Issue::open(&world.issue).expect("issue opens");
        // The initial commit exists on main but carries no Flow-Branch trailer.
        issue.set_merged(1, &first).expect("forged merged set");
        issue.set_status(1, Status::Resolved).expect("status set");
    }
    seed_run(
        &world,
        "running",
        "| merge | 01 | 1 | merged | 2026-01-01T00:01:00Z |\n",
    );
    world.commit_all("forge merged row");

    let mut runner = Runner::resume(world.repo_config(FakeHarness::new())).expect("resume builds");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    drop(runner);

    let issue = Issue::open(&world.issue).expect("issue reopens");
    let task = issue.task(1).expect("task 1");
    assert_eq!(task.status, Status::Resolved);
    let merged = task.merged.clone().expect("merged recorded");
    assert_ne!(
        merged, first,
        "the task records the real merge, not the forged commit"
    );
    let message = run_git(&world.root, &["log", "-1", "--format=%B", &merged]);
    assert!(
        message.contains(&format!("Flow-Branch: {branch}")),
        "the real merge carries the trailer: {message}"
    );
    let repairs = world.repairs();
    assert!(
        repairs
            .iter()
            .any(|repair| { repair.contains("task 01") && repair.contains("does not verify") }),
        "the forged row's task was reopened before the merge ran: {repairs:?}"
    );
    assert!(
        !worktree.path.exists(),
        "cleanup removed the verified worktree"
    );
    assert!(list_branch(&world, &branch).trim().is_empty());
    let run = world.run_md();
    assert!(
        run.body.matches("| merge | 01 |").count() >= 2,
        "the merge step ran again after the forged row was dropped: {}",
        run.body
    );
}

// ---------------------------------------------------------------------------
// (3) answer binding: recorded path + nonce
// ---------------------------------------------------------------------------

const QUESTION_WORKFLOW: &str = r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "approve-plan"
kind = "question"
"#;

const TYPED_QUESTION_WORKFLOW: &str = r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "approve-plan"
kind = "question"
ask = "text"
"#;

const HARNESS_ASK_WORKFLOW: &str = r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
produces = "code.md"
"#;

fn valid_nonce(nonce: &str) -> bool {
    (8..=64).contains(&nonce.len()) && nonce.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn waiting_plain(workflow: &str) -> World {
    let world = World::new(workflow);
    let mut runner = Runner::new(world.plain_config(FakeHarness::new())).expect("runner builds");
    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    world
}

#[test]
fn a_question_step_records_its_path_and_nonce_and_ignores_another_file() {
    let world = waiting_plain(QUESTION_WORKFLOW);
    let run = world.run_md();
    assert_eq!(
        run.front.get("waiting_question"),
        Some("questions/01.md"),
        "{:?}",
        run.front
    );
    let nonce = run
        .front
        .get("waiting_nonce")
        .expect("waiting_nonce recorded")
        .to_owned();
    assert!(
        valid_nonce(&nonce),
        "the nonce looks engine-generated: {nonce}"
    );
    let question_path = world.issue.join("questions/01.md");
    let question = Document::read(&question_path).expect("question parses");
    assert_eq!(question.front.get("nonce"), Some(nonce.as_str()));
    assert_eq!(question.front.get("state"), Some("open"));
    assert_eq!(question.front.get("asked_by"), Some("approve-plan"));

    // Another answered file — even one naming the same step and copying the
    // nonce — does not count while the record binds questions/01.md.
    fs::write(
        world.issue.join("questions/02.md"),
        format!(
            "---\nkind: approve\nasked_by: approve-plan\nstate: answered\nanswer: yes\n\
             nonce: {nonce}\n---\n\n# Planted\n"
        ),
    )
    .expect("planted answer");
    let mut runner = Runner::resume(world.plain_config(FakeHarness::new())).expect("resume builds");
    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    drop(runner);
    assert!(
        !world
            .run_md()
            .body
            .contains("| approve-plan | - | 1 | done |"),
        "the newer file did not answer the bound question"
    );
    assert!(
        world.run_md().front.get("waiting_question") == Some("questions/01.md"),
        "the binding still names the recorded file"
    );

    // The recorded path with the recorded nonce is accepted.
    let mut question = Document::read(&question_path).expect("question parses");
    question.front.set("answer", "yes");
    question.front.set("state", "answered");
    question
        .write_atomic(&question_path)
        .expect("answer written");
    let mut runner = Runner::resume(world.plain_config(FakeHarness::new())).expect("resume builds");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    drop(runner);
    assert!(
        world
            .run_md()
            .body
            .contains("| approve-plan | - | 1 | done |"),
        "{}",
        world.run_md().body
    );
    let question = Document::read(&question_path).expect("question parses");
    assert_eq!(question.front.get("state"), Some("consumed"));
}

#[test]
fn a_wrong_or_missing_nonce_on_the_recorded_question_is_refused() {
    for (label, nonce) in [("wrong", Some("deadbeefdeadbeef")), ("missing", None)] {
        let world = waiting_plain(QUESTION_WORKFLOW);
        let old_nonce = world
            .run_md()
            .front
            .get("waiting_nonce")
            .expect("nonce")
            .to_owned();
        let path = world.issue.join("questions/01.md");
        let mut question = Document::read(&path).expect("question parses");
        match nonce {
            Some(value) => question.front.set("nonce", value),
            None => question.front.remove("nonce"),
        }
        question.front.set("answer", "yes");
        question.front.set("state", "answered");
        question.write_atomic(&path).expect("tampered answer");

        let mut runner =
            Runner::resume(world.plain_config(FakeHarness::new())).expect("resume builds");
        assert_eq!(runner.run().expect("run"), RunStatus::Waiting, "{label}");
        drop(runner);
        assert!(
            !world
                .run_md()
                .body
                .contains("| approve-plan | - | 1 | done |"),
            "{label}: a tampered nonce is not accepted as the answer"
        );
        assert!(
            world.issue.join("questions/02.md").is_file(),
            "{label}: the step asks a fresh question instead of reading the tampered file"
        );
        let fresh = Document::read(world.issue.join("questions/02.md")).expect("fresh question");
        let fresh_nonce = fresh.front.get("nonce").expect("fresh nonce");
        assert!(valid_nonce(fresh_nonce), "{label}: fresh nonce shape");
        assert_ne!(
            fresh_nonce, old_nonce,
            "{label}: the re-ask uses a fresh nonce"
        );
        assert_eq!(fresh.front.get("state"), Some("open"));
        assert_eq!(
            world.run_md().front.get("waiting_question"),
            Some("questions/02.md"),
            "{label}: the record binds the fresh question"
        );
    }
}

#[test]
fn a_legacy_record_without_the_binding_falls_back_to_the_newest_file() {
    let world = waiting_plain(QUESTION_WORKFLOW);
    let mut run = world.run_md();
    run.front.remove("waiting_question");
    run.front.remove("waiting_nonce");
    run.write_atomic(world.issue.join("run.md"))
        .expect("legacy run.md");
    let path = world.issue.join("questions/01.md");
    let mut question = Document::read(&path).expect("question parses");
    question.front.remove("nonce");
    question.front.set("answer", "yes");
    question.front.set("state", "answered");
    question.write_atomic(&path).expect("answer written");

    let mut runner = Runner::resume(world.plain_config(FakeHarness::new())).expect("resume builds");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    drop(runner);
    assert!(
        world
            .run_md()
            .body
            .contains("| approve-plan | - | 1 | done |"),
        "{}",
        world.run_md().body
    );
}

#[test]
fn a_traversing_recorded_question_path_is_refused() {
    let world = waiting_plain(QUESTION_WORKFLOW);
    let old_nonce = world
        .run_md()
        .front
        .get("waiting_nonce")
        .expect("nonce")
        .to_owned();
    let mut run = world.run_md();
    run.front.set("waiting_question", "../outside-answer.md");
    run.write_atomic(world.issue.join("run.md"))
        .expect("traversing run.md");
    let outside = world.root.join(".scratch/outside-answer.md");
    fs::write(
        &outside,
        format!(
            "---\nkind: approve\nasked_by: approve-plan\nstate: answered\nanswer: yes\n\
             nonce: {old_nonce}\n---\n\n# Outside\n"
        ),
    )
    .expect("outside answer");

    let mut runner = Runner::resume(world.plain_config(FakeHarness::new())).expect("resume builds");
    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    drop(runner);
    assert!(
        !world
            .run_md()
            .body
            .contains("| approve-plan | - | 1 | done |"),
        "a traversing path is never read as the answer"
    );
    assert!(
        world.issue.join("questions/02.md").is_file(),
        "the step asks a fresh in-folder question"
    );
    assert_eq!(
        world.run_md().front.get("waiting_question"),
        Some("questions/02.md"),
        "the binding is replaced with an in-folder path"
    );
    let outside_doc = Document::read(&outside).expect("outside parses");
    assert_eq!(outside_doc.front.get("state"), Some("answered"));
}

#[test]
fn a_typed_question_uses_the_same_path_and_nonce_binding() {
    let world = waiting_plain(TYPED_QUESTION_WORKFLOW);
    let run = world.run_md();
    let nonce = run
        .front
        .get("waiting_nonce")
        .expect("waiting_nonce recorded")
        .to_owned();
    let path = world.issue.join("questions/01.md");
    let question = Document::read(&path).expect("question parses");
    assert_eq!(question.front.get("kind"), Some("text"));
    assert_eq!(question.front.get("nonce"), Some(nonce.as_str()));

    let mut question = Document::read(&path).expect("question parses");
    question.front.set("answer", "ship it");
    question.front.set("state", "answered");
    question.write_atomic(&path).expect("answer written");
    let mut runner = Runner::resume(world.plain_config(FakeHarness::new())).expect("resume builds");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    drop(runner);
    assert!(
        world
            .run_md()
            .body
            .contains("| approve-plan | - | 1 | done |"),
        "{}",
        world.run_md().body
    );
    let question = Document::read(&path).expect("question parses");
    assert_eq!(question.front.get("state"), Some("consumed"));
}

#[test]
fn a_harness_ask_is_adopted_with_a_fresh_nonce_and_reads_a_bound_answer() {
    let world = World::new(HARNESS_ASK_WORKFLOW);
    let ask_path = world.issue.join("questions/ask-code.md");
    let mut harness = FakeHarness::new();
    harness.script(
        "code",
        Scripted::Done {
            files: vec![(
                ask_path.clone(),
                "---\nkind: question\nasked_by: code\nstate: open\n\
                 nonce: aaaaaaaaaaaaaaaa\n---\n\n# Question: may it block?\n"
                    .to_owned(),
            )],
            text: "asked".to_owned(),
        },
    );
    let mut runner = Runner::new(world.plain_config(harness)).expect("runner builds");
    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    drop(runner);

    let run = world.run_md();
    assert_eq!(
        run.front.get("waiting_question"),
        Some("questions/ask-code.md")
    );
    let nonce = run
        .front
        .get("waiting_nonce")
        .expect("waiting_nonce recorded")
        .to_owned();
    assert!(valid_nonce(&nonce), "the adopted nonce is engine-shaped");
    let question = Document::read(&ask_path).expect("question parses");
    assert_eq!(question.front.get("nonce"), Some(nonce.as_str()));
    assert_ne!(
        question.front.get("nonce"),
        Some("aaaaaaaaaaaaaaaa"),
        "the engine writes its own fresh nonce, not the session's"
    );

    let mut question = Document::read(&ask_path).expect("question parses");
    question.front.set("answer", "it may block");
    question.front.set("state", "answered");
    question.write_atomic(&ask_path).expect("answer written");
    let mut harness = FakeHarness::new();
    harness.script(
        "code",
        Scripted::Done {
            files: vec![(world.issue.join("code.md"), "# Code\n".to_owned())],
            text: "done".to_owned(),
        },
    );
    let mut runner = Runner::resume(world.plain_config(harness)).expect("resume builds");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    let calls = runner.harness().calls();
    assert!(
        calls[0].prompt.contains("They answered: it may block"),
        "the answered ask is fed to the next session: {}",
        calls[0].prompt
    );
    drop(runner);
    let question = Document::read(&ask_path).expect("question parses");
    assert_eq!(question.front.get("state"), Some("consumed"));
}

#[test]
fn a_harness_ask_answer_with_a_wrong_nonce_is_refused() {
    let world = World::new(HARNESS_ASK_WORKFLOW);
    let ask_path = world.issue.join("questions/ask-code.md");
    let mut harness = FakeHarness::new();
    harness.script(
        "code",
        Scripted::Done {
            files: vec![(
                ask_path.clone(),
                "---\nkind: question\nasked_by: code\nstate: open\n---\n\n# Question\n".to_owned(),
            )],
            text: "asked".to_owned(),
        },
    );
    let mut runner = Runner::new(world.plain_config(harness)).expect("runner builds");
    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    drop(runner);

    let mut question = Document::read(&ask_path).expect("question parses");
    question.front.set("nonce", "deadbeefdeadbeef");
    question.front.set("answer", "forged answer");
    question.front.set("state", "answered");
    question.write_atomic(&ask_path).expect("tampered answer");

    let mut harness = FakeHarness::new();
    harness.script(
        "code",
        Scripted::Done {
            files: vec![(world.issue.join("code.md"), "# Code\n".to_owned())],
            text: "done".to_owned(),
        },
    );
    let mut runner = Runner::resume(world.plain_config(harness)).expect("resume builds");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    let calls = runner.harness().calls();
    assert!(
        !calls[0].prompt.contains("forged answer"),
        "the wrong nonce kept the answer out of the prompt: {}",
        calls[0].prompt
    );
    drop(runner);
    let question = Document::read(&ask_path).expect("question parses");
    assert_eq!(question.front.get("state"), Some("answered"));
}

// ---------------------------------------------------------------------------
// (4) pin hashes
// ---------------------------------------------------------------------------

const AGENT: &str = "warp-flow-demo-implement-abcdef";

fn agent_workflow() -> String {
    format!(
        r#"schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
agent = "{AGENT}"
produces = "code.md"
"#
    )
}

fn agent_wait_workflow() -> String {
    format!(
        r#"schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
agent = "{AGENT}"
produces = "code.md"

[[step]]
id = "approve-plan"
kind = "question"
depends_on = ["code"]
"#
    )
}

fn pinned_policy_world(workflow: &str) -> (World, Policy) {
    let world = World::new(workflow);
    let policy = Policy::base("implement", AGENT, vec!["code".to_owned()]);
    let dir = layout::pinned_agents_dir(&world.issue);
    fs::create_dir_all(&dir).expect("pinned agents folder");
    fs::write(
        layout::pinned_policy(&world.issue, AGENT),
        policy.to_toml().expect("policy toml"),
    )
    .expect("pinned policy");
    world.git_repo();
    (world, policy)
}

fn code_written(issue: &Path) -> FakeHarness {
    let mut harness = FakeHarness::new();
    harness.script(
        "code",
        Scripted::Done {
            files: vec![(issue.join("code.md"), "# Code\n".to_owned())],
            text: "done".to_owned(),
        },
    );
    harness
}

#[test]
fn a_fresh_run_records_the_pin_and_policy_hashes() {
    let (world, policy) = pinned_policy_world(&agent_workflow());
    let prepared = prepare(&world.issue).expect("prepares");
    assert_eq!(prepared.policy, Some(policy.clone()));
    let config = prepared.config(
        code_written(&world.issue),
        Box::new(MemoryLog::new()),
        Box::new(KeepGoing),
        ResumeReason::Continue,
    );
    let mut runner = prepared.runner(config).expect("runner builds");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    drop(runner);

    let run = world.run_md();
    let pin = fs::read(layout::pinned_workflow(&world.issue)).expect("pinned workflow");
    assert_eq!(
        run.front.get("pin_hash"),
        Some(sha256_hex(&pin).as_str()),
        "pin_hash is the SHA-256 of the pinned workflow bytes"
    );
    assert_eq!(
        run.front.get("policy_hash"),
        Some(policy.content_hash().as_str()),
        "policy_hash is the pinned policy's content hash"
    );
}

#[test]
fn a_legacy_record_without_hashes_gains_them_on_the_next_write() {
    let (world, policy) = pinned_policy_world(&agent_wait_workflow());
    let prepared = prepare(&world.issue).expect("prepares");
    let config = prepared.config(
        code_written(&world.issue),
        Box::new(MemoryLog::new()),
        Box::new(KeepGoing),
        ResumeReason::Continue,
    );
    let mut runner = prepared.runner(config).expect("runner builds");
    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    drop(runner);

    let mut run = world.run_md();
    assert!(run.front.get("pin_hash").is_some());
    run.front.remove("pin_hash");
    run.front.remove("policy_hash");
    run.write_atomic(world.issue.join("run.md"))
        .expect("legacy run.md");
    let question_path = world.issue.join("questions/01.md");
    let mut question = Document::read(&question_path).expect("question parses");
    question.front.set("answer", "yes");
    question.front.set("state", "answered");
    question
        .write_atomic(&question_path)
        .expect("answer written");

    let prepared = prepare(&world.issue).expect("legacy record prepares");
    let config = prepared.config(
        FakeHarness::new(),
        Box::new(MemoryLog::new()),
        Box::new(KeepGoing),
        ResumeReason::Continue,
    );
    let mut runner = prepared.runner(config).expect("resume builds");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    drop(runner);

    let run = world.run_md();
    let pin = fs::read(layout::pinned_workflow(&world.issue)).expect("pinned workflow");
    assert_eq!(
        run.front.get("pin_hash"),
        Some(sha256_hex(&pin).as_str()),
        "the legacy record gained its pin hash"
    );
    assert_eq!(
        run.front.get("policy_hash"),
        Some(policy.content_hash().as_str()),
        "the legacy record gained its policy hash"
    );
}

#[test]
fn tampering_the_pinned_workflow_or_policy_refuses_loads_without_writing() {
    let (world, policy) = pinned_policy_world(&agent_wait_workflow());
    let prepared = prepare(&world.issue).expect("prepares");
    let config = prepared.config(
        code_written(&world.issue),
        Box::new(MemoryLog::new()),
        Box::new(KeepGoing),
        ResumeReason::Continue,
    );
    let mut runner = prepared.runner(config).expect("runner builds");
    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    drop(runner);

    let run_path = world.issue.join("run.md");
    let pin_path = layout::pinned_workflow(&world.issue);
    let policy_path = layout::pinned_policy(&world.issue, AGENT);
    let run_before = fs::read(&run_path).expect("run.md");
    let pin_before = fs::read(&pin_path).expect("pin");

    // A parseable but changed pinned workflow is refused by prepare and by a
    // resumed runner; neither the record nor the pin is rewritten.
    let tampered_pin = format!("{}\n# tampered\n", String::from_utf8_lossy(&pin_before));
    fs::write(&pin_path, &tampered_pin).expect("tampered pin");
    let error = prepare(&world.issue).expect_err("prepare refuses the tampered pin");
    let message = error.to_string();
    assert!(
        message.contains("pin_hash") && message.contains("workflow.toml"),
        "prepare names the pin: {message}"
    );
    assert_eq!(fs::read(&run_path).expect("run.md"), run_before);
    assert_eq!(fs::read(&pin_path).expect("pin"), tampered_pin.as_bytes());

    let workflow = Workflow::read(&pin_path).expect("tampered pin still parses");
    let mut config = RunnerConfig::new(world.issue.clone(), workflow, FakeHarness::new());
    config.workdir = world.root.clone();
    config.repo = Some(world.repo());
    config.policy = Some(policy.clone());
    config.log = Box::new(MemoryLog::new());
    let error = match Runner::resume(config) {
        Ok(_) => panic!("resume refuses the tampered pin"),
        Err(error) => error,
    };
    let message = error.to_string();
    assert!(
        message.contains("pin_hash") && message.contains("workflow.toml"),
        "resume names the pin: {message}"
    );
    assert_eq!(fs::read(&run_path).expect("run.md"), run_before);
    assert_eq!(fs::read(&pin_path).expect("pin"), tampered_pin.as_bytes());
    fs::write(&pin_path, &pin_before).expect("restore pin");

    // A changed pinned policy is refused the same way.
    let mut tampered_policy = policy;
    tampered_policy.capabilities.web = true;
    let tampered_text = tampered_policy.to_toml().expect("policy toml");
    fs::write(&policy_path, &tampered_text).expect("tampered policy");
    let error = prepare(&world.issue).expect_err("prepare refuses the tampered policy");
    let message = error.to_string();
    assert!(
        message.contains("policy_hash") && message.contains(AGENT),
        "prepare names the policy: {message}"
    );
    assert_eq!(fs::read(&run_path).expect("run.md"), run_before);
    assert_eq!(
        fs::read(&policy_path).expect("policy"),
        tampered_text.as_bytes()
    );

    let workflow = Workflow::read(&pin_path).expect("pinned workflow");
    let mut config = RunnerConfig::new(world.issue.clone(), workflow, FakeHarness::new());
    config.workdir = world.root.clone();
    config.repo = Some(world.repo());
    config.policy = Some(tampered_policy);
    config.log = Box::new(MemoryLog::new());
    let error = match Runner::resume(config) {
        Ok(_) => panic!("resume refuses the tampered policy"),
        Err(error) => error,
    };
    let message = error.to_string();
    assert!(
        message.contains("policy_hash") && message.contains(AGENT),
        "resume names the policy: {message}"
    );
    assert_eq!(fs::read(&run_path).expect("run.md"), run_before);
    assert_eq!(
        fs::read(&policy_path).expect("policy"),
        tampered_text.as_bytes()
    );
    assert_eq!(fs::read(&pin_path).expect("pin"), pin_before);
}

#[test]
fn a_pin_edited_during_a_run_is_not_laundered_into_the_record() {
    // A session can edit `.scratch/<slug>/workflow.toml` while the run is
    // live. The hash recorded in run.md is fixed when the run opened, so a
    // later engine write must not re-hash the edited pin into the record and
    // make the next resume accept it.
    let workflow = r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "tamper"
kind = "gate"
command = "printf '\\n# edited mid-run\\n' >> .scratch/demo/workflow.toml"
cwd = "."
timeout_secs = 5
"#;
    let world = World::new(workflow);
    let pin_path = layout::pinned_workflow(&world.issue);
    let original = fs::read(&pin_path).expect("pinned workflow");
    world.git_repo();

    let mut runner = Runner::new(world.repo_config(FakeHarness::new())).expect("runner builds");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    drop(runner);

    let edited = fs::read(&pin_path).expect("edited pin");
    assert_ne!(edited, original, "the gate edited the pinned workflow");
    let run = world.run_md();
    assert_eq!(
        run.front.get("pin_hash"),
        Some(sha256_hex(&original).as_str()),
        "run.md keeps the hash the pin had when the run opened"
    );
    assert_ne!(
        run.front.get("pin_hash"),
        Some(sha256_hex(&edited).as_str()),
        "the engine did not re-hash the edited pin into the record"
    );
    let before = fs::read(&pin_path).expect("edited pin");
    let record_before = fs::read(world.issue.join("run.md")).expect("run.md");
    let error = prepare(&world.issue).expect_err("the next prepare refuses the edited pin");
    let message = error.to_string();
    assert!(
        message.contains("pin_hash") && message.contains("workflow.toml"),
        "the refusal names the pin: {message}"
    );
    assert_eq!(fs::read(&pin_path).expect("pin untouched"), before);
    assert_eq!(
        fs::read(world.issue.join("run.md")).expect("record untouched"),
        record_before
    );
}

// ---------------------------------------------------------------------------
// (5) pending commit obligations
// ---------------------------------------------------------------------------

const SIMPLE_GATE_WORKFLOW: &str = r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "check"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 5
"#;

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

/// Spawn this test binary as a child with a `git` wrapper first on `PATH` that
/// fails the first `times` invocations of `git commit` with `fail_subject`.
#[cfg(unix)]
fn spawn_wrapped_child(test_name: &str, fail_subject: &str, times: u32) {
    use std::os::unix::fs::PermissionsExt as _;

    let scratch = ScratchDir::new();
    let wrapper_dir = scratch.path().join("git-wrapper");
    fs::create_dir_all(&wrapper_dir).expect("wrapper folder");
    let real_git = real_git_path();
    let script = concat!(
        "#!/bin/sh\n",
        "fail=\"${WARP_FLOW_TRUST_FAIL:-}\"\n",
        "if [ -n \"$fail\" ]; then\n",
        "  is_commit=0\n",
        "  for arg in \"$@\"; do\n",
        "    if [ \"$arg\" = \"commit\" ]; then is_commit=1; fi\n",
        "  done\n",
        "  if [ \"$is_commit\" = \"1\" ]; then\n",
        "    for arg in \"$@\"; do\n",
        "      if [ \"$arg\" = \"$fail\" ]; then\n",
        "        countfile=\"${WARP_FLOW_TRUST_FAIL_COUNT:-}\"\n",
        "        n=0\n",
        "        if [ -n \"$countfile\" ] && [ -f \"$countfile\" ]; then n=$(cat \"$countfile\"); fi\n",
        "        max=\"${WARP_FLOW_TRUST_FAIL_TIMES:-1}\"\n",
        "        if [ \"$n\" -lt \"$max\" ]; then\n",
        "          if [ -n \"$countfile\" ]; then echo $((n + 1)) > \"$countfile\"; fi\n",
        "          echo \"injected failure: refusing commit $fail\" >&2\n",
        "          exit 42\n",
        "        fi\n",
        "      fi\n",
        "    done\n",
        "  fi\n",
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
        .args(["--exact", test_name, "--nocapture"])
        .env("PATH", path)
        .env("WARP_FLOW_TRUST_CHILD", test_name)
        .env("WARP_FLOW_TRUST_FAIL", fail_subject)
        .env(
            "WARP_FLOW_TRUST_FAIL_COUNT",
            scratch.path().join("fail-count"),
        )
        .env("WARP_FLOW_TRUST_FAIL_TIMES", times.to_string())
        .status()
        .expect("the child probe runs");
    assert!(status.success(), "the child probe failed: {status}");
}

#[cfg(unix)]
fn is_child(test_name: &str) -> bool {
    std::env::var("WARP_FLOW_TRUST_CHILD").ok().as_deref() == Some(test_name)
}

#[cfg(unix)]
#[test]
fn a_failed_issue_commit_is_a_pending_obligation_retried_on_resume() {
    const NAME: &str = "a_failed_issue_commit_is_a_pending_obligation_retried_on_resume";
    if !is_child(NAME) {
        spawn_wrapped_child(NAME, "flow: issue demo", 1);
        return;
    }
    let world = World::new(SIMPLE_GATE_WORKFLOW);
    world.git_repo();
    let mut runner = Runner::new(world.repo_config(FakeHarness::new())).expect("runner builds");
    let error = runner
        .run()
        .expect_err("the injected issue-commit failure surfaces");
    assert!(
        error.to_string().contains("injected failure"),
        "unexpected error: {error}"
    );
    drop(runner);

    let run = world.run_md();
    assert_eq!(run.front.get("pending_commit"), Some("issue"));
    assert_eq!(run.front.get("status"), Some("running"));
    assert!(!is_closed_record(&run));
    let subjects = run_git(&world.root, &["log", "--format=%s"]);
    assert!(
        !subjects.lines().any(|line| line == "flow: issue demo"),
        "the failed commit did not land: {subjects}"
    );

    let mut runner = Runner::resume(world.repo_config(FakeHarness::new())).expect("resume builds");
    assert_eq!(runner.run().expect("resumed run"), RunStatus::Done);
    drop(runner);
    let run = world.run_md();
    assert_eq!(run.front.get("status"), Some("done"));
    assert_eq!(run.front.get("pending_commit"), None);
    let subjects = run_git(&world.root, &["log", "--format=%s"]);
    assert_eq!(
        subjects
            .lines()
            .filter(|line| *line == "flow: issue demo")
            .count(),
        1,
        "the retried issue commit landed exactly once: {subjects}"
    );
    assert_eq!(
        subjects
            .lines()
            .filter(|line| *line == "flow: done demo")
            .count(),
        1,
        "the run closed normally: {subjects}"
    );
    let status = run_git(
        &world.root,
        &["status", "--porcelain", "--", ".scratch/demo"],
    );
    assert!(status.trim().is_empty(), "the record is clean: {status}");
}

#[cfg(unix)]
#[test]
fn a_failed_closing_commit_leaves_the_record_closing_and_retries_on_resume() {
    const NAME: &str = "a_failed_closing_commit_leaves_the_record_closing_and_retries_on_resume";
    if !is_child(NAME) {
        spawn_wrapped_child(NAME, "flow: done demo", 1);
        return;
    }
    let world = World::new(SIMPLE_GATE_WORKFLOW);
    world.git_repo();
    let mut runner = Runner::new(world.repo_config(FakeHarness::new())).expect("runner builds");
    assert_eq!(
        runner.run().expect("run returns blocked"),
        RunStatus::Blocked
    );
    drop(runner);

    let run = world.run_md();
    assert_eq!(run.front.get("status"), Some("closing"));
    assert_eq!(run.front.get("pending_commit"), Some("done"));
    assert!(!is_closed_record(&run), "a closing record is not closed");
    assert!(
        run.body.contains("closing commit could not be recorded"),
        "the record says why it is still closing: {}",
        run.body
    );
    let subjects = run_git(&world.root, &["log", "--format=%s"]);
    assert!(subjects.lines().any(|line| line == "flow: issue demo"));
    assert!(
        !subjects.lines().any(|line| line == "flow: done demo"),
        "the failed closing commit did not land: {subjects}"
    );

    let mut runner = Runner::resume(world.repo_config(FakeHarness::new())).expect("resume builds");
    assert_eq!(runner.run().expect("resumed run"), RunStatus::Done);
    drop(runner);
    let run = world.run_md();
    assert_eq!(run.front.get("status"), Some("done"));
    assert_eq!(run.front.get("pending_commit"), None);
    let subjects = run_git(&world.root, &["log", "--format=%s"]);
    assert_eq!(
        subjects
            .lines()
            .filter(|line| *line == "flow: done demo")
            .count(),
        1,
        "the retried closing commit landed exactly once: {subjects}"
    );
    let head_record = run_git(&world.root, &["show", "HEAD:.scratch/demo/run.md"]);
    assert!(head_record.contains("status: done"), "{head_record}");
    assert!(
        !head_record.contains("pending_commit"),
        "the cleared marker was folded into the closing commit: {head_record}"
    );
    let status = run_git(
        &world.root,
        &["status", "--porcelain", "--", ".scratch/demo"],
    );
    assert!(status.trim().is_empty(), "the record is clean: {status}");
}

#[test]
fn an_already_landed_closing_commit_is_cleared_without_a_duplicate() {
    let world = World::new(SIMPLE_GATE_WORKFLOW);
    world.git_repo();
    let mut runner = Runner::new(world.repo_config(FakeHarness::new())).expect("runner builds");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    drop(runner);

    let total_before: u32 = run_git(&world.root, &["rev-list", "--count", "HEAD"])
        .trim()
        .parse()
        .expect("commit count");
    let done_before = run_git(&world.root, &["log", "--format=%s"])
        .lines()
        .filter(|line| *line == "flow: done demo")
        .count();

    // Simulate a crash after the closing commit landed but before the marker
    // was cleared: HEAD already carries `flow: done demo` and the working tree
    // is clean, while that commit's run.md still says `closing`/pending.
    let mut run = world.run_md();
    run.front.set("status", "closing");
    run.front.set("pending_commit", "done");
    run.write_atomic(world.issue.join("run.md"))
        .expect("crash-state run.md");
    run_git(&world.root, &["add", "-A", "--", ".scratch/demo"]);
    run_git(
        &world.root,
        &[
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--amend",
            "--no-edit",
            "--no-verify",
            "--quiet",
            "--only",
            "--",
            ".scratch/demo/run.md",
        ],
    );
    assert!(
        run_git(&world.root, &["status", "--porcelain"])
            .trim()
            .is_empty(),
        "the simulated crash state is clean"
    );

    let mut runner = Runner::resume(world.repo_config(FakeHarness::new())).expect("resume builds");
    assert_eq!(runner.run().expect("resumed run"), RunStatus::Done);
    drop(runner);

    let run = world.run_md();
    assert_eq!(run.front.get("status"), Some("done"));
    assert_eq!(run.front.get("pending_commit"), None);
    let total_after: u32 = run_git(&world.root, &["rev-list", "--count", "HEAD"])
        .trim()
        .parse()
        .expect("commit count");
    assert_eq!(
        total_after, total_before,
        "an already-landed commit is amended, not duplicated"
    );
    let done_after = run_git(&world.root, &["log", "--format=%s"])
        .lines()
        .filter(|line| *line == "flow: done demo")
        .count();
    assert_eq!(done_after, done_before);
    let head_record = run_git(&world.root, &["show", "HEAD:.scratch/demo/run.md"]);
    assert!(head_record.contains("status: done"), "{head_record}");
    assert!(!head_record.contains("pending_commit"), "{head_record}");
    let status = run_git(
        &world.root,
        &["status", "--porcelain", "--", ".scratch/demo"],
    );
    assert!(status.trim().is_empty(), "the record is clean: {status}");
}

#[test]
fn outside_repository_and_off_main_notes_leave_no_pending_marker() {
    // Issue folder outside the repository.
    let dir = ScratchDir::new();
    let root = dir.path().join("repo");
    let issue = dir.path().join("demo");
    fs::create_dir_all(issue.join("issues")).expect("issue folder outside the repo");
    fs::write(issue.join("spec.md"), "# Spec\n").expect("spec");
    fs::write(layout::pinned_workflow(&issue), SIMPLE_GATE_WORKFLOW).expect("pinned workflow");
    init_repository(&root);
    let workflow = Workflow::read(layout::pinned_workflow(&issue)).expect("workflow parses");
    let mut config = RunnerConfig::new(issue.clone(), workflow, FakeHarness::new());
    config.workdir = root.clone();
    config.repo = Some(Repo::open(&root).expect("repo opens"));
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner builds");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    drop(runner);
    let run = Document::read(issue.join("run.md")).expect("run.md parses");
    assert_eq!(run.front.get("status"), Some("done"));
    assert_eq!(run.front.get("pending_commit"), None);
    assert!(is_closed_record(&run));
    assert!(
        run.body.contains("outside the repository"),
        "the record carries the outside-repository note: {}",
        run.body
    );

    // Checkout moved off `main` before the closing commit.
    let workflow = r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "switch"
kind = "gate"
command = "git checkout -b feature --quiet"
cwd = "."
timeout_secs = 5
"#;
    let world = World::new(workflow);
    world.git_repo();
    let mut runner = Runner::new(world.repo_config(FakeHarness::new())).expect("runner builds");
    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    drop(runner);
    let run = world.run_md();
    assert_eq!(run.front.get("status"), Some("done"));
    assert_eq!(run.front.get("pending_commit"), None);
    assert!(is_closed_record(&run));
    assert!(
        run.body.contains("not `main`"),
        "the record carries the off-main note: {}",
        run.body
    );
    let branch = run_git(&world.root, &["symbolic-ref", "--short", "-q", "HEAD"]);
    assert_eq!(branch.trim(), "feature");
}
