use super::*;

use crate::graph::Workflow;
use crate::harness::FakeHarness;
use crate::test_support::TempDir;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use std::time::Duration;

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

use crate::run::graph::tests::ScriptedControl;
use crate::run::graph::tests::writes;

#[test]
fn a_question_pauses_the_run_and_writes_its_file() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "approve-plan"
kind = "question"
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    assert_eq!(runner.status(), RunStatus::Waiting);

    let question = Document::read(issue.join("questions/01.md")).expect("question parses");
    assert_eq!(question.front.get("kind"), Some("approve"));
    assert_eq!(question.front.get("asked_by"), Some("approve-plan"));
    assert_eq!(question.front.get("state"), Some("open"));
    assert!(question.front.get("options").is_some());

    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("waiting"));
    assert!(
        document.body.contains("| approve-plan | - | 1 | waiting |"),
        "{}",
        document.body
    );
    assert!(document.body.contains("Run stopped:"), "{}", document.body);
}

#[test]
fn the_run_record_names_the_pinned_agent_policy() {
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
    let mut policy = crate::isolation::Policy::base(
        "implement",
        "warp-flow-demo-flow-7f3a01",
        vec!["code".to_owned()],
    );
    policy.revision = 2;
    let mut config = RunnerConfig::new(&issue, flow, FakeHarness::new());
    config.policy = Some(policy);
    let runner = Runner::new(config).expect("runner");
    runner.write_run().expect("write run.md");
    let document = run_md(&issue);
    assert_eq!(
        document.front.get("policy"),
        Some("warp-flow-demo-flow-7f3a01@2")
    );
    drop(runner);

    let flow = workflow(
        r#"
schema = 3
name = "implement"
revision = 2

[[step]]
id = "check"
kind = "gate"
command = "true"
"#,
    );
    let config = RunnerConfig::new(&issue, flow, FakeHarness::new());
    let runner = Runner::new(config).expect("runner");
    runner.write_run().expect("write run.md");
    let document = run_md(&issue);
    assert!(
        document.front.get("policy").is_none(),
        "a run with no agent policy records none: {:?}",
        document.front.get("policy")
    );
}

#[test]
fn a_per_task_question_names_its_task() {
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
id = "ask"
kind = "question"
per_task = true
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    let question = Document::read(issue.join("questions/01.md")).expect("question parses");
    assert!(question.body.contains("task 01"), "{}", question.body);
}

#[test]
fn a_harness_session_may_stop_and_ask_and_reads_the_answer_when_it_resumes() {
    // ADR-0025: a harness step may write a question and stop instead of
    // guessing. The run waits like a question step, the step is not marked
    // done, and the next session reads the answer in its prompt.
    let dir = TempDir::new();
    let issue = issue(&dir);
    let question = issue.join("questions/ask-code.md");
    let mut harness = FakeHarness::new();
    harness.script(
        "code",
        writes(
            &issue,
            "questions/ask-code.md",
            "---\nkind: question\nasked_by: code\nstate: open\n---\n\n\
                 # Question: How should the API behave?\n\n\
                 The spec does not say whether the call may block.\n"
                .to_owned(),
        ),
    );
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
produces = "code.md"
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow.clone(), harness);
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("first run"), RunStatus::Waiting);
    let document = run_md(&issue);
    assert!(
        document.body.contains("| code | - | 1 | waiting |"),
        "{}",
        document.body
    );
    assert!(question.is_file(), "the session wrote the question");
    let first = runner.harness().calls();
    assert_eq!(first.len(), 1);
    assert!(
        first[0].prompt.contains("ask-code.md"),
        "the protocol names the file: {}",
        first[0].prompt
    );

    // An open question keeps the step from starting a second session when
    // the record is resumed as it stands.
    drop(runner);
    let mut config = RunnerConfig::new(&issue, workflow.clone(), FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut still = Runner::resume(config).expect("resume");
    assert_eq!(still.run().expect("still waiting"), RunStatus::Waiting);
    assert!(
        still.harness().calls().is_empty(),
        "no second session while the question is open"
    );
    drop(still);

    // What the CLI's `answer` command writes into the question file.
    let mut asked = Document::read(&question).expect("question parses");
    asked.front.set("answer", "it may block");
    asked.front.set("state", "answered");
    asked.write_atomic(&question).expect("answer is written");

    let mut harness = FakeHarness::new();
    harness.script("code", writes(&issue, "code.md", "# Code\n".to_owned()));
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.log = Box::new(MemoryLog::new());
    let mut resumed = Runner::resume(config).expect("resume");
    assert_eq!(resumed.run().expect("resumed run"), RunStatus::Done);
    let calls = resumed.harness().calls();
    assert_eq!(calls.len(), 1);
    assert!(
        calls[0].prompt.contains("They answered: it may block"),
        "the answer is an input to the next session: {}",
        calls[0].prompt
    );
    let asked = Document::read(&question).expect("question parses");
    assert_eq!(
        asked.front.get("state"),
        Some("consumed"),
        "the answer was acted on, so it is not read twice"
    );
    assert!(
        run_md(&issue).body.contains("| code | - | 2 | done |"),
        "{}",
        run_md(&issue).body
    );
}

#[test]
fn a_resume_that_abandons_a_harness_session_waiting_on_a_question_records_it() {
    // A harness step waiting on its own question is filtered out of the
    // runnable work before the per-step control check. Abandoning that run
    // must still record the person's decision and leave the question open;
    // returning `waiting` again would silently ignore the abandon.
    let dir = TempDir::new();
    let issue = issue(&dir);
    let question = issue.join("questions/ask-code.md");
    let mut harness = FakeHarness::new();
    harness.script(
        "code",
        writes(
            &issue,
            "questions/ask-code.md",
            "---\nkind: question\nasked_by: code\nstate: open\n---\n\n\
                 # Question: Should the call block?\n\n\
                 The spec does not say.\n"
                .to_owned(),
        ),
    );
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
produces = "code.md"
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow.clone(), harness);
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("first run"), RunStatus::Waiting);
    let rows_before = run_md(&issue).body.matches("| ").count();
    drop(runner);

    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    config.control = Box::new(ScriptedControl::new([Signal::Abandon]));
    let mut resumed = Runner::resume(config).expect("resume");
    assert_eq!(
        resumed.run().expect("resume"),
        RunStatus::Abandoned,
        "the abandon is recorded even though no session may start"
    );
    assert!(
        resumed.harness().calls().is_empty(),
        "no second session runs after the abandon"
    );
    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("abandoned"));
    assert_eq!(
        document.body.matches("| ").count(),
        rows_before,
        "the abandon writes no row: {}",
        document.body
    );
    let question = Document::read(&question).expect("question parses");
    assert_eq!(
        question.front.get("state"),
        Some("open"),
        "the question stays unanswered: the person gave up rather than approving"
    );
}

