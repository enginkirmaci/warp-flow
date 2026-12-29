//! Probe: the engine's recorded skip disposition and rerun-from-step window
//! (ADR-0033), over scratch issue folders with fake harnesses and real gates.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use warp_flow_core::artifact::{Document, Issue};
use warp_flow_core::graph::Workflow;
use warp_flow_core::harness::FakeHarness;
use warp_flow_core::layout;
use warp_flow_core::review::{
    RerunFromStepEligibility, RerunFromStepOutcome, SkipTaskEligibility, SkipTaskOutcome,
    rerun_from_step, rerun_from_step_eligibility, skip_task, skip_task_eligibility,
};
use warp_flow_core::run::{MemoryLog, RunStatus, Runner, RunnerConfig};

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
            "warp-flow-remediation-probe-{}-{nanos}-{}",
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

struct World {
    _dir: ScratchDir,
    root: PathBuf,
    issue: PathBuf,
}

impl World {
    fn new(workflow: &str) -> Self {
        let dir = ScratchDir::new();
        let root = dir.path().to_path_buf();
        let issue = root.join(".scratch/remediation-probe");
        fs::create_dir_all(issue.join("issues")).expect("issue folder");
        fs::write(issue.join("spec.md"), "# Spec\n").expect("spec");
        fs::write(layout::pinned_workflow(&issue), workflow).expect("workflow");
        Self {
            _dir: dir,
            root,
            issue,
        }
    }

