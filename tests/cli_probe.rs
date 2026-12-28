//! Probe: headless CLI parity over the real binary.
//!
//! Every test drives `warp-flow-cli` as a subprocess against a temporary git
//! repository, so the evidence is the binary's real output, exit code and the
//! files it left on disk: `new` through `run_create`, `flow validate`/`create`,
//! JSON records, undriven abandon, refusal to signal a non-CLI lock owner, a
//! real CLI-driven run paused/abandoned by `SIGUSR1`/`SIGUSR2`, and review
//! refusal/apply.

use std::fs;
#[cfg(unix)]
use std::fs::{File, OpenOptions};
#[cfg(unix)]
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::{Child, ExitStatus};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(unix)]
use std::time::{Duration, Instant};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use warp_flow_core::artifact::Document;
use warp_flow_core::graph::Workflow;
use warp_flow_core::layout;

const GATE_WORKFLOW: &str = r#"
schema = 3
name = "probe"
revision = 1

[[step]]
id = "check"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 30
"#;

const MARKER_WORKFLOW: &str = r#"
schema = 3
name = "probe"
revision = 1

[[step]]
id = "check"
kind = "gate"
command = "touch .scratch/demo/ran"
cwd = "."
timeout_secs = 30
"#;

#[cfg(unix)]
const SLEEPING_WORKFLOW: &str = r#"
schema = 3
name = "probe"
revision = 1
max_parallel = 1

[[step]]
id = "wait"
kind = "gate"
command = "touch .scratch/demo/started && sleep 1.2"
cwd = "."
timeout_secs = 20

[[step]]
id = "after"
kind = "gate"
command = "touch .scratch/demo/after"
cwd = "."
timeout_secs = 20
depends_on = ["wait"]
"#;

const REVIEW_WORKFLOW: &str = r#"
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

[[step.edges]]
to = "code"
when = "verdict_changes"
max = 2
"#;

const TASK_TEXT: &str = "# 01: Only task\n\n\
**What to build:** a change that survives review.\n\
**Blocked by:** None\n\
**Status:** ready-for-agent\n\
**Category:** feature\n\
**Branch:** agent/01-only-task\n\n\
- [ ] Acceptance criterion 1\n";

const REVIEW_RUN: &str = "---\nissue: demo\nworkflow: review\nrevision: 1\nstatus: blocked\n\
max_attempts: 3\nstarted: 2026-01-01T00:00:00Z\nupdated: 2026-01-05T00:00:00Z\n---\n\n\
# Run: review\n\n## Log\n\n| Step | Task | Attempt | Outcome | At |\n\
| --- | --- | --- | --- | --- |\n\
| code | 01 | 1 | done | 2026-01-01T00:01:00Z |\n\
| test | 01 | 1 | passed | 2026-01-01T00:02:00Z |\n\
| review | 01 | 1 | done | 2026-01-01T00:03:00Z |\n";

/// A temporary directory removed on drop.
struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "warp-flow-cli-probe-{tag}-{}-{nanos}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("scratch directory");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn empty_git_config(&self) -> PathBuf {
        let path = self.path.join("gitconfig-empty");
        fs::write(&path, "").expect("empty git config");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn cli_bin() -> &'static str {
    env!("CARGO_BIN_EXE_warp-flow-cli")
}

fn git(dir: &Path, empty_config: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", empty_config)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?} in {} failed:\n{}\n{}",
        dir.display(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn init_repo(root: &Path, empty_config: &Path) {
    fs::create_dir_all(root).expect("repository directory");
    git(
        root,
        empty_config,
        &["init", "--initial-branch=main", "--quiet"],
    );
    git(
        root,
        empty_config,
        &["config", "user.email", "probe@example.com"],
    );
    git(root, empty_config, &["config", "user.name", "CLI Probe"]);
    git(root, empty_config, &["config", "commit.gpgsign", "false"]);
}

fn commit_all(repo: &Path, empty_config: &Path, message: &str) {
    git(repo, empty_config, &["add", "-A"]);
    git(repo, empty_config, &["commit", "--quiet", "-m", message]);
}

/// A repository with one committed flow file and no issue folder yet.
fn repo_with_flow(tag: &str, workflow: &str) -> (Scratch, PathBuf, PathBuf) {
    let scratch = Scratch::new(tag);
    let empty_config = scratch.empty_git_config();
    let repo = scratch.path().join("repo");
    init_repo(&repo, &empty_config);
    let flow_path = layout::workflow_file(&repo);
    fs::create_dir_all(flow_path.parent().expect("flow folder")).expect(".flow");
    fs::write(&flow_path, workflow).expect("flow file");
    commit_all(&repo, &empty_config, "flow");
    (scratch, repo, empty_config)
}

/// A committed repository with one pinned issue folder (`.scratch/demo`) and
/// the pinned graph.
fn repo_with_issue(tag: &str, workflow: &str) -> (Scratch, PathBuf, PathBuf, PathBuf) {
    let scratch = Scratch::new(tag);
    let empty_config = scratch.empty_git_config();
    let repo = scratch.path().join("repo");
    init_repo(&repo, &empty_config);
    let flow_path = layout::workflow_file(&repo);
    fs::create_dir_all(flow_path.parent().expect("flow folder")).expect(".flow");
    fs::write(&flow_path, workflow).expect("flow file");
    let issue = repo.join(".scratch/demo");
    fs::create_dir_all(issue.join("issues")).expect("issue folder");
    fs::write(layout::pinned_workflow(&issue), workflow).expect("pinned workflow");
    fs::write(
        issue.join("spec.md"),
        "---\ntitle: Probe\n---\n\n# Probe\n\nThe request.\n",
    )
    .expect("spec");
    commit_all(&repo, &empty_config, "issue fixture");
    (scratch, repo, issue, empty_config)
}

fn run_cli(args: &[String]) -> Output {
    Command::new(cli_bin())
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()
        .expect("warp-flow-cli runs")
}

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn code(output: &Output) -> i32 {
    output.status.code().unwrap_or(-1)
}

fn assert_exit(output: &Output, expected: i32) {
    assert_eq!(
        code(output),
        expected,
        "expected exit {expected}, got {}\nstdout:\n{}\nstderr:\n{}",
        code(output),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "stdout is not one JSON value: {error}\nstdout:\n{}\nstderr:\n{}",
            stdout(output),
            stderr(output)
        )
    })
}