#[test]
fn a_stale_open_question_does_not_stop_a_fresh_harness_step() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    fs::create_dir_all(issue.join("questions")).expect("questions folder");
    fs::write(
        issue.join("questions/ask-code.md"),
        "---\nkind: question\nasked_by: code\nstate: open\n---\n\n\
         # Question: left from an earlier run\n\nold body\n",
    )
    .expect("stale question");
    let mut harness = FakeHarness::new();
    harness.script("code", writes(&issue, "code.md", "# Code\n".to_owned()));
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
produces = "code.md"
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(
        runner.run().expect("run"),
        RunStatus::Done,
        "a file the session did not write is not this attempt's question"
    );
    let document = run_md(&issue);
    assert!(
        document.body.contains("| code | - | 1 | done |"),
        "{}",
        document.body
    );
}

#[test]
fn a_stale_open_question_does_not_stop_a_fresh_question_step() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    fs::create_dir_all(issue.join("questions")).expect("questions folder");
    fs::write(
        issue.join("questions/01.md"),
        "---\nkind: approve\nasked_by: approve-plan\nstate: open\n---\n\n\
         # Question 01: left from an earlier run\n",
    )
    .expect("stale question");
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "approve-plan"
kind = "question"
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    assert!(
        issue.join("questions/02.md").is_file(),
        "the fresh run asks its own question instead of waiting on the stale file"
    );
    let asked = Document::read(issue.join("questions/02.md")).expect("question parses");
    assert_eq!(asked.front.get("state"), Some("open"));
}

#[test]
fn a_planted_answered_question_does_not_approve_a_fresh_question_step() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    fs::create_dir_all(issue.join("questions")).expect("questions folder");
    fs::write(
        issue.join("questions/99.md"),
        "---\nkind: approve\nasked_by: approve-plan\nstate: answered\nanswer: yes\n---\n\n\
         # Question 99: planted approval\n",
    )
    .expect("planted answer");
    fs::write(
        issue.join("questions/zzz.md"),
        "---\nkind: approve\nasked_by: approve-plan\nstate: answered\nanswer: yes\n---\n\n\
         # Question: a lexicographically newer planted approval\n",
    )
    .expect("second planted answer");
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "approve-plan"
kind = "question"
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(
        runner.run().expect("run"),
        RunStatus::Waiting,
        "an answered file without a waiting row is not this run's approval"
    );
    assert!(
        issue.join("questions/100.md").is_file(),
        "the fresh run asks its own question after the planted numbers"
    );
    let asked = Document::read(issue.join("questions/100.md")).expect("question parses");
    assert_eq!(asked.front.get("state"), Some("open"));
    let document = run_md(&issue);
    assert!(
        !document.body.contains("| approve-plan | - | 1 | done |"),
        "{}",
        document.body
    );
}

#[test]
fn a_planted_answered_question_does_not_reach_a_fresh_harness_step() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    fs::create_dir_all(issue.join("questions")).expect("questions folder");
    fs::write(
        issue.join("questions/ask-code.md"),
        "---\nkind: question\nasked_by: code\nstate: answered\nanswer: planted instruction\n---\n\n\
         # Question: planted\n",
    )
    .expect("planted answer");
    let mut harness = FakeHarness::new();
    harness.script("code", writes(&issue, "code.md", "# Code\n".to_owned()));
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
produces = "code.md"
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(
        runner.run().expect("run"),
        RunStatus::Done,
        "an unanswered-by-this-run file does not stop the step"
    );
    let calls = runner.harness().calls();
    assert_eq!(calls.len(), 1);
    assert!(
        !calls[0].prompt.contains("planted instruction"),
        "the stale answer is not fed to the session: {}",
        calls[0].prompt
    );
    assert!(
        !run_md(&issue).body.contains("| code | - | 1 | waiting |"),
        "the planted file was not adopted as a wait"
    );
}

#[test]
fn a_malformed_ask_file_is_a_failed_attempt_with_a_repair_naming_it() {
    let cases = [
        (
            "broken front matter",
            "---\nkind: question\nasked_by: code\nstate: open\n",
            "malformed front matter",
        ),
        (
            "wrong kind",
            "---\nkind: approve\nasked_by: code\nstate: open\n---\n\n# Q\n",
            "kind",
        ),
        (
            "wrong asked_by",
            "---\nkind: question\nasked_by: other\nstate: open\n---\n\n# Q\n",
            "asked_by",
        ),
        (
            "missing state",
            "---\nkind: question\nasked_by: code\n---\n\n# Q\n",
            "state",
        ),
    ];
    for (label, contents, defect) in cases {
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
            writes(&issue, "questions/ask-code.md", contents.to_owned()),
        );
        let mut config = RunnerConfig::new(&issue, workflow, harness);
        config.log = Box::new(MemoryLog::new());
        let mut runner = Runner::new(config).expect("runner");

        assert_eq!(
            runner.run().expect("run"),
            RunStatus::Blocked,
            "{label}: a malformed ask must not be a silent Done"
        );
        let record = run_md(&issue);
        assert!(
            !record.body.contains("| code | - | 1 | done |"),
            "{label}: {}\n{}",
            record.body,
            label
        );
        let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
        assert!(repair.contains("ask-code.md"), "{label}: {repair}");
        assert!(
            repair.contains(defect),
            "{label}: the repair names the defect `{defect}`: {repair}"
        );
    }
}

#[test]
fn a_per_task_ask_without_its_task_is_a_failed_attempt() {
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
id = "code"
kind = "harness"
skill = "code"
per_task = true
"#,
    );
    let mut harness = FakeHarness::new();
    harness.script(
        "code",
        writes(
            &issue,
            "questions/ask-code-task-01.md",
            "---\nkind: question\nasked_by: code\nstate: open\n---\n\n# Q\n".to_owned(),
        ),
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
    assert!(repair.contains("ask-code-task-01.md"), "{repair}");
    assert!(repair.contains("task"), "{repair}");
    assert!(
        repair.contains("missing `task:`"),
        "the repair names the missing field: {repair}"
    );
    assert!(
        !run_md(&issue).body.contains("| code | 01 | 1 | done |"),
        "{}",
        run_md(&issue).body
    );
}

