use super::*;

use std::fs;
use std::path::{Path, PathBuf};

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