fn path_str(path: &Path) -> String {
    path.display().to_string()
}

#[test]
fn new_creates_the_issue_spec_pin_and_reports_json() {
    let (scratch, repo, empty_config) = repo_with_flow("new", GATE_WORKFLOW);
    let notes = scratch.path().join("notes.md");
    fs::write(&notes, "# Notes\n\nSome context.\n").expect("source file");

    let output = run_cli(&[
        "new".to_owned(),
        path_str(&repo),
        "--request".to_owned(),
        "Fix the login\nBecause the retry loops.".to_owned(),
        "--title".to_owned(),
        "Login fix".to_owned(),
        "--slug".to_owned(),
        "login-fix".to_owned(),
        "--source".to_owned(),
        path_str(&notes),
        "--json".to_owned(),
    ]);
    assert_exit(&output, 0);
    let value = json(&output);
    assert_eq!(value["dry_run"], false);
    assert_eq!(
        Path::new(value["repo"].as_str().expect("repo"))
            .canonicalize()
            .expect("canonical repo"),
        repo.canonicalize().expect("canonical repo")
    );
    assert_eq!(value["id"], "login-fix");
    assert_eq!(value["title"], "Login fix");
    assert_eq!(value["flow"], "probe");
    let dir = PathBuf::from(value["dir"].as_str().expect("dir"));
    assert_eq!(dir, repo.join(".scratch/login-fix"));
    assert!(dir.join("spec.md").is_file(), "spec.md was written");
    let spec = fs::read_to_string(dir.join("spec.md")).expect("spec");
    assert!(spec.contains("# Login fix"), "{spec}");
    assert!(spec.contains("Because the retry loops."), "{spec}");
    assert!(spec.contains("attachments/notes.md"), "{spec}");
    assert!(dir.join("attachments/notes.md").is_file());
    let pinned = Workflow::read(layout::pinned_workflow(&dir)).expect("the flow was pinned");
    assert_eq!(pinned.name, "probe");
    assert_eq!(pinned.revision, 1);

    // A second run with the same slug gets the next free folder and takes the
    // human path (the issue path) without --json.
    let output = run_cli(&[
        "new".to_owned(),
        path_str(&repo),
        "--request".to_owned(),
        "Fix the login again".to_owned(),
        "--title".to_owned(),
        "Login fix".to_owned(),
        "--slug".to_owned(),
        "login-fix".to_owned(),
    ]);
    assert_exit(&output, 0);
    let second = repo.join(".scratch/login-fix-2");
    assert_eq!(stdout(&output).trim(), path_str(&second));
    assert!(second.join("spec.md").is_file());
    assert!(second.join("workflow.toml").is_file());

    // --dry-run reports the target and writes nothing, in JSON and text.
    let output = run_cli(&[
        "new".to_owned(),
        path_str(&repo),
        "--request".to_owned(),
        "Never written".to_owned(),
        "--slug".to_owned(),
        "never-written".to_owned(),
        "--dry-run".to_owned(),
        "--json".to_owned(),
    ]);
    assert_exit(&output, 0);
    let value = json(&output);
    assert_eq!(value["dry_run"], true);
    assert_eq!(value["id"], "never-written");
    let target = repo.join(".scratch/never-written");
    assert_eq!(value["dir"], path_str(&target));
    assert!(!target.exists(), "the dry run wrote the issue folder");

    let output = run_cli(&[
        "new".to_owned(),
        path_str(&repo),
        "--request".to_owned(),
        "Never written either".to_owned(),
        "--slug".to_owned(),
        "never-written-2".to_owned(),
        "--dry-run".to_owned(),
    ]);
    assert_exit(&output, 0);
    assert!(stdout(&output).contains("would create"));
    assert!(stdout(&output).contains("never-written-2"));
    assert!(!repo.join(".scratch/never-written-2").exists());

    // An effort the flow cannot honour fails clearly instead of silently
    // pinning the declared effort; nothing is created.
    let output = run_cli(&[
        "new".to_owned(),
        path_str(&repo),
        "--request".to_owned(),
        "Effort requested".to_owned(),
        "--slug".to_owned(),
        "effort-run".to_owned(),
        "--effort".to_owned(),
        "high".to_owned(),
        "--json".to_owned(),
    ]);
    assert_exit(&output, 3);
    assert!(!repo.join(".scratch/effort-run").exists());

    // No flow in the repository is a clean command error, not a half-created
    // unpinned run.
    let bare_root = scratch.path().join("bare");
    init_repo(&bare_root, &empty_config);
    fs::write(bare_root.join("readme.md"), "hi\n").expect("readme");
    commit_all(&bare_root, &empty_config, "initial");
    let output = run_cli(&[
        "new".to_owned(),
        path_str(&bare_root),
        "--request".to_owned(),
        "No flow here".to_owned(),
        "--json".to_owned(),
    ]);
    assert_exit(&output, 3);
    assert!(stderr(&output).contains("no flows"), "{}", stderr(&output));
    assert!(!bare_root.join(".scratch").exists());
}