    fn task(&self, number: u32, title: &str, status: &str, blocked_by: &str, extra: &str) {
        let path = self
            .issue
            .join("issues")
            .join(format!("{number:02}-task.md"));
        fs::write(
            &path,
            format!(
                "# {number:02}: {title}\n\n**What to build:** a change.\n\
                 **Blocked by:** {blocked_by}\n**Status:** {status}\n\
                 **Category:** feature\n{extra}\n- [ ] done\n"
            ),
        )
        .expect("task file");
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

    fn resumed_runner(&self, max_attempts: u32) -> Runner<FakeHarness> {
        let workflow =
            Workflow::read(layout::pinned_workflow(&self.issue)).expect("workflow parses");
        let mut config = RunnerConfig::new(&self.issue, workflow, FakeHarness::new());
        config.workdir = self.root.clone();
        config.max_attempts = max_attempts;
        config.log = Box::new(MemoryLog::new());
        Runner::resume(config).expect("resume")
    }

    fn write_run(&self, front_extra: &str, rows: &str) {
        let workflow =
            Workflow::read(layout::pinned_workflow(&self.issue)).expect("workflow parses");
        let text = format!(
            "---\nissue: remediation-probe\nworkflow: {}\nrevision: {}\nstatus: blocked\n\
             started: 2026-01-01T00:00:00Z\n{front_extra}---\n\n# Run: {}\n\n## Log\n\n\
             | Step | Task | Attempt | Outcome | At |\n\
             | --- | --- | --- | --- | --- |\n{rows}\n",
            workflow.name, workflow.revision, workflow.name
        );
        fs::write(self.issue.join("run.md"), text).expect("run.md written");
    }

    fn run_md(&self) -> Document {
        Document::read(self.issue.join("run.md")).expect("run.md parses")
    }

    fn task_text(&self, number: u32) -> String {
        fs::read_to_string(self.issue.join(format!("issues/{number:02}-task.md"))).expect("task")
    }
}

const SKIP_WORKFLOW: &str = r#"
schema = 3
name = "remediation-probe"
revision = 1
max_parallel = 1

[[step]]
id = "code"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 30
per_task = true

[[step]]
id = "review"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 30
per_task = true
depends_on = ["code"]

[[step]]
id = "summary"
kind = "summary"
produces = "summary.md"
depends_on = ["review"]
"#;

const RERUN_WORKFLOW: &str = r#"
schema = 3
name = "remediation-probe"
revision = 1
max_parallel = 1

[[step]]
id = "a"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 30

[[step]]
id = "b"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 30
depends_on = ["a"]

[[step]]
id = "c"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 30
depends_on = ["b"]

[[step]]
id = "d"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 30
enabled = false
depends_on = ["c"]
"#;

const MERGE_BARRIER_WORKFLOW: &str = r#"
schema = 3
name = "remediation-probe"
revision = 1
max_parallel = 1

[[step]]
id = "code"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 30
per_task = true

[[step]]
id = "merge"
kind = "merge"
per_task = true
depends_on = ["code"]

[[step]]
id = "summary"
kind = "summary"
produces = "summary.md"
depends_on = ["merge"]
"#;

const PER_TASK_SUMMARY_WORKFLOW: &str = r#"
schema = 3
name = "remediation-probe"
revision = 1
max_parallel = 1

[[step]]
id = "code"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 30
per_task = true

[[step]]
id = "summary"
kind = "summary"
produces = "summary.md"
depends_on = ["code"]
"#;

const FAIL_WORKFLOW: &str = r#"
schema = 3
name = "remediation-probe"
revision = 1
max_parallel = 1

[[step]]
id = "fail"
kind = "gate"
command = "false"
cwd = "."
timeout_secs = 30
"#;

#[test]
fn skip_task_records_the_task_disposition_and_the_record_note() {
    let world = World::new(SKIP_WORKFLOW);
    world.task(1, "First task", "ready-for-agent", "None", "");
    world.task(2, "Second task", "ready-for-agent", "None", "");
    world.write_run("", "");

    let applied = match skip_task(&world.issue, 1, "  too\nrisky | later  ").expect("skip") {
        SkipTaskOutcome::Applied(applied) => applied,
        SkipTaskOutcome::Refused { reason } => panic!("skip refused: {reason}"),
    };
    assert_eq!(applied.task, 1);
    assert_eq!(applied.reason, "too risky / later");
    assert!(
        applied.skipped.starts_with("too risky / later · "),
        "{:?}",
        applied.skipped
    );
    assert_eq!(applied.record, "task 01 skipped: too risky / later");
    let task = world.task_text(1);
    assert!(task.contains("**Status:** wontfix"), "{task}");
    assert!(task.contains("**Skipped:** too risky / later · "), "{task}");
    // The marker survives a reload as an engine-recorded skip, not a bare wontfix.
    let issue = Issue::open(&world.issue).expect("issue opens");
    let record = issue.task(1).expect("task 1");
    assert!(record.is_skipped());
    assert!(record.skipped.is_some());
    // The record gets one durable note and no fake success row.
    let run = world.run_md();
    assert!(
        run.body
            .contains("**Record:** task 01 skipped: too risky / later"),
        "{}",
        run.body
    );
    assert!(!run.body.contains("| code |"), "{}", run.body);
    assert!(run.body.contains("| Step |"), "{}", run.body);
}

#[test]
fn skip_task_refuses_bad_states_without_writing() {
    let world = World::new(SKIP_WORKFLOW);
    world.task(1, "First task", "ready-for-agent", "None", "");
    world.write_run("", "");

    // Empty reason.
    let refused = match skip_task(&world.issue, 1, " \n ").expect("skip") {
        SkipTaskOutcome::Refused { reason } => reason,
        other => panic!("empty reason should refuse: {other:?}"),
    };
    assert!(refused.contains("Write why"), "{refused}");

    // Unknown task.
    let refused = match skip_task(&world.issue, 9, "parked").expect("skip") {
        SkipTaskOutcome::Refused { reason } => reason,
        other => panic!("unknown task should refuse: {other:?}"),
    };
    assert!(refused.contains("task 09 is not in"), "{refused}");

    // Closed record.
    world.write_run("", "");
    let text = fs::read_to_string(world.issue.join("run.md")).unwrap();
    fs::write(
        world.issue.join("run.md"),
        text.replace("status: blocked", "status: done"),
    )
    .unwrap();
    let refused = match skip_task(&world.issue, 1, "parked").expect("skip") {
        SkipTaskOutcome::Refused { reason } => reason,
        other => panic!("closed record should refuse: {other:?}"),
    };
    assert!(refused.contains("closed"), "{refused}");

    // Already skipped.
    world.write_run("", "");
    let applied = match skip_task(&world.issue, 1, "parked").expect("skip") {
        SkipTaskOutcome::Applied(applied) => applied,
        SkipTaskOutcome::Refused { reason } => panic!("skip refused: {reason}"),
    };
    assert_eq!(applied.task, 1);
    let refused = match skip_task(&world.issue, 1, "again").expect("skip") {
        SkipTaskOutcome::Refused { reason } => reason,
        other => panic!("already skipped should refuse: {other:?}"),
    };
    assert!(refused.contains("already skipped"), "{refused}");
}

#[test]
fn skip_task_refuses_a_live_driver_and_a_landed_task() {
    let world = World::new(SKIP_WORKFLOW);
    world.task(1, "First task", "ready-for-agent", "None", "");
    world.write_run("", "");
    let held = world.runner(FakeHarness::new(), 1);
    let refused = match skip_task(&world.issue, 1, "parked").expect("skip") {
        SkipTaskOutcome::Refused { reason } => reason,
        other => panic!("live driver should refuse: {other:?}"),
    };
    assert!(
        refused.contains("live driver holds the run lock"),
        "{refused}"
    );
    assert!(!world.task_text(1).contains("**Skipped:**"));
    drop(held);

    // A task carrying `**Merged:**` cannot be skipped.
    world.task(
        1,
        "First task",
        "ready-for-agent",
        "None",
        "**Merged:** 1234567890abcdef\n",
    );
    let refused = match skip_task(&world.issue, 1, "parked").expect("skip") {
        SkipTaskOutcome::Refused { reason } => reason,
        other => panic!("landed task should refuse: {other:?}"),
    };
    assert!(refused.contains("already landed"), "{refused}");
    let eligibility = skip_task_eligibility(&world.issue, 1).expect("eligibility");
    assert!(matches!(eligibility, SkipTaskEligibility::Refused { .. }));
}

#[test]
fn a_skipped_task_is_no_work_for_lanes_and_the_summary() {
    let world = World::new(SKIP_WORKFLOW);
    world.task(1, "First task", "ready-for-agent", "None", "");
    world.task(
        2,
        "Second task",
        "wontfix",
        "None",
        "**Skipped:** out of scope · 2026-01-01T00:00:00Z\n",
    );
    let mut runner = world.runner(FakeHarness::new(), 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Done);

    let run = world.run_md();
    assert!(run.body.contains("| code | 01 |"), "{}", run.body);
    assert!(
        !run.body.contains("| code | 02 |"),
        "no code for task 02: {}",
        run.body
    );
    assert!(
        !run.body.contains("| review | 02 |"),
        "no review for task 02: {}",
        run.body
    );
    let summary = fs::read_to_string(world.issue.join("summary.md")).expect("summary");
    assert!(summary.contains("## Skipped"), "{summary}");
    assert!(summary.contains("out of scope"), "{summary}");
    assert!(
        summary.contains("| 02 | Second task | wontfix | — |"),
        "{summary}"
    );
    assert!(
        !summary.contains("| 02 | Second task | resolved |"),
        "{summary}"
    );
}

#[test]
fn a_dependent_of_a_skipped_task_stays_blocked_and_then_can_be_skipped() {
    let world = World::new(SKIP_WORKFLOW);
    world.task(
        1,
        "First task",
        "wontfix",
        "None",
        "**Skipped:** parked · 2026-01-01T00:00:00Z\n",
    );
    world.task(2, "Second task", "ready-for-agent", "01", "");
    let mut runner = world.runner(FakeHarness::new(), 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    drop(runner);
    let run = world.run_md();
    let note = run
        .body
        .lines()
        .find_map(|line| line.trim().strip_prefix("**Run stopped:**"))
        .expect("stop note");
    assert!(note.contains("task 02"), "{note}");
    assert!(note.contains("blocked by skipped task 01"), "{note}");
    assert!(!run.body.contains("| code | 01 |"), "{}", run.body);
    assert!(!run.body.contains("| code | 02 |"), "{}", run.body);

    // Skipping the dependent too leaves only skipped tasks: the run finishes.
    let applied = match skip_task(&world.issue, 2, "its premise was parked").expect("skip") {
        SkipTaskOutcome::Applied(applied) => applied,
        SkipTaskOutcome::Refused { reason } => panic!("skip refused: {reason}"),
    };
    assert_eq!(applied.task, 2);
    let mut resumed = world.resumed_runner(1);
    assert_eq!(resumed.run().expect("resume"), RunStatus::Done);
    let run = world.run_md();
    assert!(!run.body.contains("| code |"), "{}", run.body);
    let summary = fs::read_to_string(world.issue.join("summary.md")).expect("summary");
    assert!(summary.contains("its premise was parked"), "{summary}");
}

#[test]
fn a_hand_written_wontfix_blocks_with_a_repair_until_skip_records_it() {
    let world = World::new(SKIP_WORKFLOW);
    world.task(1, "First task", "wontfix", "None", "");
    let mut runner = world.runner(FakeHarness::new(), 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    drop(runner);
    let repair = fs::read_to_string(world.issue.join("repairs/01.md")).expect("repair");
    assert!(
        repair.contains(
            "task 01 is wontfix but was not skipped by the engine; use Skip task to record it"
        ),
        "{repair}"
    );
    let run = world.run_md();
    assert!(
        run.body
            .contains("task 01 `First task` is wontfix but was not skipped by the engine"),
        "{}",
        run.body
    );
    assert!(!world.task_text(1).contains("**Skipped:**"));

    let applied = match skip_task(&world.issue, 1, "not worth it").expect("skip") {
        SkipTaskOutcome::Applied(applied) => applied,
        SkipTaskOutcome::Refused { reason } => panic!("skip refused: {reason}"),
    };
    assert_eq!(applied.reason, "not worth it");
    let mut resumed = world.resumed_runner(1);
    assert_eq!(resumed.run().expect("resume"), RunStatus::Done);
    let run = world.run_md();
    assert!(!run.body.contains("| code |"), "{}", run.body);
    assert!(
        run.body
            .contains("**Record:** task 01 skipped: not worth it"),
        "{}",
        run.body
    );
}

#[test]
fn rerun_from_step_records_a_window_and_reruns_only_the_closure() {
    let world = World::new(RERUN_WORKFLOW);
    world.write_run(
        "",
        "| a | - | 1 | done | 2026-01-01T00:00:00Z |\n\
         | b | - | 1 | done | 2026-01-01T00:00:00Z |\n\
         | c | - | 1 | failed | 2026-01-01T00:00:00Z |\n",
    );

    // Read-only eligibility names the closure in declaration order and skips
    // the disabled downstream step.
    match rerun_from_step_eligibility(&world.issue, "b").expect("eligibility") {
        RerunFromStepEligibility::Eligible { step, reopened } => {
            assert_eq!(step, "b");
            assert_eq!(reopened, vec!["b".to_owned(), "c".to_owned()]);
        }
        RerunFromStepEligibility::Refused { reason } => panic!("refused: {reason}"),
    }
    let unknown = match rerun_from_step_eligibility(&world.issue, "zzz").expect("eligibility") {
        RerunFromStepEligibility::Refused { reason } => reason,
        other => panic!("unknown step should refuse: {other:?}"),
    };
    assert!(unknown.contains("no step `zzz`"), "{unknown}");
    let disabled = match rerun_from_step_eligibility(&world.issue, "d").expect("eligibility") {
        RerunFromStepEligibility::Refused { reason } => reason,
        other => panic!("disabled step should refuse: {other:?}"),
    };
    assert!(disabled.contains("disabled"), "{disabled}");

    let applied = match rerun_from_step(&world.issue, "b").expect("rerun") {
        RerunFromStepOutcome::Applied(applied) => applied,
        RerunFromStepOutcome::Refused { reason } => panic!("refused: {reason}"),
    };
    assert_eq!(applied.step, "b");
    assert_eq!(applied.reopened, vec!["b".to_owned(), "c".to_owned()]);
    assert_eq!(applied.attempt_window, 3);
    assert_eq!(applied.window, "b@3");
    let run = world.run_md();
    assert_eq!(run.front.get("step_windows"), Some("b@3"));
    assert!(
        run.body.contains("**Record:** rerun from `b`"),
        "{}",
        run.body
    );
    assert_eq!(run.body.matches("| a | - |").count(), 1, "{}", run.body);

    // A fresh runner replays the window and reruns b and c only; a stays done.
    let mut resumed = world.resumed_runner(1);
    assert_eq!(resumed.run().expect("resume"), RunStatus::Done);
    let run = world.run_md();
    assert_eq!(
        run.body.matches("| a | - |").count(),
        1,
        "a is not rerun: {}",
        run.body
    );
    assert_eq!(
        run.body.matches("| b | - |").count(),
        2,
        "b reruns: {}",
        run.body
    );
    assert_eq!(
        run.body.matches("| c | - |").count(),
        2,
        "c reruns: {}",
        run.body
    );
}

#[test]
fn rerun_from_step_refuses_a_closed_record_a_live_driver_and_merged_work() {
    // Closed record.
    let world = World::new(RERUN_WORKFLOW);
    world.write_run("", "| a | - | 1 | done | 2026-01-01T00:00:00Z |\n");
    let text = fs::read_to_string(world.issue.join("run.md")).unwrap();
    fs::write(
        world.issue.join("run.md"),
        text.replace("status: blocked", "status: done"),
    )
    .unwrap();
    let closed = match rerun_from_step(&world.issue, "a").expect("rerun") {
        RerunFromStepOutcome::Refused { reason } => reason,
        other => panic!("closed should refuse: {other:?}"),
    };
    assert!(closed.contains("closed"), "{closed}");

    // Live driver.
    let world = World::new(RERUN_WORKFLOW);
    world.write_run("", "| a | - | 1 | done | 2026-01-01T00:00:00Z |\n");
    let held = world.runner(FakeHarness::new(), 1);
    let live = match rerun_from_step(&world.issue, "a").expect("rerun") {
        RerunFromStepOutcome::Refused { reason } => reason,
        other => panic!("live driver should refuse: {other:?}"),
    };
    assert!(live.contains("being driven"), "{live}");
    drop(held);

    // A recorded merge turn refuses the rerun only while a live lock holder
    // proves the merge is still in flight; stale `running:` alone does not.
    let world = World::new(MERGE_BARRIER_WORKFLOW);
    world.task(1, "First task", "ready-for-agent", "None", "");
    world.write_run(
        "running: merge@01\n",
        "| code | 01 | 1 | done | 2026-01-01T00:00:00Z |\n",
    );
    let repo_root = warp_flow_core::worktree::Repo::open(&world.issue)
        .ok()
        .map(|repo| repo.root);
    let lock_file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(warp_flow_core::lock::lock_path(
            repo_root.as_deref(),
            &world.issue,
        ))
        .expect("open run lock file");
    lock_file.lock().expect("hold exclusive run lock");
    let held = match rerun_from_step(&world.issue, "code").expect("rerun") {
        RerunFromStepOutcome::Refused { reason } => reason,
        other => panic!("live merge turn should refuse: {other:?}"),
    };
    assert!(held.contains("being driven"), "{held}");
    lock_file.unlock().expect("release run lock");
    drop(lock_file);
    match warp_flow_core::review::rerun_from_step_eligibility(&world.issue, "code")
        .expect("eligibility")
    {
        warp_flow_core::review::RerunFromStepEligibility::Eligible { .. } => {}
        warp_flow_core::review::RerunFromStepEligibility::Refused { reason } => {
            panic!("stale running: merge@01 without a live lock holder must not refuse: {reason}")
        }
    }

    // With a landed task, a per-task/merge closure is refused while the
    // downstream summary step is allowed.
    let world = World::new(PER_TASK_SUMMARY_WORKFLOW);
    world.task(
        1,
        "First task",
        "ready-for-agent",
        "None",
        "**Merged:** 1234567890abcdef\n",
    );
    world.write_run(
        "",
        "| code | 01 | 1 | done | 2026-01-01T00:00:00Z |\n\
         | merge | 01 | 1 | merged | 2026-01-01T00:00:00Z |\n",
    );
    let barrier = match rerun_from_step(&world.issue, "code").expect("rerun") {
        RerunFromStepOutcome::Refused { reason } => reason,
        other => panic!("landed task should refuse per-task rerun: {other:?}"),
    };
    assert!(barrier.contains("already landed"), "{barrier}");
    match rerun_from_step(&world.issue, "summary").expect("rerun") {
        RerunFromStepOutcome::Applied(applied) => {
            assert_eq!(applied.step, "summary");
            assert_eq!(applied.reopened, vec!["summary".to_owned()]);
        }
        RerunFromStepOutcome::Refused { reason } => panic!("summary downstream refused: {reason}"),
    }
}

#[test]
fn rerun_from_step_reopens_a_fresh_attempt_window_after_a_blocked_gate() {
    let world = World::new(FAIL_WORKFLOW);
    let mut runner = world.runner(FakeHarness::new(), 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let before = world.run_md();
    let fail_rows = before.body.matches("| fail | - |").count();
    assert_eq!(fail_rows, 1, "{}", before.body);
    drop(runner);

    let applied = match rerun_from_step(&world.issue, "fail").expect("rerun") {
        RerunFromStepOutcome::Applied(applied) => applied,
        RerunFromStepOutcome::Refused { reason } => panic!("refused: {reason}"),
    };
    assert_eq!(applied.window, "fail@1");
    let mut resumed = world.resumed_runner(1);
    assert_eq!(resumed.run().expect("resume"), RunStatus::Blocked);
    let after = world.run_md();
    assert_eq!(
        after.body.matches("| fail | - |").count(),
        2,
        "{}",
        after.body
    );
    assert_eq!(after.front.get("step_windows"), Some("fail@1"));
}

#[test]
fn rerun_from_step_does_not_unseat_an_earlier_retry_window() {
    let world = World::new(FAIL_WORKFLOW);
    let mut runner = world.runner(FakeHarness::new(), 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    drop(runner);
    // A person's retry opens the run-wide attempt window at row 1.
    let text = fs::read_to_string(world.issue.join("run.md")).unwrap();
    fs::write(
        world.issue.join("run.md"),
        text.replace("status: blocked", "status: blocked\nattempt_window: 1"),
    )
    .unwrap();
    let applied = match rerun_from_step(&world.issue, "fail").expect("rerun") {
        RerunFromStepOutcome::Applied(applied) => applied,
        RerunFromStepOutcome::Refused { reason } => panic!("refused: {reason}"),
    };
    assert_eq!(applied.window, "fail@1");
    let run = world.run_md();
    assert_eq!(run.front.get("attempt_window"), Some("1"));
    assert_eq!(run.front.get("step_windows"), Some("fail@1"));
}