#[test]
fn a_planted_numeric_question_cannot_outrank_the_prompt_named_ask() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    fs::create_dir_all(issue.join("questions")).expect("questions folder");
    fs::write(
        issue.join("questions/99.md"),
        "---\nkind: question\nasked_by: code\nstate: open\n---\n\n# Planted numeric\n",
    )
    .expect("planted numeric file");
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
        writes(
            &issue,
            "questions/ask-code.md",
            "---\nkind: question\nasked_by: code\nstate: open\n---\n\n# The real ask\n".to_owned(),
        ),
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    let record = run_md(&issue);
    assert!(
        record.body.contains("questions/ask-code.md"),
        "the prompt-named ask is the one that paused the run: {}",
        record.body
    );
    assert!(
        !record.body.contains("questions/99.md"),
        "a planted numeric file did not outrank it: {}",
        record.body
    );
    assert!(
        record.body.contains("| code | - | 1 | waiting |"),
        "{}",
        record.body
    );
}

#[test]
fn ask_file_order_is_deterministic_and_the_prompt_named_file_wins() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    fs::write(
        issue.join("issues/01-first.md"),
        task_text(1, "First task", "ready-for-agent"),
    )
    .expect("task");
    fs::create_dir_all(issue.join("questions")).expect("questions folder");
    fs::write(
        issue.join("questions/ask-code.md"),
        "---\nkind: question\nasked_by: code\nstate: open\ntask: 01\n---\n\n# Old generic ask\n",
    )
    .expect("planted generic ask");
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
    let mut harness = FakeHarness::new();
    harness.script(
        "code",
        writes(
            &issue,
            "questions/ask-code-task-01.md",
            "---\nkind: question\nasked_by: code\nstate: open\ntask: 01\n---\n\n\
                 # The prompt-named ask\n"
                .to_owned(),
        ),
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    let record = run_md(&issue);
    assert!(
        record.body.contains("questions/ask-code-task-01.md"),
        "the prompt-named per-task ask is preferred: {}",
        record.body
    );
    assert!(
        !record.body.contains("questions/ask-code.md"),
        "the generic file did not stand in for it: {}",
        record.body
    );
}

#[test]
fn a_per_task_ask_about_another_task_is_not_selected() {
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
id = "code"
kind = "harness"
skill = "code"
per_task = true
"#,
    );
    let mut harness = FakeHarness::new();
    harness.script(
        "code",
        writes(
            &issue,
            "questions/ask-code.md",
            "---\nkind: question\nasked_by: code\nstate: open\ntask: 02\n---\n\n\
             # Question about task 01?\n\nThis mentions task 01 only in the body.\n"
                .to_owned(),
        ),
    );
    let mut config = RunnerConfig::new(&issue, workflow, harness);
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");

    assert_eq!(
        runner.run().expect("run"),
        RunStatus::Done,
        "another task's question is not this task's ask"
    );
    assert!(
        !run_md(&issue).body.contains("| code | 01 | 1 | waiting |"),
        "{}",
        run_md(&issue).body
    );
}

#[test]
fn timestamps_are_rfc3339_utc() {
    assert_eq!(timestamp(UNIX_EPOCH), "1970-01-01T00:00:00Z");
    let later = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    assert_eq!(timestamp(later), "2023-11-14T22:13:20Z");
}

/// [`civil_from_days`]'s era arithmetic, pinned where a mistake would hide:
/// a leap year, a century that skips its leap day, and a 400-year leap.
///
/// The epoch itself is first: `1970-01-01` is the one date the function's
/// `month <= 2` branch must get right, and it is where an off-by-one in the
/// year correction shows as `1969`. The leap cases are the ones a hand-rolled
/// day count gets wrong — 2000-02-29 exists, 1900-02-29 does not — and a
/// month-end either side of each pins the day arithmetic as well as the year.
#[test]
fn civil_from_days_holds_across_a_leap_year_and_a_century_boundary() {
    /// The days since 1970-01-01 for a civil date, by the same era arithmetic
    /// run backwards — an independent direction, so a bug in one does not hide
    /// in the other.
    fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
        let year = if month <= 2 { year - 1 } else { year };
        let era = if year >= 0 { year } else { year - 399 }.div_euclid(400);
        let year_of_era = year - era * 400;
        let month_prime = if month > 2 { month - 3 } else { month + 9 } as i64;
        let day_of_year = (153 * month_prime + 2) / 5 + day as i64 - 1;
        let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
        era * 146_097 + day_of_era - 719_468
    }

    // the epoch, and the last day of 1969 (where the year correction bites)
    assert_eq!(civil_from_days(0), (1970, 1, 1));
    assert_eq!(civil_from_days(-1), (1969, 12, 31));
    assert_eq!(civil_from_days(1), (1970, 1, 2));

    for (year, month, day) in [
        // a leap year's own extra day, and the day after it
        (2024, 2, 28),
        (2024, 2, 29),
        (2024, 3, 1),
        // a century that skips the leap day, and the year after it
        (1900, 2, 28),
        (1900, 3, 1),
        (1901, 1, 1),
        // a 400-year leap year, which a plain "divisible by 4" rule loses
        (2000, 2, 28),
        (2000, 2, 29),
        (2000, 3, 1),
        // a year boundary inside the `month <= 2` branch
        (2023, 12, 31),
        (2024, 1, 1),
        // and one far from the epoch, before it
        (1850, 7, 4),
    ] {
        let days = days_from_civil(year, month, day);
        assert_eq!(
            civil_from_days(days),
            (year, month, day),
            "{year:04}-{month:02}-{day:02} is day {days}"
        );
    }

    // The timestamp the engine actually writes reads the same day back. Only
    // a post-epoch day can: `timestamp` measures with `duration_since`, whose
    // own fallback is the epoch, so a pre-1970 instant renders as 1970-01-01
    // by construction — the civil conversion above is what covers 1900.
    let leap_seconds = days_from_civil(2024, 2, 29) * 86_400;
    assert!(leap_seconds > 0);
    assert_eq!(
        timestamp(UNIX_EPOCH + Duration::from_secs(leap_seconds as u64)),
        "2024-02-29T00:00:00Z"
    );
}