#[test]
fn flow_validate_and_create_collect_diagnostics_and_never_overwrite() {
    let scratch = Scratch::new("flow");
    let empty_config = scratch.empty_git_config();
    let repo = scratch.path().join("repo");
    init_repo(&repo, &empty_config);
    fs::write(repo.join("readme.md"), "hi\n").expect("readme");
    commit_all(&repo, &empty_config, "initial");

    let bad_file = scratch.path().join("bad.toml");
    fs::write(
        &bad_file,
        r#"
schema = 3
name = "broken"
revision = 1

[[step]]
id = "test"
kind = "gate"
command = "REPLACE: the repository's test command"
cwd = "."
timeout_secs = 0
"#,
    )
    .expect("bad flow");
    let output = run_cli(&[
        "flow".to_owned(),
        "validate".to_owned(),
        path_str(&bad_file),
        "--json".to_owned(),
    ]);
    assert_exit(&output, 2);
    let value = json(&output);
    assert!(value["blocking"].as_u64().expect("blocking") >= 2);
    let diagnostics = value["targets"][0]["diagnostics"]
        .as_array()
        .expect("diagnostics");
    assert!(
        diagnostics
            .iter()
            .any(|entry| entry["code"] == "replace-placeholder")
    );
    assert!(
        diagnostics
            .iter()
            .any(|entry| entry["code"] == "gate-timeout-zero")
    );
    assert!(
        diagnostics
            .iter()
            .all(|entry| entry["fix"].as_str().is_some_and(|fix| !fix.is_empty())),
        "every diagnostic carries its fix hint"
    );

    // flow create refuses the broken graph with the same diagnostics and
    // writes nothing.
    let output = run_cli(&[
        "flow".to_owned(),
        "create".to_owned(),
        path_str(&repo),
        path_str(&bad_file),
        "--json".to_owned(),
    ]);
    assert_exit(&output, 2);
    let value = json(&output);
    assert_eq!(value["blocking"], 2);
    assert!(!layout::dir(&repo).exists(), "a refused create wrote .flow");

    let good_file = scratch.path().join("good.toml");
    fs::write(&good_file, GATE_WORKFLOW).expect("good flow");
    let output = run_cli(&[
        "flow".to_owned(),
        "create".to_owned(),
        path_str(&repo),
        path_str(&good_file),
        "--json".to_owned(),
    ]);
    assert_exit(&output, 0);
    let value = json(&output);
    assert_eq!(value["created"], true);
    assert_eq!(value["id"], "probe");
    assert_eq!(value["source"], "legacy");
    assert_eq!(value["revision"], 1);
    assert_eq!(value["policy_created"], false);
    assert!(
        value["notice"]
            .as_str()
            .expect("notice")
            .contains("agent policy")
    );
    assert_eq!(
        PathBuf::from(value["path"].as_str().expect("path")),
        layout::workflow_file(&repo),
        "the first flow uses the legacy slot"
    );
    assert!(layout::workflow_file(&repo).is_file());
    assert!(
        !layout::agents_dir(&repo).exists(),
        "flow create never writes an agent policy silently"
    );

    // A second flow with --id lands in the named slot; a duplicate is refused
    // and never overwrites the existing file.
    let output = run_cli(&[
        "flow".to_owned(),
        "create".to_owned(),
        path_str(&repo),
        path_str(&good_file),
        "--id".to_owned(),
        "review".to_owned(),
        "--json".to_owned(),
    ]);
    assert_exit(&output, 0);
    let value = json(&output);
    assert_eq!(value["id"], "review");
    assert_eq!(value["source"], "named");
    let named = layout::named_flow_file(&repo, "review");
    assert_eq!(PathBuf::from(value["path"].as_str().expect("path")), named);
    let before = fs::read(&named).expect("named flow");
    assert!(before.windows(7).any(|bytes| bytes == b"review\""));

    let output = run_cli(&[
        "flow".to_owned(),
        "create".to_owned(),
        path_str(&repo),
        path_str(&good_file),
        "--id".to_owned(),
        "review".to_owned(),
    ]);
    assert_exit(&output, 3);
    assert!(
        stderr(&output).contains("already exists"),
        "{}",
        stderr(&output)
    );
    assert_eq!(fs::read(&named).expect("named flow"), before);

    // flow validate on the repository sees both flows and honors --flow.
    let output = run_cli(&[
        "flow".to_owned(),
        "validate".to_owned(),
        path_str(&repo),
        "--json".to_owned(),
    ]);
    assert_exit(&output, 0);
    let value = json(&output);
    assert_eq!(value["blocking"], 0);
    assert_eq!(value["targets"].as_array().expect("targets").len(), 2);
    let output = run_cli(&[
        "flow".to_owned(),
        "validate".to_owned(),
        path_str(&repo),
        "--flow".to_owned(),
        "review".to_owned(),
        "--json".to_owned(),
    ]);
    assert_exit(&output, 0);
    let value = json(&output);
    assert_eq!(value["targets"].as_array().expect("targets").len(), 1);
    assert_eq!(value["targets"][0]["flow"]["name"], "review");

    // Missing files and unknown selections are command/could-not-validate
    // errors, not crashes.
    let output = run_cli(&[
        "flow".to_owned(),
        "validate".to_owned(),
        path_str(&scratch.path().join("gone.toml")),
        "--json".to_owned(),
    ]);
    assert_exit(&output, 3);
}

#[test]
fn status_text_prints_a_pr_wait_note() {
    let (_scratch, _repo, issue, _empty_config) = repo_with_issue("pr-status", GATE_WORKFLOW);
    fs::write(
        issue.join("run.md"),
        "---\nissue: demo\nworkflow: probe\nrevision: 1\nstatus: blocked\n\
         max_attempts: 3\nstarted: 2026-01-01T00:00:00Z\nupdated: 2026-01-05T00:00:00Z\n---\n\n\
         # Run: probe\n\n## Log\n\n| Step | Task | Attempt | Outcome | At |\n\
         | --- | --- | --- | --- | --- |\n\n\
         **Run stopped:** waiting for PR #17 to be merged: \
         https://github.com/example/repo/pull/17\n",
    )
    .expect("run.md");
    let issue_path = path_str(&issue);
    let output = run_cli(&args(&["status", &issue_path]));
    assert_exit(&output, 0);
    let text = stdout(&output);
    assert!(
        text.contains("waiting for PR #17 to be merged")
            && text.contains("https://github.com/example/repo/pull/17"),
        "status prints the PR wait note with its URL:\n{text}"
    );
}

