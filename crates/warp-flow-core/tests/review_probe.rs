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
use warp_flow_core::graph::Workflow;
use warp_flow_core::harness::{FakeHarness, Scripted, StepRequest};
use warp_flow_core::layout;
use warp_flow_core::review::{
    RequestChangesEligibility, RequestChangesOutcome, eligibility, request_changes,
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

    /// Run the shared `code -> test -> review` lane and assert the stopping
    /// status the workflow is built for.
    fn run_reviewed(&self, task_count: u32, expected: RunStatus) -> FakeHarness {
        let harness = script_reviewed_harness(&self.issue, task_count);
        let observer = harness.clone();
        let mut runner = self.runner(harness, 1);
        assert_eq!(runner.run().expect("initial review run"), expected);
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

    fn run_md(&self) -> Document {
        Document::read(self.issue.join("run.md")).expect("run.md parses")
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

    let run = world.run_md();
    assert!(
        run.body
            .contains("| review | 01 | 1 | sent-back:code:verdict_changes |"),
        "{}",
        run.body
    );
    assert!(
        run.body.contains("| review | 01 | 1 | done |"),
        "{}",
        run.body
    );
    assert_eq!(
        eligibility(&world.issue, 1)
            .expect("eligibility")
            .request_changes,
        RequestChangesEligibility::Refused {
            reason: "`review`'s `verdict_changes` edge to `code` has spent its budget of 1 for \
                     task 01; raise the edge's budget in the pinned workflow before requesting \
                     changes."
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