#[test]
fn resume_continues_past_an_answered_question() {
    const QUESTION_WORKFLOW: &str = r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "approve-plan"
kind = "question"
"#;

    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(QUESTION_WORKFLOW);
    let mut config = RunnerConfig::new(&issue, workflow.clone(), FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("first run"), RunStatus::Waiting);

    // What the CLI's `answer` command writes into the question file.
    let path = issue.join("questions/01.md");
    let mut question = Document::read(&path).expect("question parses");
    question.front.set("answer", "yes, go ahead");
    question.front.set("state", "answered");
    question.write_atomic(&path).expect("answer is written");

    drop(runner);
    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut resumed = Runner::resume(config).expect("resume");
    assert_eq!(resumed.run().expect("resumed run"), RunStatus::Done);
    assert!(
        resumed.harness().calls().is_empty(),
        "a question step opens no harness session"
    );

    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("done"));
    assert!(
        document.body.contains("| approve-plan | - | 1 | done |"),
        "{}",
        document.body
    );
    assert!(
        !issue.join("questions/02.md").exists(),
        "no second question"
    );
}

#[test]
fn a_no_without_an_answer_no_edge_blocks_instead_of_approving() {
    // The default approval question has no edge. A `no` used to be recorded
    // as `done`, which read a rejection as permission; the run now stops
    // and says what the graph is missing.
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "approve-plan"
kind = "question"
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow.clone(), FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);

    let path = issue.join("questions/01.md");
    let mut question = Document::read(&path).expect("question parses");
    question.front.set("answer", "no");
    question.front.set("state", "answered");
    question.write_atomic(&path).expect("answer is written");

    drop(runner);
    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut resumed = Runner::resume(config).expect("resume");
    assert_eq!(resumed.run().expect("resumed run"), RunStatus::Blocked);

    let document = run_md(&issue);
    assert!(
        !document.body.contains("| approve-plan | - | 1 | done |"),
        "a no must not approve the plan: {}",
        document.body
    );
    assert!(
        document.body.contains("| approve-plan | - | 1 | blocked |"),
        "{}",
        document.body
    );
    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
    assert!(repair.contains("answer_no"), "{repair}");
}

#[test]
fn a_rejection_with_details_sends_the_plan_back_and_names_them() {
    // `no: <detail>` is one answer with two halves: the word is the
    // trigger, and the detail is what the plan is rewritten from. The
    // engine names both in the target's prompt, so the re-plan is not a
    // blind retry of the plan the person rejected.
    const PLAN_WORKFLOW: &str = r#"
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
edges = [{ to = "analyze", when = "answer_no", max = 2 }]
"#;

    let dir = TempDir::new();
    let issue = issue(&dir);
    let mut harness = FakeHarness::new();
    harness.script("analyze", writes(&issue, "spec.md", "# Plan\n".to_owned()));
    let mut config = RunnerConfig::new(&issue, workflow(PLAN_WORKFLOW), harness);
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("first run"), RunStatus::Waiting);

    let path = issue.join("questions/01.md");
    let mut question = Document::read(&path).expect("question parses");
    question
        .front
        .set("answer", "no: the API should stay synchronous");
    question.front.set("state", "answered");
    question.write_atomic(&path).expect("answer is written");

    drop(runner);
    let mut harness = FakeHarness::new();
    harness.script(
        "analyze",
        writes(&issue, "spec.md", "# Plan 2\n".to_owned()),
    );
    let mut config = RunnerConfig::new(&issue, workflow(PLAN_WORKFLOW), harness);
    config.log = Box::new(MemoryLog::new());
    let mut resumed = Runner::resume(config).expect("resume");
    assert_eq!(resumed.run().expect("resumed run"), RunStatus::Waiting);

    let calls = resumed.harness().calls();
    assert_eq!(calls.len(), 1, "the plan is written once more");
    assert!(
        calls[0]
            .prompt
            .contains("they answered: no: the API should stay synchronous"),
        "{}",
        calls[0].prompt
    );
    assert!(
        calls[0].prompt.contains("questions/01.md"),
        "the question file is named: {}",
        calls[0].prompt
    );

    let document = run_md(&issue);
    assert!(
        document.body.contains("| analyze | - | 1 | done |")
            && document.body.contains("| analyze | - | 2 | done |"),
        "the plan was written, rejected, and written again: {}",
        document.body
    );
    assert!(
        document
            .body
            .contains("| approve-plan | - | 1 | sent-back:analyze:answer_no |"),
        "{}",
        document.body
    );
    let first = Document::read(&path).expect("first question parses");
    assert_eq!(
        first.front.get("state"),
        Some("consumed"),
        "the answer was acted on, so it is not read twice"
    );
    let second = Document::read(issue.join("questions/02.md")).expect("second question");
    assert_eq!(second.front.get("state"), Some("open"));
}

#[test]
fn an_unrecognised_answer_does_not_stand_in_for_permission() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "approve-plan"
kind = "question"
"#,
    );
    fs::create_dir_all(issue.join("questions")).expect("questions folder");
    fs::write(
        issue.join("questions/01.md"),
        r#"---
kind: approve
options: yes, no
asked_by: approve-plan
state: answered
answer: maybe
---

# Question 01: approve-plan
"#,
    )
    .expect("question");
    fs::write(
        issue.join("run.md"),
        r#"---
issue: demo
workflow: implement
revision: 1
status: waiting
started: 2026-11-23T10:00:00Z
---

# Run: implement

## Log

| Step | Task | Attempt | Outcome | At |
| --- | --- | --- | --- | --- |
| approve-plan | - | 1 | waiting | 2026-11-23T10:00:01Z |
"#,
    )
    .expect("run.md");
    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::resume(config).expect("resume");
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
    assert!(repair.contains("neither yes"), "{repair}");
}

#[test]
fn a_repair_records_its_durable_round_and_redacts_failure_text() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "test"
kind = "gate"
command = "true"
"#,
    );
    let runner =
        Runner::new(RunnerConfig::new(&issue, workflow, FakeHarness::new())).expect("runner");
    let step = runner.workflow.step("test").cloned().expect("step");
    let failure = Failure {
        outcome: FailureOutcome::Failed,
        summary: "token=SENTINEL_REPAIR_TOKEN leaked".to_owned(),
        detail: Some("Authorization: Bearer SENTINEL_REPAIR_BEARER".to_owned()),
    };
    let path = runner
        .write_repair_round(&step, None, 1, 2, &failure, Some(3))
        .expect("repair writes");
    let raw = fs::read_to_string(&path).expect("repair reads");
    for secret in ["SENTINEL_REPAIR_TOKEN", "SENTINEL_REPAIR_BEARER"] {
        assert!(!raw.contains(secret), "{secret} leaked in {raw}");
    }
    assert!(raw.contains("<redacted>"), "{raw}");
    let document = Document::read(&path).expect("repair parses");
    assert_eq!(document.front.get("round"), Some("2"));
    assert_eq!(document.front.get("round_of"), Some("3"));
    assert_eq!(document.front.get("attempt"), Some("1"));
    assert_eq!(document.front.get("of"), Some("3"));
    assert!(
        document.body.contains("(round 2 of 3, attempt 1 of 3)"),
        "{}",
        document.body
    );

    // A repair without an explicit round reads the durable history from
    // `attempts/`: the second archived attempt of the step is round 2.
    fs::create_dir_all(issue.join("attempts")).expect("attempts folder");
    fs::write(issue.join("attempts/test-a1.md"), "x").expect("a1");
    fs::write(issue.join("attempts/test-a2.md"), "x").expect("a2");
    let path = runner
        .write_repair(&step, None, 1, &failure)
        .expect("repair writes");
    let document = Document::read(&path).expect("repair parses");
    assert_eq!(document.front.get("round"), Some("2"));
    assert_eq!(document.front.get("attempt"), Some("1"));
}