#[test]
fn run_and_status_json_share_the_record_and_closed_records_stay_closed() {
    let (_scratch, repo, _empty_config) = repo_with_flow("status", GATE_WORKFLOW);
    let output = run_cli(&[
        "new".to_owned(),
        path_str(&repo),
        "--request".to_owned(),
        "Run the gate".to_owned(),
        "--json".to_owned(),
    ]);
    assert_exit(&output, 0);
    let issue = PathBuf::from(json(&output)["dir"].as_str().expect("dir"));

    let output = run_cli(&["run".to_owned(), path_str(&issue), "--json".to_owned()]);
    assert_exit(&output, 0);
    let value = json(&output);
    assert_eq!(value["status"], "done");
    assert_eq!(value["exit_code"], 0);
    assert!(
        value["exit_reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );
    assert_eq!(value["flow"], "probe");
    assert_eq!(value["revision"], 1);
    assert_eq!(value["max_attempts"], 3);
    let attempts = value["attempts"].as_array().expect("attempts");
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    assert_eq!(attempts[0]["step"], "check");
    assert_eq!(attempts[0]["outcome"], "passed");

    let output = run_cli(&["status".to_owned(), path_str(&issue), "--json".to_owned()]);
    assert_exit(&output, 0);
    let status = json(&output);
    assert_eq!(status["status"], "done");
    assert_eq!(status["flow"], "probe");
    assert_eq!(status["revision"], 1);
    assert_eq!(status["max_attempts"], 3);
    assert_eq!(status["front"]["status"], "done");
    assert_eq!(
        status["attempts"].as_array().expect("attempts").len(),
        attempts.len()
    );
    assert_eq!(status["attempts"][0]["step"], "check");

    // A closed record is refused by both run and abandon, unchanged.
    let before = fs::read(issue.join("run.md")).expect("run.md");
    let output = run_cli(&["run".to_owned(), path_str(&issue), "--json".to_owned()]);
    assert_exit(&output, 2);
    let value = json(&output);
    assert_eq!(value["status"], "done");
    assert_eq!(value["closed"], true);
    assert_eq!(fs::read(issue.join("run.md")).expect("run.md"), before);

    let output = run_cli(&["abandon".to_owned(), path_str(&issue), "--json".to_owned()]);
    assert_exit(&output, 2);
    let value = json(&output);
    assert_eq!(value["applied"], false);
    assert_eq!(value["outcome"], "refused");
    assert_eq!(value["status"], "done");
    assert!(value["reason"].as_str().expect("reason").contains("closed"));
    assert_eq!(fs::read(issue.join("run.md")).expect("run.md"), before);

    // resume requires a record to exist; a fresh folder is a command error.
    let fresh = repo.join(".scratch/fresh");
    fs::create_dir_all(&fresh).expect("fresh folder");
    fs::write(fresh.join("spec.md"), "---\ntitle: Fresh\n---\n\n# Fresh\n").expect("spec");
    let output = run_cli(&["resume".to_owned(), path_str(&fresh), "--json".to_owned()]);
    assert_exit(&output, 3);
    assert!(stderr(&output).contains("no run record to resume"));
}

#[test]
fn abandon_without_a_driver_records_abandoned_without_running_a_step_or_spending_attempts() {
    let (_scratch, _repo, issue, empty_config) = repo_with_issue("abandon", MARKER_WORKFLOW);
    let repo = issue.parent().and_then(Path::parent).expect("repo root");
    fs::write(
        issue.join("run.md"),
        "---\nissue: demo\nworkflow: probe\nrevision: 1\nstatus: paused\n\
max_attempts: 5\nstarted: 2026-01-01T00:00:00Z\nupdated: 2026-01-01T00:00:00Z\n---\n\n\
# Run: probe\n\n## Log\n\n| Step | Task | Attempt | Outcome | At |\n\
| --- | --- | --- | --- | --- |\n",
    )
    .expect("paused record");
    commit_all(repo, &empty_config, "paused record");

    let output = run_cli(&["abandon".to_owned(), path_str(&issue), "--json".to_owned()]);
    assert_exit(&output, 0);
    let value = json(&output);
    assert_eq!(value["verb"], "abandon");
    assert_eq!(value["applied"], true);
    assert_eq!(value["outcome"], "recorded");
    assert_eq!(value["status"], "abandoned");
    assert_eq!(value["signalled"], false);
    let document = Document::read(issue.join("run.md")).expect("run.md parses");
    assert_eq!(document.front.get("status"), Some("abandoned"));
    assert_eq!(
        document.front.get("max_attempts"),
        Some("5"),
        "recording the abandon opened no fresh attempt window"
    );
    assert!(
        !document.body.contains("| check |"),
        "no step ran on the abandon path:\n{}",
        document.body
    );
    assert!(!issue.join("ran").exists(), "the gate command never ran");
}

#[test]
fn pause_and_abandon_refuse_a_free_or_foreign_lock_without_signalling() {
    let (_scratch, repo, issue, _empty_config) = repo_with_issue("refuse", GATE_WORKFLOW);
    #[cfg(not(unix))]
    let _ = repo;
    // A free lock: pause refuses and names that no process is driving.
    let output = run_cli(&["pause".to_owned(), path_str(&issue), "--json".to_owned()]);
    assert_exit(&output, 3);
    let value = json(&output);
    assert_eq!(value["verb"], "pause");
    assert_eq!(value["applied"], false);
    assert_eq!(value["outcome"], "refused");
    assert_eq!(value["owner"], Value::Null);
    assert!(
        value["reason"]
            .as_str()
            .expect("reason")
            .contains("no process is driving"),
        "{value}"
    );

    // abandon with no driver and no record is a command error; with a paused
    // record it is tested elsewhere. This folder has no run.md yet.
    let output = run_cli(&["abandon".to_owned(), path_str(&issue), "--json".to_owned()]);
    assert_exit(&output, 3);
    let value = json(&output);
    assert_eq!(value["applied"], false);
    assert!(
        value["reason"]
            .as_str()
            .expect("reason")
            .contains("no run record")
    );

    #[cfg(unix)]
    {
        let mut sleeper = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("a foreign process to protect");
        let lock_path = repo.join(".git/.warp-flow.lock");
        let mut lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .expect("lock file");
        lock.try_lock().expect("the test holds the run lock");
        let owner = format!(
            "pid {} · warp-flow 0.1.245 · since 2026-01-01T00:00:00Z\n",
            sleeper.id()
        );
        lock.set_len(0).expect("truncate lock owner");
        lock.seek(SeekFrom::Start(0)).expect("rewind lock owner");
        lock.write_all(owner.as_bytes()).expect("write lock owner");
        lock.flush().expect("flush lock owner");

        for verb in ["pause", "abandon"] {
            let output = run_cli(&[verb.to_owned(), path_str(&issue), "--json".to_owned()]);
            assert_exit(&output, 3);
            let value = json(&output);
            assert_eq!(value["verb"], verb);
            assert_eq!(value["applied"], false);
            assert_eq!(value["outcome"], "refused");
            assert_eq!(value["signalled"], false);
            assert_eq!(value["owner"], owner.trim());
            let reason = value["reason"].as_str().expect("reason");
            assert!(reason.contains("warp-flow"), "{reason}");
            assert!(reason.contains("not a `warp-flow-cli` process"), "{reason}");
            assert!(
                sleeper.try_wait().expect("check foreign process").is_none(),
                "the foreign owner pid was signalled by {verb}"
            );
        }

        // An empty owner line reads as an unknown process and is refused too.
        lock.set_len(0).expect("truncate lock owner");
        lock.seek(SeekFrom::Start(0)).expect("rewind lock owner");
        lock.flush().expect("flush empty lock owner");
        let output = run_cli(&["pause".to_owned(), path_str(&issue), "--json".to_owned()]);
        assert_exit(&output, 3);
        let value = json(&output);
        assert_eq!(value["owner"], "an unknown process");
        assert_eq!(value["applied"], false);
        assert!(sleeper.try_wait().expect("check foreign process").is_none());

        drop(lock);
        let _ = sleeper.kill();
        let _ = sleeper.wait();
    }
}

/// A running CLI child killed on drop so a failed assertion never leaves a
/// process behind.
#[cfg(unix)]
struct ChildGuard {
    child: Option<Child>,
    status: Option<ExitStatus>,
    log: PathBuf,
}

#[cfg(unix)]
impl ChildGuard {
    fn spawn_run(repo: &Path, issue: &Path, log: PathBuf) -> Self {
        let file = File::create(&log).expect("child log");
        let child = Command::new(cli_bin())
            .args(["run".to_owned(), path_str(issue)])
            .current_dir(repo)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(file))
            .spawn()
            .expect("spawn warp-flow-cli run");
        Self {
            child: Some(child),
            status: None,
            log,
        }
    }

    fn id(&self) -> u32 {
        self.child.as_ref().map(Child::id).unwrap_or(0)
    }

    fn log_text(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }

    fn poll(&mut self) -> Option<ExitStatus> {
        if self.status.is_some() {
            return self.status;
        }
        let child = self.child.as_mut()?;
        match child.try_wait().expect("poll child") {
            Some(status) => {
                self.status = Some(status);
                self.child = None;
                Some(status)
            }
            None => None,
        }
    }

    fn wait_for_file(&mut self, path: &Path, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while !path.exists() {
            if let Some(status) = self.poll() {
                panic!(
                    "the CLI run exited ({status}) before {} appeared; log:\n{}",
                    path.display(),
                    self.log_text()
                );
            }
            if Instant::now() >= deadline {
                panic!(
                    "timed out waiting for {}; log:\n{}",
                    path.display(),
                    self.log_text()
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_timeout(&mut self, timeout: Duration) -> ExitStatus {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.poll() {
                return status;
            }
            if Instant::now() >= deadline {
                panic!(
                    "timed out waiting for the CLI run; log:\n{}",
                    self.log_text()
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[cfg(unix)]
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(unix)]
#[test]
fn a_cli_driven_run_pauses_and_resumes_by_signal() {
    let (scratch, repo, issue, _empty_config) = repo_with_issue("pause-run", SLEEPING_WORKFLOW);
    let log = scratch.path().join("run.log");
    let mut child = ChildGuard::spawn_run(&repo, &issue, log);
    let child_pid = child.id();
    child.wait_for_file(&issue.join("started"), Duration::from_secs(10));

    let output = run_cli(&["pause".to_owned(), path_str(&issue), "--json".to_owned()]);
    assert_exit(&output, 0);
    let value = json(&output);
    assert_eq!(value["verb"], "pause");
    assert_eq!(value["applied"], true);
    assert_eq!(value["outcome"], "signalled");
    assert_eq!(value["signalled"], true);
    assert_eq!(value["signal"], "SIGUSR1");
    assert_eq!(value["pid"], child_pid);
    assert!(
        value["owner"]
            .as_str()
            .expect("owner")
            .contains("warp-flow-cli"),
        "{value}"
    );

    let status = child.wait_timeout(Duration::from_secs(15));
    assert_eq!(status.code(), Some(2), "paused run exits blocked (2)");
    let document = Document::read(issue.join("run.md")).expect("run.md parses");
    assert_eq!(document.front.get("status"), Some("paused"));
    assert!(
        document.body.contains("| wait | - | 1 | passed |"),
        "the in-flight gate finished: {}",
        document.body
    );
    assert!(
        !issue.join("after").exists(),
        "the pause stopped before the next step"
    );

    // Resume continues the paused record and finishes the remaining step.
    let output = run_cli(&["resume".to_owned(), path_str(&issue), "--json".to_owned()]);
    assert_exit(&output, 0);
    let value = json(&output);
    assert_eq!(value["status"], "done");
    assert_eq!(value["exit_code"], 0);
    let document = Document::read(issue.join("run.md")).expect("run.md parses");
    assert_eq!(document.front.get("status"), Some("done"));
    assert!(
        issue.join("after").is_file(),
        "resume ran the remaining step"
    );
}

#[cfg(unix)]
#[test]
fn a_cli_driven_run_abandons_by_signal() {
    let (scratch, repo, issue, _empty_config) = repo_with_issue("abandon-run", SLEEPING_WORKFLOW);
    let log = scratch.path().join("run.log");
    let mut child = ChildGuard::spawn_run(&repo, &issue, log);
    let child_pid = child.id();
    child.wait_for_file(&issue.join("started"), Duration::from_secs(10));

    let output = run_cli(&["abandon".to_owned(), path_str(&issue), "--json".to_owned()]);
    assert_exit(&output, 0);
    let value = json(&output);
    assert_eq!(value["verb"], "abandon");
    assert_eq!(value["applied"], true);
    assert_eq!(value["signalled"], true);
    assert_eq!(value["signal"], "SIGUSR2");
    assert_eq!(value["pid"], child_pid);
    assert_eq!(value["outcome"], "abandoned");
    assert_eq!(value["recorded"], true);
    assert_eq!(value["status"], "abandoned");

    let status = child.wait_timeout(Duration::from_secs(15));
    assert_eq!(status.code(), Some(2), "abandoned run exits blocked (2)");
    let document = Document::read(issue.join("run.md")).expect("run.md parses");
    assert_eq!(document.front.get("status"), Some("abandoned"));
    assert!(
        !issue.join("after").exists(),
        "the abandon stopped before the next step"
    );
    // The closed record refuses a second abandon and stays untouched.
    let before = fs::read(issue.join("run.md")).expect("run.md");
    let output = run_cli(&["abandon".to_owned(), path_str(&issue), "--json".to_owned()]);
    assert_exit(&output, 2);
    assert_eq!(json(&output)["outcome"], "refused");
    assert_eq!(fs::read(issue.join("run.md")).expect("run.md"), before);
}

#[test]
fn review_refuses_ineligible_actions_with_json_and_exit_2() {
    let (_scratch, _repo, issue, empty_config) = repo_with_issue("review-refuse", GATE_WORKFLOW);
    let repo = issue.parent().and_then(Path::parent).expect("repo root");
    fs::write(issue.join("issues/01-task.md"), TASK_TEXT).expect("task file");
    let run_text = "---\nissue: demo\nworkflow: probe\nrevision: 1\nstatus: blocked\n\
max_attempts: 3\nstarted: 2026-01-01T00:00:00Z\n---\n\n# Run: probe\n";
    fs::write(issue.join("run.md"), run_text).expect("run record");
    commit_all(repo, &empty_config, "blocked record");

    let output = run_cli(&[
        "review".to_owned(),
        path_str(&issue),
        "request-changes".to_owned(),
        "--task".to_owned(),
        "1".to_owned(),
        "--note".to_owned(),
        "Please adjust the flow.".to_owned(),
        "--json".to_owned(),
    ]);
    assert_exit(&output, 2);
    let value = json(&output);
    assert_eq!(value["verb"], "request-changes");
    assert_eq!(value["task"], 1);
    assert_eq!(value["applied"], false);
    assert_eq!(value["outcome"], "refused");
    assert!(
        value["reason"]
            .as_str()
            .expect("reason")
            .contains("review step"),
        "{value}"
    );
    assert_eq!(
        fs::read_to_string(issue.join("run.md")).expect("run.md"),
        run_text
    );

    let output = run_cli(&[
        "review".to_owned(),
        path_str(&issue),
        "approve-held".to_owned(),
        "--json".to_owned(),
    ]);
    assert_exit(&output, 2);
    let value = json(&output);
    assert_eq!(value["verb"], "approve-held");
    assert_eq!(value["applied"], false);
    assert_eq!(value["outcome"], "refused");
    assert!(value["task"].is_null());
    assert!(
        value["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );

    // Parsing errors are command errors (3), not refusals.
    for bad in [
        args(&["review", "issue", "bogus", "--json"]),
        args(&["review", "issue", "restart", "--json"]),
        args(&[
            "review",
            "issue",
            "request-changes",
            "--task",
            "1",
            "--json",
        ]),
        args(&[
            "review",
            "issue",
            "request-changes",
            "--task",
            "1",
            "--note",
            "  ",
            "--json",
        ]),
    ] {
        let output = run_cli(&bad);
        assert_exit(&output, 3);
    }
}

#[test]
fn review_applies_restore_with_json_and_leaves_the_run_paused() {
    let scratch = Scratch::new("review-restore");
    let empty_config = scratch.empty_git_config();
    let repo = scratch.path().join("repo");
    init_repo(&repo, &empty_config);
    fs::write(repo.join("readme.md"), "probe\n").expect("readme");
    commit_all(&repo, &empty_config, "initial");

    git(
        &repo,
        &empty_config,
        &["checkout", "--quiet", "-b", "agent/01-only-task"],
    );
    fs::write(repo.join("feature.txt"), "task work\n").expect("feature");
    commit_all(&repo, &empty_config, "task work");
    git(&repo, &empty_config, &["checkout", "--quiet", "main"]);
    let base = git(
        &repo,
        &empty_config,
        &["merge-base", "main", "agent/01-only-task"],
    )
    .trim()
    .to_owned();

    let flow_path = layout::workflow_file(&repo);
    fs::create_dir_all(flow_path.parent().expect("flow folder")).expect(".flow");
    fs::write(&flow_path, REVIEW_WORKFLOW).expect("flow file");
    let issue = repo.join(".scratch/demo");
    fs::create_dir_all(issue.join("issues")).expect("issue folder");
    fs::write(
        issue.join("spec.md"),
        "---\ntitle: Review\n---\n\n# Review\n",
    )
    .expect("spec");
    fs::write(issue.join("issues/01-task.md"), TASK_TEXT).expect("task file");
    fs::write(layout::pinned_workflow(&issue), REVIEW_WORKFLOW).expect("pin");
    fs::write(issue.join("run.md"), REVIEW_RUN).expect("run record");
    fs::write(
        issue.join("review-01.md"),
        "---\nverdict: ready\n---\n\n# Review\n",
    )
    .expect("review artifact");
    commit_all(&repo, &empty_config, "fixture");

    // An unknown task is refused without mutating the record.
    let before = fs::read(issue.join("run.md")).expect("run.md");
    let output = run_cli(&[
        "review".to_owned(),
        path_str(&issue),
        "restore".to_owned(),
        "--task".to_owned(),
        "2".to_owned(),
        "--json".to_owned(),
    ]);
    assert_exit(&output, 2);
    let value = json(&output);
    assert_eq!(value["verb"], "restore");
    assert_eq!(value["task"], 2);
    assert_eq!(value["applied"], false);
    assert_eq!(value["outcome"], "refused");
    assert_eq!(fs::read(issue.join("run.md")).expect("run.md"), before);

    // Restoring task 01 resets its branch to the fork point and records the
    // run paused at code; no host or driver is started.
    let output = run_cli(&[
        "review".to_owned(),
        path_str(&issue),
        "restore".to_owned(),
        "--task".to_owned(),
        "1".to_owned(),
        "--json".to_owned(),
    ]);
    assert_exit(&output, 0);
    let value = json(&output);
    assert_eq!(value["verb"], "restore");
    assert_eq!(value["task"], 1);
    assert_eq!(value["applied"], true);
    assert_eq!(value["outcome"], "paused");
    assert_eq!(value["status"], "paused");
    assert_eq!(value["result"]["task"], 1);
    assert_eq!(value["result"]["branch"], "agent/01-only-task");
    assert_eq!(value["result"]["base"], base);
    let reopened = value["result"]["reopened"]
        .as_array()
        .expect("reopened steps");
    assert_eq!(reopened.len(), 3, "{reopened:?}");
    assert_eq!(value["run"]["status"], "paused");
    let document = Document::read(issue.join("run.md")).expect("run.md parses");
    assert_eq!(document.front.get("status"), Some("paused"));
    assert_eq!(
        git(&repo, &empty_config, &["rev-parse", "agent/01-only-task"]).trim(),
        base,
        "the task branch was reset to its fork point"
    );
}

const PER_TASK_GATE_WORKFLOW: &str = r#"
schema = 3
name = "probe"
revision = 1

[[step]]
id = "check"
kind = "gate"
command = "touch .scratch/demo/checked"
cwd = "."
timeout_secs = 30
per_task = true
"#;

const RERUN_CLI_WORKFLOW: &str = r#"
schema = 3
name = "probe"
revision = 1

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
fn skip_records_the_disposition_with_json_and_refuses_with_exit_2() {
    let (_scratch, _repo, issue, empty_config) =
        repo_with_issue("skip-cli", PER_TASK_GATE_WORKFLOW);
    let repo = issue.parent().and_then(Path::parent).expect("repo root");
    fs::write(issue.join("issues/01-task.md"), TASK_TEXT).expect("task file");
    let run_text = "---\nissue: demo\nworkflow: probe\nrevision: 1\nstatus: blocked\n\
max_attempts: 3\nstarted: 2026-01-01T00:00:00Z\n---\n\n# Run: probe\n";
    fs::write(issue.join("run.md"), run_text).expect("run record");
    commit_all(repo, &empty_config, "blocked record");

    let output = run_cli(&[
        "skip".to_owned(),
        path_str(&issue),
        "1".to_owned(),
        "--reason".to_owned(),
        "  out of scope | later  ".to_owned(),
        "--json".to_owned(),
    ]);
    assert_exit(&output, 0);
    let value = json(&output);
    assert_eq!(value["verb"], "skip");
    assert_eq!(value["task"], 1);
    assert_eq!(value["applied"], true);
    assert_eq!(value["outcome"], "continue");
    assert_eq!(value["result"]["task"], 1);
    assert_eq!(value["result"]["reason"], "out of scope / later");
    assert!(
        value["result"]["skipped"]
            .as_str()
            .is_some_and(|skipped| skipped.starts_with("out of scope / later · ")),
        "{value}"
    );
    assert_eq!(
        value["result"]["record"],
        "task 01 skipped: out of scope / later"
    );
    assert_eq!(value["status"], "done");
    assert_eq!(value["exit_code"], 0);
    let task = fs::read_to_string(issue.join("issues/01-task.md")).expect("task");
    assert!(task.contains("**Status:** wontfix"), "{task}");
    assert!(
        task.contains("**Skipped:** out of scope / later · "),
        "{task}"
    );
    let run = Document::read(issue.join("run.md")).expect("run.md");
    assert_eq!(run.front.get("status"), Some("done"));
    assert!(
        run.body
            .contains("**Record:** task 01 skipped: out of scope / later"),
        "{}",
        run.body
    );
    assert!(!run.body.contains("| check | 01 |"), "{}", run.body);
    assert!(!issue.join("checked").exists());

    // Already skipped and an empty reason refuse with exit 2 and no mutation.
    let before = fs::read_to_string(issue.join("issues/01-task.md")).expect("task");
    for reason in ["again", "   "] {
        let output = run_cli(&[
            "skip".to_owned(),
            path_str(&issue),
            "1".to_owned(),
            "--reason".to_owned(),
            reason.to_owned(),
            "--json".to_owned(),
        ]);
        assert_exit(&output, 2);
        let value = json(&output);
        assert_eq!(value["verb"], "skip");
        assert_eq!(value["task"], 1);
        assert_eq!(value["applied"], false);
        assert_eq!(value["outcome"], "refused");
        assert_eq!(value["exit_code"], 2);
        assert!(
            value["reason"]
                .as_str()
                .is_some_and(|reason| !reason.is_empty()),
            "{value}"
        );
    }
    assert_eq!(
        fs::read_to_string(issue.join("issues/01-task.md")).expect("task"),
        before
    );

    // A missing --reason is a command error (3).
    let output = run_cli(&["skip".to_owned(), path_str(&issue), "1".to_owned()]);
    assert_exit(&output, 3);
}

#[test]
fn rerun_records_the_step_window_with_json_and_refuses_with_exit_2() {
    let (_scratch, _repo, issue, empty_config) = repo_with_issue("rerun-cli", RERUN_CLI_WORKFLOW);
    let repo = issue.parent().and_then(Path::parent).expect("repo root");
    let run_text = "---\nissue: demo\nworkflow: probe\nrevision: 1\nstatus: blocked\n\
max_attempts: 3\nstarted: 2026-01-01T00:00:00Z\n---\n\n# Run: probe\n\n## Log\n\n\
| Step | Task | Attempt | Outcome | At |\n| --- | --- | --- | --- | --- |\n\
| a | - | 1 | done | 2026-01-01T00:01:00Z |\n\
| b | - | 1 | failed | 2026-01-01T00:02:00Z |\n";
    fs::write(issue.join("run.md"), run_text).expect("run record");
    commit_all(repo, &empty_config, "blocked record");

    // An unknown step is a refusal (2) that writes nothing.
    let output = run_cli(&[
        "rerun".to_owned(),
        path_str(&issue),
        "nope".to_owned(),
        "--json".to_owned(),
    ]);
    assert_exit(&output, 2);
    let value = json(&output);
    assert_eq!(value["verb"], "rerun");
    assert_eq!(value["step"], "nope");
    assert_eq!(value["applied"], false);
    assert_eq!(value["outcome"], "refused");
    assert_eq!(value["exit_code"], 2);
    assert!(
        value["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("no step `nope`")),
        "{value}"
    );
    assert_eq!(
        fs::read_to_string(issue.join("run.md")).expect("run.md"),
        run_text
    );

    let output = run_cli(&[
        "rerun".to_owned(),
        path_str(&issue),
        "a".to_owned(),
        "--json".to_owned(),
    ]);
    assert_exit(&output, 0);
    let value = json(&output);
    assert_eq!(value["verb"], "rerun");
    assert_eq!(value["step"], "a");
    assert_eq!(value["applied"], true);
    assert_eq!(value["outcome"], "continue");
    assert_eq!(value["result"]["step"], "a");
    assert_eq!(value["result"]["reopened"], serde_json::json!(["a", "b"]));
    assert_eq!(value["result"]["attempt_window"], 2);
    assert_eq!(value["result"]["window"], "a@2");
    assert_eq!(value["status"], "done");
    assert_eq!(value["exit_code"], 0);
    let run = Document::read(issue.join("run.md")).expect("run.md");
    assert_eq!(run.front.get("step_windows"), Some("a@2"));
    assert_eq!(run.front.get("status"), Some("done"));
    assert_eq!(run.body.matches("| a | - |").count(), 2, "{}", run.body);
    assert_eq!(run.body.matches("| b | - |").count(), 2, "{}", run.body);
    assert!(issue.join("a-ran").exists());
    assert!(issue.join("b-ran").exists());

    // A closed record refuses a rerun with exit 2 and no mutation.
    let before = fs::read_to_string(issue.join("run.md")).expect("run.md");
    let output = run_cli(&[
        "rerun".to_owned(),
        path_str(&issue),
        "a".to_owned(),
        "--json".to_owned(),
    ]);
    assert_exit(&output, 2);
    let value = json(&output);
    assert_eq!(value["applied"], false);
    assert!(
        value["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("closed")),
        "{value}"
    );
    assert_eq!(
        fs::read_to_string(issue.join("run.md")).expect("run.md"),
        before
    );
}

#[test]
fn a_legacy_done_record_owing_its_closing_commit_is_retried_not_refused_as_closed() {
    let (_scratch, _repo, issue, empty_config) = repo_with_issue("pending-close", GATE_WORKFLOW);
    let repo = issue.parent().and_then(Path::parent).expect("repo root");
    let run_text = "---\nissue: demo\nworkflow: probe\nrevision: 1\nstatus: done\n\
pending_commit: done\nmax_attempts: 3\nstarted: 2026-01-01T00:00:00Z\n---\n\n# Run: probe\n\n\
## Log\n\n| Step | Task | Attempt | Outcome | At |\n| --- | --- | --- | --- | --- |\n\
| check | - | 1 | done | 2026-01-01T00:01:00Z |\n";
    fs::write(issue.join("run.md"), run_text).expect("run record");
    commit_all(repo, &empty_config, "closing record");

    let output = run_cli(&["resume".to_owned(), path_str(&issue), "--json".to_owned()]);
    assert_exit(&output, 0);
    let value = json(&output);
    assert_eq!(value["status"], "done");
    assert_ne!(value["closed"], true, "{value}");
    assert_eq!(value["exit_code"], 0);
    let run = Document::read(issue.join("run.md")).expect("run.md");
    assert_eq!(run.front.get("status"), Some("done"));
    assert_eq!(
        run.front.get("pending_commit"),
        None,
        "the closing commit was retried"
    );
}
