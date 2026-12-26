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