#[test]
fn the_run_record_redacts_record_notes_and_the_stop_note() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "test"
kind = "gate"
command = "true"
"#,
    );
    let mut runner =
        Runner::new(RunnerConfig::new(&issue, workflow, FakeHarness::new())).expect("runner");
    runner
        .record
        .push("token=SENTINEL_RECORD_NOTE_TOKEN".to_owned());
    runner.note = Some("password=SENTINEL_STOP_NOTE_PASSWORD".to_owned());
    runner.write_run().expect("run.md writes");
    let raw = fs::read_to_string(issue.join("run.md")).expect("run.md reads");
    for secret in ["SENTINEL_RECORD_NOTE_TOKEN", "SENTINEL_STOP_NOTE_PASSWORD"] {
        assert!(!raw.contains(secret), "{secret} leaked in {raw}");
    }
    assert!(raw.contains("<redacted>"), "{raw}");
}

/// A question step followed by a gate, so an accepted answer must continue to
/// the step's dependent as well as marking the question done.
fn typed_question_workflow(question_step: &str) -> String {
    format!(
        "schema = 3\nname = \"implement\"\nrevision = 1\n\n\
         {question_step}\n\n\
         [[step]]\nid = \"after\"\nkind = \"gate\"\ncommand = \"true\"\n"
    )
}

/// Write an answer into the newest question file the way the CLI and the app
/// do, then resume the run from its durable record.
fn answer_and_resume(issue: &Path, workflow: &Workflow, answer: Option<&str>) -> RunStatus {
    let path = issue.join("questions/01.md");
    let mut question = Document::read(&path).expect("question parses");
    if let Some(answer) = answer {
        question.front.set("answer", answer);
    }
    question.front.set("state", "answered");
    question.write_atomic(&path).expect("answer is written");
    let mut config = RunnerConfig::new(issue, workflow.clone(), FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut resumed = Runner::resume(config).expect("resume");
    resumed.run().expect("resumed run")
}

#[test]
fn each_typed_question_writes_its_shape_and_accepts_a_valid_answer() {
    struct Case {
        name: &'static str,
        step: &'static str,
        kind: &'static str,
        expected_options: Option<&'static str>,
        answer: &'static str,
    }
    let cases = [
        Case {
            name: "approve default",
            step: "[[step]]\nid = \"pick\"\nkind = \"question\"",
            kind: "approve",
            expected_options: Some("yes, no"),
            answer: "yes, go ahead",
        },
        Case {
            name: "select",
            step: "[[step]]\nid = \"pick\"\nkind = \"question\"\nask = \"select\"\n\
                   options = [\"A\", \"B\"]",
            kind: "select",
            expected_options: Some("A, B"),
            answer: "B",
        },
        Case {
            name: "multi subset",
            step: "[[step]]\nid = \"pick\"\nkind = \"question\"\nask = \"multi\"\n\
                   options = [\"A\", \"B\", \"C\"]",
            kind: "multi",
            expected_options: Some("A, B, C"),
            answer: "C, A",
        },
        Case {
            name: "text with a comma",
            step: "[[step]]\nid = \"pick\"\nkind = \"question\"\nask = \"text\"",
            kind: "text",
            expected_options: None,
            answer: "ship it, with the comma intact",
        },
    ];
    for case in cases {
        let dir = TempDir::new();
        let issue = issue(&dir);
        let workflow = workflow(&typed_question_workflow(case.step));
        let mut config = RunnerConfig::new(&issue, workflow.clone(), FakeHarness::new());
        config.log = Box::new(MemoryLog::new());
        let mut runner = Runner::new(config).expect("runner");
        assert_eq!(
            runner.run().expect("first run"),
            RunStatus::Waiting,
            "{}: a question waits for a person",
            case.name
        );

        let question_path = issue.join("questions/01.md");
        let question = Document::read(&question_path).expect("question parses");
        assert_eq!(question.front.get("kind"), Some(case.kind), "{}", case.name);
        assert_eq!(
            question.front.get("options"),
            case.expected_options,
            "{}: options are written only when the shape has them",
            case.name
        );
        assert_eq!(question.front.get("state"), Some("open"), "{}", case.name);
        assert!(
            question.body.contains("warp-flow"),
            "{}: the question body explains the answer: {}",
            case.name,
            question.body
        );
        drop(runner);

        assert_eq!(
            answer_and_resume(&issue, &workflow, Some(case.answer)),
            RunStatus::Done,
            "{}: the valid answer proceeds",
            case.name
        );
        let answered = Document::read(&question_path).expect("question parses");
        assert_eq!(
            answered.front.get("state"),
            Some("consumed"),
            "{}: the accepted answer is consumed",
            case.name
        );
        assert!(
            !issue.join("questions/02.md").exists(),
            "{}: an accepted answer asks no second question",
            case.name
        );
        let record = run_md(&issue);
        assert_eq!(record.front.get("status"), Some("done"), "{}", case.name);
        assert!(
            record.body.contains("| pick | - | 1 | done |"),
            "{}: the question row is done: {}",
            case.name,
            record.body
        );
        assert!(
            record.body.contains("| after | - | 1 | passed |"),
            "{}: the typed question proceeds to its dependent: {}",
            case.name,
            record.body
        );
    }
}

#[test]
fn an_invalid_typed_answer_blocks_with_a_repair_and_never_completes() {
    struct Case {
        name: &'static str,
        step: &'static str,
        answer: Option<String>,
        expected: Vec<&'static str>,
    }
    let long_text = "x".repeat(crate::graph::MAX_TEXT_ANSWER_CHARS + 1);
    let select = "[[step]]\nid = \"pick\"\nkind = \"question\"\nask = \"select\"\n\
                  options = [\"A\", \"B\"]";
    let multi = "[[step]]\nid = \"pick\"\nkind = \"question\"\nask = \"multi\"\n\
                 options = [\"A\", \"B\", \"C\"]";
    let text = "[[step]]\nid = \"pick\"\nkind = \"question\"\nask = \"text\"";
    let cases = vec![
        Case {
            name: "select missing answer",
            step: select,
            answer: None,
            expected: vec!["no `answer:` value", "exactly one of", "`A`", "`B`"],
        },
        Case {
            name: "select unknown option",
            step: select,
            answer: Some("C".to_owned()),
            expected: vec![
                "`C` is not one of the options",
                "exactly one of",
                "`A`",
                "`B`",
            ],
        },
        Case {
            name: "multi unknown option",
            step: multi,
            answer: Some("A, D".to_owned()),
            expected: vec![
                "`D` is not one of the options",
                "one or more of",
                "`A`",
                "`B`",
                "`C`",
            ],
        },
        Case {
            name: "multi repeated option",
            step: multi,
            answer: Some("A, A".to_owned()),
            expected: vec!["`A` is listed more than once", "each at most once"],
        },
        Case {
            name: "multi empty entry",
            step: multi,
            answer: Some("A,,B".to_owned()),
            expected: vec!["empty option between commas", "one or more of"],
        },
        Case {
            name: "text blank",
            step: text,
            answer: Some("   ".to_owned()),
            expected: vec!["no `answer:` value", "non-empty text"],
        },
        Case {
            name: "text over the bound",
            step: text,
            answer: Some(long_text),
            expected: vec!["4001 characters", "non-empty text", "4000"],
        },
    ];
    for case in cases {
        let dir = TempDir::new();
        let issue = issue(&dir);
        let workflow = workflow(&typed_question_workflow(case.step));
        let mut config = RunnerConfig::new(&issue, workflow.clone(), FakeHarness::new());
        config.log = Box::new(MemoryLog::new());
        let mut runner = Runner::new(config).expect("runner");
        assert_eq!(
            runner.run().expect("first run"),
            RunStatus::Waiting,
            "{}",
            case.name
        );
        drop(runner);

        assert_eq!(
            answer_and_resume(&issue, &workflow, case.answer.as_deref()),
            RunStatus::Blocked,
            "{}: an invalid answer blocks the run",
            case.name
        );
        let repair_path = issue.join("repairs/01.md");
        let repair = fs::read_to_string(&repair_path)
            .unwrap_or_else(|_| panic!("{}: a repair is written", case.name));
        for needle in &case.expected {
            assert!(
                repair.contains(needle),
                "{}: repair names `{needle}`:\n{repair}",
                case.name
            );
        }
        let question = Document::read(issue.join("questions/01.md")).expect("question parses");
        assert_eq!(
            question.front.get("state"),
            Some("open"),
            "{}: a refused answer is reopened for correction, never consumed",
            case.name
        );
        assert_eq!(
            question.front.get("answer"),
            None,
            "{}: the invalid answer is removed so the correction is explicit",
            case.name
        );
        let record = run_md(&issue);
        assert_eq!(
            record.front.get("status"),
            Some("blocked"),
            "{}: the record is blocked",
            case.name
        );
        assert!(
            record.body.contains("| pick | - | 1 | blocked |"),
            "{}: the step row is blocked, not done: {}",
            case.name,
            record.body
        );
        assert!(
            !record.body.contains("| pick | - | 1 | done |")
                && !record.body.contains("| after | - | 1 | passed |"),
            "{}: an invalid answer never completes the question or its dependent: {}",
            case.name,
            record.body
        );
        assert!(
            !issue.join("questions/02.md").exists(),
            "{}: a blocked answer does not open a second question",
            case.name
        );
    }
}

#[test]
fn a_corrected_answer_after_invalid_block_is_read_on_continue_and_retry() {
    let reasons = [ResumeReason::Continue, ResumeReason::Retry];
    for block_reason in reasons {
        for fix_reason in reasons {
            let dir = TempDir::new();
            let issue = issue(&dir);
            let workflow = workflow(
                r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "pick"
kind = "question"
ask = "select"
options = ["A", "B"]

[[step]]
id = "after"
kind = "gate"
command = "true"
depends_on = ["pick"]
"#,
            );
            let mut config = RunnerConfig::new(&issue, workflow.clone(), FakeHarness::new());
            config.log = Box::new(MemoryLog::new());
            let mut runner = Runner::new(config).expect("runner");
            assert_eq!(runner.run().expect("first run"), RunStatus::Waiting);
            drop(runner);

            let path = issue.join("questions/01.md");
            let original = Document::read(&path).expect("question parses");
            let nonce = original.front.get("nonce").expect("nonce").to_owned();

            let mut question = original;
            question.front.set("answer", "C");
            question.front.set("state", "answered");
            question
                .write_atomic(&path)
                .expect("invalid answer written");

            let mut config = RunnerConfig::new(&issue, workflow.clone(), FakeHarness::new());
            config.log = Box::new(MemoryLog::new());
            config.resume = block_reason;
            let mut blocked = Runner::resume(config).expect("resume blocked");
            assert_eq!(
                blocked.run().expect("invalid answer blocks"),
                RunStatus::Blocked
            );
            drop(blocked);

            let reopened = Document::read(&path).expect("reopened question parses");
            assert_eq!(reopened.front.get("state"), Some("open"));
            assert_eq!(reopened.front.get("nonce"), Some(nonce.as_str()));
            assert_eq!(reopened.front.get("answer"), None);
            let record = run_md(&issue);
            assert_eq!(
                record.front.get("waiting_question"),
                Some("questions/01.md"),
                "binding survives the block"
            );
            assert_eq!(record.front.get("waiting_nonce"), Some(nonce.as_str()));
            assert!(!issue.join("questions/02.md").exists());
            let summary = crate::summary::render(&issue, &workflow, None).expect("summary renders");
            let question_line = summary
                .lines()
                .find(|line| line.contains("questions/01.md"))
                .expect("summary lists question 01");
            assert!(
                question_line.contains("| open |"),
                "summary must not report a rejected answer as answered: {question_line}"
            );

            // Correct the very file the repair named and resume.
            let mut question = Document::read(&path).expect("question parses");
            question.front.set("answer", "B");
            question.front.set("state", "answered");
            question
                .write_atomic(&path)
                .expect("corrected answer written");

            let mut config = RunnerConfig::new(&issue, workflow.clone(), FakeHarness::new());
            config.log = Box::new(MemoryLog::new());
            config.resume = fix_reason;
            let mut fixed = Runner::resume(config).expect("resume fixed");
            assert_eq!(
                fixed.run().expect("corrected run"),
                RunStatus::Done,
                "{block_reason:?} / {fix_reason:?}"
            );
            drop(fixed);

            let consumed = Document::read(&path).expect("question parses");
            assert_eq!(consumed.front.get("state"), Some("consumed"));
            assert_eq!(consumed.front.get("answer"), Some("B"));
            let record = run_md(&issue);
            assert!(
                record.body.contains("| pick | - | 1 | done |"),
                "{}",
                record.body
            );
            assert!(
                record.body.contains("| after | - | 1 | passed |"),
                "{}",
                record.body
            );
            assert_eq!(record.front.get("waiting_question"), None);
            assert_eq!(record.front.get("waiting_nonce"), None);
            assert!(!issue.join("questions/02.md").exists());
            let evidence = crate::evidence::StepEvidence::read(&issue.join("steps/pick.md"))
                .expect("question evidence");
            assert_eq!(evidence.outcome, "done");
            assert_eq!(evidence.attempt, 1);
        }
    }
}

#[test]
fn resuming_reopened_question_without_correction_waits_on_the_same_file() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "approve-plan"
kind = "question"
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow.clone(), FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("first run"), RunStatus::Waiting);
    drop(runner);

    let path = issue.join("questions/01.md");
    let mut question = Document::read(&path).expect("question parses");
    question.front.set("answer", "maybe");
    question.front.set("state", "answered");
    question.write_atomic(&path).expect("answer written");

    let mut config = RunnerConfig::new(&issue, workflow.clone(), FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut blocked = Runner::resume(config).expect("resume");
    assert_eq!(blocked.run().expect("blocked run"), RunStatus::Blocked);
    drop(blocked);

    // Resume once before touching the file: still the same open question.
    let mut config = RunnerConfig::new(&issue, workflow.clone(), FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut still_waiting = Runner::resume(config).expect("resume");
    assert_eq!(still_waiting.run().expect("run"), RunStatus::Waiting);
    drop(still_waiting);
    assert!(!issue.join("questions/02.md").exists());
    assert_eq!(
        run_md(&issue).front.get("waiting_question"),
        Some("questions/01.md")
    );

    let mut question = Document::read(&path).expect("question parses");
    question.front.set("answer", "yes");
    question.front.set("state", "answered");
    question.write_atomic(&path).expect("yes written");
    let mut config = RunnerConfig::new(&issue, workflow.clone(), FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut resumed = Runner::resume(config).expect("resume");
    assert_eq!(resumed.run().expect("run"), RunStatus::Done);
    assert_eq!(
        Document::read(&path).expect("question").front.get("state"),
        Some("consumed")
    );
    assert!(!issue.join("questions/02.md").exists());
}

#[test]
fn an_edgeless_no_reopens_the_question_and_names_the_fixed_pin() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "approve-plan"
kind = "question"
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow.clone(), FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("first run"), RunStatus::Waiting);
    drop(runner);

    let path = issue.join("questions/01.md");
    let mut question = Document::read(&path).expect("question parses");
    question.front.set("answer", "no");
    question.front.set("state", "answered");
    question.write_atomic(&path).expect("no written");

    let mut config = RunnerConfig::new(&issue, workflow.clone(), FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut resumed = Runner::resume(config).expect("resume");
    assert_eq!(resumed.run().expect("run"), RunStatus::Blocked);
    drop(resumed);

    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair");
    assert!(repair.contains("answer_no"), "{repair}");
    assert!(
        repair.contains("The pinned flow is fixed for this run"),
        "{repair}"
    );
    assert!(!repair.contains("Add an `edges"), "{repair}");
    assert_eq!(
        Document::read(&path).expect("question").front.get("state"),
        Some("open"),
        "edgeless rejection is not consumed and is open for a corrected answer"
    );

    let mut question = Document::read(&path).expect("question parses");
    question.front.set("answer", "yes");
    question.front.set("state", "answered");
    question.write_atomic(&path).expect("yes written");
    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut resumed = Runner::resume(config).expect("resume");
    assert_eq!(resumed.run().expect("run"), RunStatus::Done);
    assert!(!issue.join("questions/02.md").exists());
}

#[test]
fn paused_write_run_omits_running_and_keeps_resume_position() {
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
    let mut runner = Runner::new(RunnerConfig::new(&issue, workflow, FakeHarness::new()))
        .expect("runner builds");
    runner.current_step = Some("code@01".to_owned());
    runner.status = RunStatus::Running;
    runner.write_run().expect("running write");
    assert_eq!(run_md(&issue).front.get("running"), Some("code@01"));

    runner.status = RunStatus::Paused;
    runner.write_run().expect("paused write");
    let document = run_md(&issue);
    assert_eq!(document.front.get("status"), Some("paused"));
    assert_eq!(document.front.get("running"), None);
    assert_eq!(runner.current_step.as_deref(), Some("code@01"));
}

#[test]
fn adopt_question_validates_before_mutating_and_matches_task_numerically() {
    let dir = TempDir::new();
    let issue_dir = issue(&dir);
    fs::write(
        issue_dir.join("issues/01-first.md"),
        task_text(1, "First task", "ready-for-agent"),
    )
    .expect("task file");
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
    let mut runner =
        Runner::new(RunnerConfig::new(&issue_dir, workflow, FakeHarness::new())).expect("runner");
    let step = runner.workflow.step("code").cloned().expect("step");
    let task = Issue::open(&issue_dir)
        .expect("issue")
        .task(1)
        .cloned()
        .expect("task 01");
    fs::create_dir_all(issue_dir.join("questions")).expect("questions dir");

    let unpadded = issue_dir.join("questions/ask-code-task-01.md");
    fs::write(
        &unpadded,
        "---\nkind: question\nasked_by: code\nstate: open\ntask: 1\nnonce: planted\n---\n\n# Q\n",
    )
    .expect("ask written");
    runner
        .adopt_question(&step, Some(&task), &unpadded)
        .expect("unpadded numeric task 1 matches task 01");
    let adopted = Document::read(&unpadded).expect("adopted parses");
    let nonce = adopted.front.get("nonce").expect("nonce set").to_owned();
    assert_ne!(nonce, "planted");
    assert_eq!(runner.waiting_nonce.as_deref(), Some(nonce.as_str()));

    let cases = [
        (
            "wrong number",
            "---\nkind: question\nasked_by: code\nstate: open\ntask: 2\n---\n\n# Q\n",
        ),
        (
            "non-numeric task",
            "---\nkind: question\nasked_by: code\nstate: open\ntask: one\n---\n\n# Q\n",
        ),
        (
            "wrong asked_by",
            "---\nkind: question\nasked_by: other\nstate: open\ntask: 1\n---\n\n# Q\n",
        ),
    ];
    for (label, contents) in cases {
        let path = issue_dir.join(format!("questions/case-{label}.md"));
        fs::write(&path, contents).expect("case file written");
        let before = fs::read(&path).expect("read before");
        assert!(
            runner.adopt_question(&step, Some(&task), &path).is_err(),
            "{label}: must be refused"
        );
        assert_eq!(
            fs::read(&path).expect("read after"),
            before,
            "{label}: failed adoption left file untouched"
        );
    }
    assert_eq!(runner.waiting_nonce.as_deref(), Some(nonce.as_str()));
}

#[test]
fn dispatched_malformed_ask_retries_within_budget_and_updates_evidence() {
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

    // Recovery: malformed ask on attempt 1, a valid ask on attempt 2.
    {
        let dir = TempDir::new();
        let issue = issue(&dir);
        let mut harness = FakeHarness::new();
        harness.script(
            "code",
            writes(
                &issue,
                "questions/ask-code.md",
                "---\nkind: approve\nasked_by: code\nstate: open\n---\n\n# Q\n".to_owned(),
            ),
        );
        harness.script(
            "code",
            writes(
                &issue,
                "questions/ask-code.md",
                "---\nkind: question\nasked_by: code\nstate: open\n---\n\n# Valid ask\n".to_owned(),
            ),
        );
        let mut config = RunnerConfig::new(&issue, workflow.clone(), harness);
        config.max_attempts = 2;
        config.log = Box::new(MemoryLog::new());
        let mut runner = Runner::new(config).expect("runner");
        assert_eq!(
            runner.run().expect("run recovers"),
            RunStatus::Waiting,
            "a malformed ask within budget is retried like inline and can recover"
        );
        assert_eq!(runner.harness().calls().len(), 2);
        let first = crate::evidence::StepEvidence::read(&issue.join("attempts/code-a1.md"))
            .expect("attempt 1 evidence");
        assert_eq!(first.outcome, "blocked", "attempt 1 was never a done");
        let record = run_md(&issue);
        assert!(
            record.body.contains("| code | - | 1 | blocked |"),
            "{}",
            record.body
        );
        assert!(!record.body.contains("| code | - | 1 | done |"));
        assert!(
            record.body.contains("| code | - | 2 | waiting |"),
            "{}",
            record.body
        );
        assert_eq!(record.front.get("running"), None);
        assert_eq!(
            record.front.get("waiting_question"),
            Some("questions/ask-code.md")
        );
    }

    // Budget exhaustion: two malformed asks block only after the second.
    {
        let dir = TempDir::new();
        let issue = issue(&dir);
        let mut harness = FakeHarness::new();
        harness.script(
            "code",
            writes(
                &issue,
                "questions/ask-code.md",
                "---\nkind: approve\nasked_by: code\nstate: open\n---\n\n# First\n".to_owned(),
            ),
        );
        harness.script(
            "code",
            writes(
                &issue,
                "questions/ask-code.md",
                "---\nkind: approve\nasked_by: code\nstate: open\n---\n\n# Second rewrite\n"
                    .to_owned(),
            ),
        );
        let mut config = RunnerConfig::new(&issue, workflow, harness);
        config.max_attempts = 2;
        config.log = Box::new(MemoryLog::new());
        let mut runner = Runner::new(config).expect("runner");
        assert_eq!(runner.run().expect("run blocks"), RunStatus::Blocked);
        assert_eq!(runner.harness().calls().len(), 2);
        for round in [1, 2] {
            let evidence = crate::evidence::StepEvidence::read(
                &issue.join(format!("attempts/code-a{round}.md")),
            )
            .expect("attempt evidence exists");
            assert_eq!(
                evidence.outcome, "blocked",
                "round {round} left no done evidence"
            );
            let repair = fs::read_to_string(issue.join(format!("repairs/{round:02}.md")))
                .expect("repair written for attempt");
            assert!(repair.contains("ask-code.md"), "{repair}");
        }
        let canonical = crate::evidence::StepEvidence::read(&issue.join("steps/code.md"))
            .expect("canonical evidence");
        assert_eq!(canonical.outcome, "blocked");
        let record = run_md(&issue);
        assert!(!record.body.contains("| done |"), "{}", record.body);
        assert_eq!(record.front.get("running"), None);
    }
}

#[test]
fn question_waiting_is_canonical_only_and_answer_archives_a1_once() {
    let dir = TempDir::new();
    let issue = issue(&dir);
    let workflow = workflow(
        r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "approve-plan"
kind = "question"
"#,
    );
    let mut config = RunnerConfig::new(&issue, workflow.clone(), FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut runner = Runner::new(config).expect("runner");
    assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
    drop(runner);

    let waiting = crate::evidence::StepEvidence::read(&issue.join("steps/approve-plan.md"))
        .expect("canonical waiting evidence");
    assert_eq!(waiting.outcome, "waiting");
    assert_eq!(waiting.attempt, 1);
    assert_eq!(waiting.round, Some(1));
    assert!(
        !issue.join("attempts/approve-plan-a1.md").exists(),
        "waiting is not archived as an attempt"
    );
    assert_eq!(
        crate::evidence::attempt_high_water(&issue, "approve-plan", None),
        0
    );

    let path = issue.join("questions/01.md");
    let mut question = Document::read(&path).expect("question parses");
    question.front.set("answer", "yes");
    question.front.set("state", "answered");
    question.write_atomic(&path).expect("answer written");

    let mut config = RunnerConfig::new(&issue, workflow, FakeHarness::new());
    config.log = Box::new(MemoryLog::new());
    let mut resumed = Runner::resume(config).expect("resume");
    assert_eq!(resumed.run().expect("run"), RunStatus::Done);

    let archived = crate::evidence::StepEvidence::read(&issue.join("attempts/approve-plan-a1.md"))
        .expect("single attempt archive exists");
    assert_eq!(archived.outcome, "done");
    assert_eq!(archived.round, Some(1));
    assert_eq!(archived.attempt, 1);
    assert!(!issue.join("attempts/approve-plan-a2.md").exists());
    let canonical = crate::evidence::StepEvidence::read(&issue.join("steps/approve-plan.md"))
        .expect("canonical done evidence");
    assert_eq!(canonical.round, Some(1));
    assert_eq!(canonical.outcome, "done");
    assert!(
        run_md(&issue)
            .body
            .contains("| approve-plan | - | 1 | done |"),
        "{}",
        run_md(&issue).body
    );
}
