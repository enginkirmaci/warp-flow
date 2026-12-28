//! Probe: ADR-0035 opt-in PR merge mode.
//!
//! Runtime tests run in a child test process with a fake `gh` shim and a
//! logging `git` wrapper on `PATH`, because the engine spawns `gh`/`git` by
//! name. In-process tests cover schema validation and the trust hook.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use warp_flow_core::artifact::{Document, Issue, Status, TaskPr};
use warp_flow_core::graph::Workflow;
use warp_flow_core::harness::FakeHarness;
use warp_flow_core::merge::{MergeVerification, verify_task_merge};
use warp_flow_core::prepare::prepare;
use warp_flow_core::run::{MemoryLog, ResumeReason, RunStatus, Runner, RunnerConfig};
use warp_flow_core::worktree::{Repo, TaskWorktree};

const PR_WORKFLOW: &str = r#"
schema = 3
name = "pr"
revision = 1

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "pr"

[[step]]
id = "cleanup"
kind = "cleanup"
"#;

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
            "warp-flow-pr-probe-{}-{nanos}-{}",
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

fn real_git_path() -> String {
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

fn write_executable(path: &Path, text: &str) {
    fs::write(path, text).expect("write shim");
    let mut permissions = fs::metadata(path).expect("shim metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).expect("shim executable");
}

fn write_git_wrapper(bin: &Path) {
    fs::create_dir_all(bin).expect("bin folder");
    let script = r#"#!/bin/sh
log="${WARP_FLOW_GIT_LOG:-}"
if [ -n "$log" ]; then printf '%s\n' "$*" >> "$log"; fi
exec "$WARP_FLOW_PR_REAL_GIT" "$@"
"#;
    write_executable(&bin.join("git"), script);
}

fn write_gh_shim(bin: &Path) {
    fs::create_dir_all(bin).expect("bin folder");
    let script = r#"#!/bin/sh
log="${WARP_FLOW_PR_LOG:-}"
if [ -n "$log" ]; then printf '%s\n' "$*" >> "$log"; fi
state="${WARP_FLOW_PR_STATE:-}"
fail=""
if [ -n "$state" ] && [ -f "$state/fail" ]; then fail=$(cat "$state/fail"); fi
cmd="$1 $2"
case "$cmd" in
  "pr list")
    if [ "$fail" = "list" ]; then echo "HTTP 401: Bad credentials (https://api.github.com/graphql)" >&2; exit 1; fi
    if [ -n "$state" ] && [ -f "$state/list.json" ]; then cat "$state/list.json"; else echo "[]"; fi
    ;;
  "pr create")
    if [ "$fail" = "create" ]; then echo "HTTP 401: Bad credentials (https://api.github.com/graphql)" >&2; exit 1; fi
    echo "https://github.com/example/repo/pull/17"
    ;;
  "pr view")
    if [ "$fail" = "view" ]; then echo "HTTP 500: server error" >&2; exit 1; fi
    if [ -n "$state" ] && [ -f "$state/view.json" ]; then cat "$state/view.json"; else echo '{"state":"OPEN","mergeCommit":null,"headRefOid":""}'; fi
    ;;
  *)
    echo "unexpected gh invocation: $*" >&2
    exit 99
    ;;
esac
"#;
    write_executable(&bin.join("gh"), script);
}

fn is_child(test_name: &str) -> bool {
    std::env::var("WARP_FLOW_PR_CHILD").ok().as_deref() == Some(test_name)
}

/// Run `test_name` in a child test process with the fake `gh` shim (unless
/// `with_gh` is false) and a logging `git` wrapper first on `PATH`.
fn spawn_child(test_name: &str, with_gh: bool) {
    let scratch = ScratchDir::new();
    let bin = scratch.path().join("bin");
    let state = scratch.path().join("state");
    fs::create_dir_all(&state).expect("state folder");
    write_git_wrapper(&bin);
    if with_gh {
        write_gh_shim(&bin);
    }
    let path = if with_gh {
        format!(
            "{}:{}",
            bin.display(),
            std::env::var("PATH").unwrap_or_default()
        )
    } else {
        bin.display().to_string()
    };
    let status = Command::new(std::env::current_exe().expect("the test binary"))
        .args(["--exact", test_name, "--nocapture"])
        .env("PATH", path)
        .env("WARP_FLOW_PR_CHILD", test_name)
        .env("WARP_FLOW_PR_BIN", &bin)
        .env("WARP_FLOW_PR_STATE", &state)
        .env("WARP_FLOW_PR_LOG", scratch.path().join("gh.log"))
        .env("WARP_FLOW_GIT_LOG", scratch.path().join("git.log"))
        .env("WARP_FLOW_PR_REAL_GIT", real_git_path())
        .status()
        .expect("the child probe runs");
    assert!(status.success(), "the child probe failed: {status}");
}

fn state_dir() -> PathBuf {
    PathBuf::from(std::env::var("WARP_FLOW_PR_STATE").expect("state dir"))
}

fn gh_log_path() -> PathBuf {
    PathBuf::from(std::env::var("WARP_FLOW_PR_LOG").expect("gh log"))
}

fn git_log_path() -> PathBuf {
    PathBuf::from(std::env::var("WARP_FLOW_GIT_LOG").expect("git log"))
}

fn gh_log() -> String {
    fs::read_to_string(gh_log_path()).unwrap_or_default()
}

fn git_log() -> String {
    fs::read_to_string(git_log_path()).unwrap_or_default()
}

fn clear_git_log() {
    let _ = fs::write(git_log_path(), "");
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

fn git_succeeds(dir: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .is_ok_and(|output| output.status.success())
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

fn issue_in(root: &Path, workflow: &str) -> PathBuf {
    let issue = root.join(".scratch/demo");
    fs::create_dir_all(issue.join("issues")).expect("issue folder");
    fs::write(issue.join("spec.md"), "# Spec\n").expect("spec");
    fs::write(
        issue.join("issues/01-first.md"),
        task_text(1, "First task", "ready-for-agent"),
    )
    .expect("task file");
    fs::write(warp_flow_core::layout::pinned_workflow(&issue), workflow).expect("workflow");
    issue
}

struct World {
    root: PathBuf,
    issue: PathBuf,
    remote: PathBuf,
    repo: Repo,
    worktree_path: PathBuf,
    branch: String,
    head: String,
}

fn setup_world(base: &Path, workflow: &str) -> World {
    let root = base.join("repo");
    fs::create_dir_all(&root).expect("repo dir");
    run_git(&root, &["init", "--initial-branch=main", "--quiet"]);
    run_git(&root, &["config", "user.email", "engine@example.com"]);
    run_git(&root, &["config", "user.name", "Engine Probe"]);
    run_git(&root, &["config", "commit.gpgsign", "false"]);
    fs::write(root.join("readme.md"), "probe\n").expect("readme");
    run_git(&root, &["add", "readme.md"]);
    run_git(&root, &["commit", "--quiet", "-m", "first"]);

    let remote = base.join("remote.git");
    fs::create_dir_all(&remote).expect("remote dir");
    run_git(
        &remote,
        &["init", "--bare", "--initial-branch=main", "--quiet"],
    );
    let remote_text = remote.to_str().expect("utf8 remote");
    run_git(&root, &["remote", "add", "origin", remote_text]);
    run_git(&root, &["push", "--quiet", "-u", "origin", "main"]);

    let issue = issue_in(&root, workflow);
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "--quiet", "-m", "issue"]);

    let repo = Repo::open(&root).expect("repo opens");
    let opened = Issue::open(&issue).expect("issue opens");
    let worktree =
        TaskWorktree::create(&repo, opened.task(1).expect("task 1")).expect("worktree created");
    let mut recorded = Issue::open(&issue).expect("issue reopens");
    recorded
        .set_branch(1, &worktree.branch)
        .expect("branch recorded");
    fs::write(worktree.path.join("feature.txt"), "done\n").expect("feature file");
    run_git(&worktree.path, &["add", "feature.txt"]);
    run_git(&worktree.path, &["commit", "--quiet", "-m", "task work"]);
    let head = run_git(&worktree.path, &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    let branch = worktree.branch.clone();
    let worktree_path = worktree.path.clone();
    World {
        root,
        issue,
        remote,
        repo,
        worktree_path,
        branch,
        head,
    }
}

fn runner_config(
    world: &World,
    workflow: &str,
    max_attempts: u32,
    retry: bool,
) -> RunnerConfig<FakeHarness> {
    let graph = Workflow::parse(workflow).expect("workflow parses");
    graph.validate().expect("workflow validates");
    let mut config = RunnerConfig::new(&world.issue, graph, FakeHarness::new());
    config.workdir = world.root.clone();
    config.repo = Some(world.repo.clone());
    config.max_attempts = max_attempts;
    config.log = Box::new(MemoryLog::new());
    if retry {
        config.resume = ResumeReason::Retry;
    }
    config
}

fn fresh_runner(world: &World, workflow: &str, max_attempts: u32) -> Runner<FakeHarness> {
    Runner::new(runner_config(world, workflow, max_attempts, false)).expect("runner")
}

fn resumed_runner(
    world: &World,
    workflow: &str,
    max_attempts: u32,
    retry: bool,
) -> Runner<FakeHarness> {
    Runner::resume(runner_config(world, workflow, max_attempts, retry)).expect("resume")
}

fn run_md(issue: &Path) -> Document {
    Document::read(issue.join("run.md")).expect("run.md parses")
}

fn repair_containing(issue: &Path, needles: &[&str]) -> Option<String> {
    let repairs = fs::read_dir(issue.join("repairs")).ok()?;
    for entry in repairs.flatten() {
        let Ok(text) = fs::read_to_string(entry.path()) else {
            continue;
        };
        if needles.iter().all(|needle| text.contains(needle)) {
            return Some(text);
        }
    }
    None
}

fn repairs_empty(issue: &Path) -> bool {
    fs::read_dir(issue.join("repairs"))
        .map(|entries| entries.flatten().next().is_none())
        .unwrap_or(true)
}

fn write_view(base: &Path, state: &str, merge_commit: Option<&str>, head: Option<&str>) {
    let merge = merge_commit
        .map(|commit| format!("\"{commit}\""))
        .unwrap_or_else(|| "null".to_owned());
    let head = head
        .map(|head| format!("\"{head}\""))
        .unwrap_or_else(|| "\"\"".to_owned());
    let text = format!("{{\"state\":\"{state}\",\"mergeCommit\":{merge},\"headRefOid\":{head}}}\n");
    fs::write(base.join("view.json"), text).expect("view.json");
}

fn set_fail(base: &Path, command: &str) {
    fs::write(base.join("fail"), command).expect("fail marker");
}

fn clear_fail(base: &Path) {
    let _ = fs::remove_file(base.join("fail"));
}

/// Simulate a person merging PR `pr` on the remote: a separate clone merges the
/// pushed branch into `main` with a GitHub-style merge commit and pushes it.
fn person_merge_on_remote(world: &World, base: &Path, pr: u32) -> String {
    let person = base.join("person");
    if person.exists() {
        fs::remove_dir_all(&person).expect("clear person clone");
    }
    run_git(
        base,
        &[
            "clone",
            "--quiet",
            world.remote.to_str().expect("utf8 remote"),
            person.to_str().expect("utf8 person"),
        ],
    );
    run_git(&person, &["config", "user.email", "person@example.com"]);
    run_git(&person, &["config", "user.name", "Person"]);
    run_git(&person, &["config", "commit.gpgsign", "false"]);
    run_git(&person, &["fetch", "--quiet", "origin", &world.branch]);
    let merged_ref = format!("origin/{}", world.branch);
    let message = format!("Merge pull request #{pr} from example/{}", world.branch);
    run_git(
        &person,
        &["merge", "--no-ff", "--no-edit", &merged_ref, "-m", &message],
    );
    let merge_commit = run_git(&person, &["rev-parse", "HEAD"]).trim().to_owned();
    run_git(&person, &["push", "--quiet", "origin", "main"]);
    merge_commit
}

fn assert_no_auto_merge(lines: &[&str]) {
    for line in lines {
        assert!(
            !line.starts_with("pr merge")
                && !line.contains("--auto")
                && !line.contains("enable-auto-merge")
                && !line.starts_with("pr review")
                && !line.starts_with("pr edit")
                && !line.starts_with("pr close"),
            "PR mode must never merge, approve or auto-merge: `{line}`"
        );
    }
}

fn assert_no_force_push(log: &str) {
    for line in log.lines().filter(|line| line.contains(" push ")) {
        assert!(
            !line.contains("--force") && !line.contains(" -f ") && !line.contains('+'),
            "PR mode never force-pushes: `{line}`"
        );
    }
}

/// The engine's own pushes of `branch` (the logging `git` wrapper records `-C
/// <dir> push ...`; test commands run with a working directory and no `-C`).
fn engine_pushes(branch: &str) -> Vec<String> {
    let needle = format!(" push origin {branch}");
    git_log()
        .lines()
        .filter(|line| line.contains(&needle))
        .map(str::to_owned)
        .collect()
}

#[test]
fn pr_schema_accepts_pr_and_refuses_pr_with_push() {
    let workflow = |mode: &str, push: bool| {
        format!(
            "schema = 3\nname = \"pr\"\nrevision = 1\n\n[[step]]\nid = \"merge\"\n\
             kind = \"merge\"\nper_task = true\nmode = \"{mode}\"\npush = {push}\n"
        )
    };
    // PR mode and local mode (with or without push) validate.
    let pr = Workflow::parse(&workflow("pr", false)).expect("parses");
    pr.validate().expect("mode = pr validates");
    assert!(
        pr.diagnostics()
            .iter()
            .all(|finding| !finding.severity.is_blocking()),
        "mode = pr has no blocking diagnostics: {:?}",
        pr.diagnostics()
    );
    Workflow::parse(&workflow("local", true))
        .expect("parses")
        .validate()
        .expect("local + push still validates");

    // PR mode with push names both fields in validate and diagnostics.
    let conflict = Workflow::parse(&workflow("pr", true)).expect("parses");
    let error = conflict.validate().expect_err("pr + push is refused");
    let message = error.to_string();
    assert!(
        message.contains("mode") && message.contains("push"),
        "the error names both fields: {message}"
    );
    let diagnostics = conflict.diagnostics();
    let finding = diagnostics
        .iter()
        .find(|finding| finding.code == "merge-mode-push-conflict")
        .expect("the push conflict is a diagnostic");
    assert!(finding.severity.is_blocking());
    assert!(
        finding.message.contains("mode") && finding.message.contains("push"),
        "the diagnostic names both fields: {}",
        finding.message
    );

    // An unknown mode is still refused.
    let unknown = Workflow::parse(&workflow("bogus", false)).expect("parses");
    let error = unknown.validate().expect_err("bogus mode is refused");
    assert!(
        error.to_string().contains("unknown mode") && error.to_string().contains("bogus"),
        "{error}"
    );
    assert!(
        unknown.diagnostics().iter().any(
            |finding| finding.code == "merge-mode-unknown" && finding.message.contains("bogus")
        ),
        "{:?}",
        unknown.diagnostics()
    );
}

#[test]
fn verify_task_merge_accepts_pr_facts_and_rejects_missing_or_mismatched_ones() {
    let dir = ScratchDir::new();
    let root = dir.path().join("repo");
    fs::create_dir(&root).expect("repo");
    run_git(&root, &["init", "--initial-branch=main", "--quiet"]);
    run_git(&root, &["config", "user.email", "engine@example.com"]);
    run_git(&root, &["config", "user.name", "Engine Probe"]);
    run_git(&root, &["config", "commit.gpgsign", "false"]);
    fs::write(root.join("readme.md"), "probe\n").expect("readme");
    run_git(&root, &["add", "readme.md"]);
    run_git(&root, &["commit", "--quiet", "-m", "first"]);

    run_git(&root, &["checkout", "--quiet", "-b", "agent/01-first-task"]);
    fs::write(root.join("feature.txt"), "done\n").expect("feature");
    run_git(&root, &["add", "feature.txt"]);
    run_git(&root, &["commit", "--quiet", "-m", "task work"]);
    let head = run_git(&root, &["rev-parse", "HEAD"]).trim().to_owned();
    run_git(&root, &["checkout", "--quiet", "main"]);
    run_git(
        &root,
        &[
            "merge",
            "--no-ff",
            "--no-edit",
            "agent/01-first-task",
            "-m",
            "Merge branch 'agent/01-first-task'",
        ],
    );
    let merge_commit = run_git(&root, &["rev-parse", "HEAD"]).trim().to_owned();

    let issue = root.join(".scratch/demo");
    fs::create_dir_all(issue.join("issues")).expect("issue");
    fs::write(
        issue.join("issues/01-first.md"),
        task_text(1, "First task", "ready-for-agent"),
    )
    .expect("task");
    let url = "https://github.com/example/repo/pull/17";
    let mut opened = Issue::open(&issue).expect("issue opens");
    opened.set_branch(1, "agent/01-first-task").expect("branch");
    opened
        .set_pr(
            1,
            &TaskPr {
                number: 17,
                url: url.to_owned(),
                head: Some(head.clone()),
            },
        )
        .expect("pr recorded");
    opened.set_merged(1, &merge_commit).expect("merged");
    opened.set_status(1, Status::Resolved).expect("resolved");
    let repo = Repo::open(&root).expect("repo opens");
    let task = Issue::open(&issue)
        .expect("issue reopens")
        .task(1)
        .expect("task 1")
        .clone();
    match verify_task_merge(Some(&repo), "main", &task, true) {
        MergeVerification::Verified { commit } => assert_eq!(commit, merge_commit),
        other => panic!("the PR merge verifies: {other:?}"),
    }

    // Missing PR facts: the merge commit has no Flow-Branch trailer, so the
    // local path refuses it too.
    let task_path = issue.join("issues/01-first.md");
    let without_pr = fs::read_to_string(&task_path)
        .expect("task text")
        .lines()
        .filter(|line| !line.starts_with("**PR:**"))
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&task_path, format!("{without_pr}\n")).expect("rewrite task");
    let task = Issue::open(&issue)
        .expect("issue reopens")
        .task(1)
        .expect("task 1")
        .clone();
    assert!(task.pr.is_none());
    assert!(
        !verify_task_merge(Some(&repo), "main", &task, true).is_verified(),
        "a PR merge without recorded PR facts is not verified"
    );

    // Mismatched URL number.
    let mut edited = Issue::open(&issue).expect("issue opens");
    edited
        .set_pr(
            1,
            &TaskPr {
                number: 17,
                url: "https://github.com/example/repo/pull/99".to_owned(),
                head: Some(head.clone()),
            },
        )
        .expect("pr recorded");
    let task = Issue::open(&issue)
        .expect("issue reopens")
        .task(1)
        .unwrap()
        .clone();
    let verification = verify_task_merge(Some(&repo), "main", &task, true);
    assert!(!verification.is_verified(), "{verification:?}");
    assert!(
        verification.reason().unwrap_or("").contains("pull/99"),
        "{verification:?}"
    );

    // Missing head.
    let mut edited = Issue::open(&issue).expect("issue opens");
    edited
        .set_pr(
            1,
            &TaskPr {
                number: 17,
                url: url.to_owned(),
                head: None,
            },
        )
        .expect("pr recorded");
    let task = Issue::open(&issue)
        .expect("issue reopens")
        .task(1)
        .unwrap()
        .clone();
    let verification = verify_task_merge(Some(&repo), "main", &task, true);
    assert!(!verification.is_verified(), "{verification:?}");
    assert!(
        verification
            .reason()
            .unwrap_or("")
            .contains("no head commit"),
        "{verification:?}"
    );

    // A recorded head that does not exist in the repository is a mismatched
    // PR fact and is refused; a squash commit that is not descended from the
    // head still verifies through the recorded PR number and head.
    let mut edited = Issue::open(&issue).expect("issue opens");
    edited
        .set_pr(
            1,
            &TaskPr {
                number: 17,
                url: url.to_owned(),
                head: Some("0000000".to_owned()),
            },
        )
        .expect("pr recorded");
    let task = Issue::open(&issue)
        .expect("issue reopens")
        .task(1)
        .unwrap()
        .clone();
    let verification = verify_task_merge(Some(&repo), "main", &task, true);
    assert!(!verification.is_verified(), "{verification:?}");
    assert!(
        verification
            .reason()
            .unwrap_or("")
            .contains("recorded head"),
        "{verification:?}"
    );

    run_git(&root, &["checkout", "--quiet", "-b", "other-work"]);
    fs::write(root.join("other.txt"), "other\n").expect("other");
    run_git(&root, &["add", "other.txt"]);
    run_git(&root, &["commit", "--quiet", "-m", "unrelated work"]);
    let other_head = run_git(&root, &["rev-parse", "HEAD"]).trim().to_owned();
    run_git(&root, &["checkout", "--quiet", "main"]);
    let mut edited = Issue::open(&issue).expect("issue opens");
    edited
        .set_pr(
            1,
            &TaskPr {
                number: 17,
                url: url.to_owned(),
                head: Some(other_head),
            },
        )
        .expect("pr recorded");

    // A slash or squash merge commit is not descended from the head: the
    // recorded PR number and head are the facts ADR-0031 accepts with it.
    fs::write(root.join("squashed.txt"), "squashed\n").expect("squashed");
    run_git(&root, &["add", "squashed.txt"]);
    run_git(
        &root,
        &["commit", "--quiet", "-m", "Squashed feature (#17)"],
    );
    let squash_commit = run_git(&root, &["rev-parse", "HEAD"]).trim().to_owned();
    let mut edited = Issue::open(&issue).expect("issue opens");
    edited
        .set_merged(1, &squash_commit)
        .expect("merged replaced");
    let task = Issue::open(&issue)
        .expect("issue reopens")
        .task(1)
        .unwrap()
        .clone();
    match verify_task_merge(Some(&repo), "main", &task, true) {
        MergeVerification::Verified { commit } => assert_eq!(commit, squash_commit),
        other => panic!("a squash merge naming #17 verifies: {other:?}"),
    }
}

#[test]
fn pr_mode_waits_for_a_person_then_merges_on_resume() {
    const NAME: &str = "pr_mode_waits_for_a_person_then_merges_on_resume";
    if !is_child(NAME) {
        spawn_child(NAME, true);
        return;
    }
    let base = state_dir();
    let world = setup_world(&base, PR_WORKFLOW);
    clear_git_log();

    let mut runner = fresh_runner(&world, PR_WORKFLOW, 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    drop(runner);

    let task = Issue::open(&world.issue)
        .expect("issue opens")
        .task(1)
        .expect("task 1")
        .clone();
    assert_eq!(
        task.status,
        Status::ReadyForAgent,
        "PR wait is not resolved"
    );
    let pr = task.pr.clone().expect("the PR is recorded on the task");
    assert_eq!(pr.number, 17);
    assert_eq!(pr.url, "https://github.com/example/repo/pull/17");
    assert_eq!(pr.head.as_deref(), Some(world.head.as_str()));
    assert_eq!(task.merged, None);

    let document = run_md(&world.issue);
    assert_eq!(document.front.get("status"), Some("blocked"));
    assert!(
        document.body.contains(
            "**Record:** PR #17 opened for task 01: https://github.com/example/repo/pull/17"
        ),
        "{}",
        document.body
    );
    assert!(
        document
            .body
            .contains("**Run stopped:** waiting for PR #17 to be merged"),
        "{}",
        document.body
    );
    assert!(
        !document.body.contains("| merge |"),
        "a PR wait writes no merge row:\n{}",
        document.body
    );
    assert!(
        !document.body.contains("| blocked |"),
        "a PR wait is not a failed attempt:\n{}",
        document.body
    );
    assert!(repairs_empty(&world.issue), "a PR wait writes no repair");
    assert!(
        !world.issue.join("attempts").exists()
            || fs::read_dir(world.issue.join("attempts"))
                .map(|entries| entries.flatten().next().is_none())
                .unwrap_or(true),
        "a PR wait keeps no attempt evidence"
    );
    let remote_branch = run_git(
        &world.remote,
        &["rev-parse", &format!("refs/heads/{}", world.branch)],
    );
    assert_eq!(remote_branch.trim(), world.head, "the branch was pushed");

    let log = gh_log();
    let lines: Vec<&str> = log.lines().collect();
    assert!(
        lines.iter().any(|line| line.starts_with("pr list --head ")),
        "{log}"
    );
    assert!(
        lines.iter().any(|line| {
            line.starts_with(&format!("pr create --head {} --base main", world.branch))
        }),
        "{log}"
    );
    assert!(!lines.iter().any(|line| line.starts_with("pr view")));
    assert_no_auto_merge(&lines);

    // An OPEN resume stays waiting, records no failure and burns no attempt.
    write_view(&base, "OPEN", None, Some(&world.head));
    let mut resumed = resumed_runner(&world, PR_WORKFLOW, 1, false);
    assert_eq!(resumed.run().expect("OPEN resume"), RunStatus::Blocked);
    drop(resumed);
    let task = Issue::open(&world.issue)
        .expect("issue opens")
        .task(1)
        .expect("task 1")
        .clone();
    assert_eq!(task.status, Status::ReadyForAgent);
    assert_eq!(task.merged, None);
    let document = run_md(&world.issue);
    assert_eq!(document.front.get("status"), Some("blocked"));
    assert!(
        document
            .body
            .contains("**Run stopped:** waiting for PR #17 to be merged"),
        "{}",
        document.body
    );
    assert!(
        !document.body.contains("| merge |") && !document.body.contains("| blocked |"),
        "OPEN writes no row:\n{}",
        document.body
    );
    assert!(repairs_empty(&world.issue), "OPEN writes no repair");
    let log = gh_log();
    let lines: Vec<&str> = log.lines().collect();
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("pr view 17 --json state,mergeCommit,headRefOid")),
        "{log}"
    );
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.starts_with("pr create"))
            .count(),
        1,
        "OPEN never creates another PR: {log}"
    );
    assert_no_auto_merge(&lines);

    // The person merges the PR on the remote; an explicit resume records it
    // and the run continues to cleanup with its attempt budget intact.
    let merge_commit = person_merge_on_remote(&world, &base, 17);
    write_view(&base, "MERGED", Some(&merge_commit), Some(&world.head));
    let mut resumed = resumed_runner(&world, PR_WORKFLOW, 1, false);
    assert_eq!(resumed.run().expect("MERGED resume"), RunStatus::Done);
    drop(resumed);

    let task = Issue::open(&world.issue)
        .expect("issue opens")
        .task(1)
        .expect("task 1")
        .clone();
    assert_eq!(task.status, Status::Resolved);
    assert_eq!(task.merged.as_deref(), Some(merge_commit.as_str()));
    assert_eq!(task.pr.as_ref().map(|pr| pr.number), Some(17));
    let document = run_md(&world.issue);
    assert_eq!(document.front.get("status"), Some("done"));
    assert!(
        document.body.contains("| merge | 01 | 1 | merged |"),
        "{}",
        document.body
    );
    assert!(
        document
            .body
            .contains("**Record:** PR #17 merged for task 01"),
        "{}",
        document.body
    );
    assert!(
        !document.body.contains("waiting for PR #17"),
        "the wait is cleared:\n{}",
        document.body
    );
    let verification = verify_task_merge(Some(&world.repo), "main", &task, true);
    match verification {
        MergeVerification::Verified { commit } => {
            assert_eq!(
                commit, merge_commit,
                "the verified commit is the PR merge commit"
            )
        }
        other => panic!("the PR merge verifies: {other:?}"),
    }
    assert!(
        !world.worktree_path.exists(),
        "cleanup removed the task worktree"
    );
    assert!(
        !git_succeeds(
            &world.root,
            &[
                "rev-parse",
                "--verify",
                &format!("refs/heads/{}", world.branch)
            ]
        ),
        "cleanup removed the local branch"
    );
    assert!(
        git_succeeds(
            &world.remote,
            &[
                "rev-parse",
                "--verify",
                &format!("refs/heads/{}", world.branch)
            ]
        ),
        "cleanup leaves the remote branch alone"
    );
    let log = gh_log();
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.starts_with("pr create"))
            .count(),
        1,
        "only one PR was ever created: {log}"
    );
    assert!(
        lines
            .iter()
            .filter(|line| line.starts_with("pr view 17"))
            .count()
            >= 2,
        "{log}"
    );
    assert_no_auto_merge(&lines);
    assert_eq!(
        engine_pushes(&world.branch).len(),
        1,
        "the branch is pushed once of its own accord: {}",
        git_log()
    );
    assert_no_force_push(&git_log());
}

#[test]
fn pr_mode_reuses_an_existing_pr_without_creating_another() {
    const NAME: &str = "pr_mode_reuses_an_existing_pr_without_creating_another";
    if !is_child(NAME) {
        spawn_child(NAME, true);
        return;
    }
    let base = state_dir();
    let world = setup_world(&base, PR_WORKFLOW);
    fs::write(
        base.join("list.json"),
        format!(
            "[{{\"number\":21,\"url\":\"https://github.com/example/repo/pull/21\",\"headRefOid\":\"{}\"}}]\n",
            world.head
        ),
    )
    .expect("list.json");
    clear_git_log();

    let mut runner = fresh_runner(&world, PR_WORKFLOW, 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    drop(runner);

    let task = Issue::open(&world.issue)
        .expect("issue opens")
        .task(1)
        .expect("task 1")
        .clone();
    let pr = task.pr.clone().expect("the existing PR is recorded");
    assert_eq!(pr.number, 21);
    assert_eq!(pr.url, "https://github.com/example/repo/pull/21");
    assert_eq!(pr.head.as_deref(), Some(world.head.as_str()));
    let document = run_md(&world.issue);
    assert!(
        document.body.contains(
            "**Record:** PR #21 reused for task 01: https://github.com/example/repo/pull/21"
        ),
        "{}",
        document.body
    );
    let log = gh_log();
    let lines: Vec<&str> = log.lines().collect();
    assert!(
        lines.iter().any(|line| line.starts_with("pr list --head ")),
        "{log}"
    );
    assert!(
        !lines.iter().any(|line| line.starts_with("pr create")),
        "an existing PR is reused, never duplicated: {log}"
    );
    assert_no_auto_merge(&lines);
}

#[test]
fn pr_mode_push_failure_blocks_and_retry_pushes() {
    const NAME: &str = "pr_mode_push_failure_blocks_and_retry_pushes";
    if !is_child(NAME) {
        spawn_child(NAME, true);
        return;
    }
    let base = state_dir();
    let world = setup_world(&base, PR_WORKFLOW);
    let hook = world.remote.join("hooks/pre-receive");
    fs::create_dir_all(hook.parent().expect("hooks")).expect("hooks dir");
    write_executable(
        &hook,
        "#!/bin/sh\necho 'remote rejected branch by policy' >&2\nexit 1\n",
    );
    clear_git_log();

    let mut runner = fresh_runner(&world, PR_WORKFLOW, 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    drop(runner);

    let task = Issue::open(&world.issue)
        .expect("issue opens")
        .task(1)
        .expect("task 1")
        .clone();
    assert_eq!(task.status, Status::ReadyForAgent);
    assert!(task.pr.is_none(), "no PR is recorded when the push failed");
    assert_eq!(task.merged, None);
    let repair = repair_containing(
        &world.issue,
        &["git push origin", "remote rejected branch by policy"],
    )
    .expect("the repair names the push command and its stderr");
    assert!(repair.contains("failed"), "{repair}");
    let document = run_md(&world.issue);
    assert_eq!(document.front.get("status"), Some("blocked"));
    assert!(
        document.body.contains("**Run stopped:**") && document.body.contains("git push origin"),
        "{}",
        document.body
    );
    assert_eq!(gh_log().trim(), "", "gh is not called when the push fails");
    assert!(
        !git_succeeds(
            &world.remote,
            &[
                "rev-parse",
                "--verify",
                &format!("refs/heads/{}", world.branch)
            ]
        ),
        "the rejected push left no remote branch"
    );

    // Fix the remote and retry: the push retries and the PR opens.
    fs::remove_file(&hook).expect("remove hook");
    let mut retried = resumed_runner(&world, PR_WORKFLOW, 1, true);
    assert_eq!(
        retried.run().expect("retry"),
        RunStatus::Blocked,
        "the run stops waiting for the PR"
    );
    drop(retried);
    let task = Issue::open(&world.issue)
        .expect("issue opens")
        .task(1)
        .expect("task 1")
        .clone();
    assert_eq!(task.pr.as_ref().map(|pr| pr.number), Some(17));
    let document = run_md(&world.issue);
    assert!(
        document
            .body
            .contains("**Run stopped:** waiting for PR #17 to be merged"),
        "{}",
        document.body
    );
    let remote_branch = run_git(
        &world.remote,
        &["rev-parse", &format!("refs/heads/{}", world.branch)],
    );
    assert_eq!(remote_branch.trim(), world.head);
    let log = gh_log();
    let lines: Vec<&str> = log.lines().collect();
    assert!(lines.iter().any(|line| line.starts_with("pr list")));
    assert!(lines.iter().any(|line| line.starts_with("pr create")));
    assert_no_auto_merge(&lines);
    assert_no_force_push(&git_log());
}

#[test]
fn pr_mode_missing_gh_blocks_and_retry_works() {
    const NAME: &str = "pr_mode_missing_gh_blocks_and_retry_works";
    if !is_child(NAME) {
        // PATH without any gh: only the git wrapper folder.
        spawn_child(NAME, false);
        return;
    }
    let base = state_dir();
    let bin = PathBuf::from(std::env::var("WARP_FLOW_PR_BIN").expect("bin dir"));
    let world = setup_world(&base, PR_WORKFLOW);
    clear_git_log();

    let mut runner = fresh_runner(&world, PR_WORKFLOW, 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    drop(runner);

    let task = Issue::open(&world.issue)
        .expect("issue opens")
        .task(1)
        .expect("task 1")
        .clone();
    assert_eq!(task.status, Status::ReadyForAgent);
    assert!(task.pr.is_none());
    let repair = repair_containing(&world.issue, &["gh pr list", "could not run"])
        .expect("the repair names the gh command that could not run");
    assert!(
        repair.contains("No such file") || repair.contains("os error 2"),
        "{repair}"
    );
    let document = run_md(&world.issue);
    assert_eq!(document.front.get("status"), Some("blocked"));
    assert!(
        document.body.contains("could not run `gh pr list"),
        "{}",
        document.body
    );
    let remote_branch = run_git(
        &world.remote,
        &["rev-parse", &format!("refs/heads/{}", world.branch)],
    );
    assert_eq!(remote_branch.trim(), world.head, "the push happened first");

    // Install `gh` and retry: the push is not repeated, the PR opens.
    write_gh_shim(&bin);
    let mut retried = resumed_runner(&world, PR_WORKFLOW, 1, true);
    assert_eq!(retried.run().expect("retry"), RunStatus::Blocked);
    drop(retried);
    let task = Issue::open(&world.issue)
        .expect("issue opens")
        .task(1)
        .expect("task 1")
        .clone();
    assert_eq!(task.pr.as_ref().map(|pr| pr.number), Some(17));
    let document = run_md(&world.issue);
    assert!(
        document
            .body
            .contains("**Run stopped:** waiting for PR #17 to be merged"),
        "{}",
        document.body
    );
    let log = gh_log();
    let lines: Vec<&str> = log.lines().collect();
    assert!(lines.iter().any(|line| line.starts_with("pr list")));
    assert!(lines.iter().any(|line| line.starts_with("pr create")));
    assert_no_auto_merge(&lines);
    assert_eq!(
        engine_pushes(&world.branch).len(),
        1,
        "retry after a gh failure does not push again: {}",
        git_log()
    );
}

#[test]
fn pr_mode_gh_auth_failure_blocks_and_retry_reuses_push() {
    const NAME: &str = "pr_mode_gh_auth_failure_blocks_and_retry_reuses_push";
    if !is_child(NAME) {
        spawn_child(NAME, true);
        return;
    }
    let base = state_dir();
    let world = setup_world(&base, PR_WORKFLOW);
    set_fail(&base, "create");
    clear_git_log();

    let mut runner = fresh_runner(&world, PR_WORKFLOW, 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    drop(runner);

    let task = Issue::open(&world.issue)
        .expect("issue opens")
        .task(1)
        .expect("task 1")
        .clone();
    assert_eq!(task.status, Status::ReadyForAgent);
    assert!(task.pr.is_none());
    let repair = repair_containing(&world.issue, &["gh pr create", "HTTP 401: Bad credentials"])
        .expect("the repair names the gh create command and its stderr");
    assert!(
        repair.contains(&format!("--head {}", world.branch)),
        "{repair}"
    );
    let document = run_md(&world.issue);
    assert_eq!(document.front.get("status"), Some("blocked"));
    assert!(
        document.body.contains("HTTP 401: Bad credentials"),
        "{}",
        document.body
    );
    let log = gh_log();
    let lines: Vec<&str> = log.lines().collect();
    assert!(lines.iter().any(|line| line.starts_with("pr list")));
    assert!(
        lines.iter().any(|line| line.starts_with("pr create")),
        "{log}"
    );
    assert_no_auto_merge(&lines);

    // Fix auth (remove the failure) and retry: no second push, one PR.
    clear_fail(&base);
    let mut retried = resumed_runner(&world, PR_WORKFLOW, 1, true);
    assert_eq!(retried.run().expect("retry"), RunStatus::Blocked);
    drop(retried);
    let task = Issue::open(&world.issue)
        .expect("issue opens")
        .task(1)
        .expect("task 1")
        .clone();
    assert_eq!(task.pr.as_ref().map(|pr| pr.number), Some(17));
    let document = run_md(&world.issue);
    assert!(
        document
            .body
            .contains("**Run stopped:** waiting for PR #17 to be merged"),
        "{}",
        document.body
    );
    let log = gh_log();
    let lines: Vec<&str> = log.lines().collect();
    assert_no_auto_merge(&lines);
    assert_eq!(
        engine_pushes(&world.branch).len(),
        1,
        "a retry after a gh failure reuses the push: {}",
        git_log()
    );
}

#[test]
fn pr_mode_merged_with_a_mismatched_head_blocks() {
    const NAME: &str = "pr_mode_merged_with_a_mismatched_head_blocks";
    if !is_child(NAME) {
        spawn_child(NAME, true);
        return;
    }
    let base = state_dir();
    let world = setup_world(&base, PR_WORKFLOW);
    clear_git_log();

    let mut runner = fresh_runner(&world, PR_WORKFLOW, 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    drop(runner);

    let merge_commit = person_merge_on_remote(&world, &base, 17);
    // `gh pr view` reports a head that is not the recorded PR head.
    write_view(&base, "MERGED", Some(&merge_commit), Some("0000000"));
    let mut resumed = resumed_runner(&world, PR_WORKFLOW, 1, false);
    assert_eq!(
        resumed.run().expect("mismatched head resume"),
        RunStatus::Blocked
    );
    drop(resumed);

    let task = Issue::open(&world.issue)
        .expect("issue opens")
        .task(1)
        .expect("task 1")
        .clone();
    assert_eq!(task.status, Status::ReadyForAgent);
    assert_eq!(task.merged, None);
    let repair = repair_containing(&world.issue, &["reports head", "recorded head"])
        .expect("the repair names the reported and recorded heads");
    assert!(repair.contains("0000000"), "{repair}");
    let document = run_md(&world.issue);
    assert_eq!(document.front.get("status"), Some("blocked"));
    assert!(
        !document.body.contains("| merged |"),
        "a mismatched head writes no merged row:\n{}",
        document.body
    );

    // With the real head the same PR verifies and the run finishes.
    write_view(&base, "MERGED", Some(&merge_commit), Some(&world.head));
    let mut retried = resumed_runner(&world, PR_WORKFLOW, 2, true);
    assert_eq!(retried.run().expect("retry"), RunStatus::Done);
    drop(retried);
    let task = Issue::open(&world.issue)
        .expect("issue opens")
        .task(1)
        .expect("task 1")
        .clone();
    assert_eq!(task.status, Status::Resolved);
    assert_eq!(task.merged.as_deref(), Some(merge_commit.as_str()));
}

#[test]
fn pr_mode_accepts_a_merge_already_on_local_main() {
    const NAME: &str = "pr_mode_accepts_a_merge_already_on_local_main";
    if !is_child(NAME) {
        spawn_child(NAME, true);
        return;
    }
    let base = state_dir();
    let world = setup_world(&base, PR_WORKFLOW);
    clear_git_log();

    let mut runner = fresh_runner(&world, PR_WORKFLOW, 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    drop(runner);

    // Simulate a person who merged the PR on the local base without pushing
    // the remote base: the resume accepts a merge commit already on `main`.
    run_git(
        &world.root,
        &[
            "merge",
            "--no-ff",
            "--no-edit",
            &world.branch,
            "-m",
            "Merge pull request #17 from example/agent/01-first-task",
        ],
    );
    let merge_commit = run_git(&world.root, &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    write_view(&base, "MERGED", Some(&merge_commit), Some(&world.head));
    let mut resumed = resumed_runner(&world, PR_WORKFLOW, 1, false);
    assert_eq!(
        resumed.run().expect("local-only merge resume"),
        RunStatus::Done
    );
    drop(resumed);

    let task = Issue::open(&world.issue)
        .expect("issue opens")
        .task(1)
        .expect("task 1")
        .clone();
    assert_eq!(task.status, Status::Resolved);
    assert_eq!(task.merged.as_deref(), Some(merge_commit.as_str()));
    let verification = verify_task_merge(Some(&world.repo), "main", &task, true);
    assert!(verification.is_verified(), "{verification:?}");
    let document = run_md(&world.issue);
    assert_eq!(document.front.get("status"), Some("done"));
}

#[test]
fn pr_mode_closed_pr_blocks_with_repair_and_keeps_branch() {
    const NAME: &str = "pr_mode_closed_pr_blocks_with_repair_and_keeps_branch";
    if !is_child(NAME) {
        spawn_child(NAME, true);
        return;
    }
    let base = state_dir();
    let world = setup_world(&base, PR_WORKFLOW);
    clear_git_log();

    let mut runner = fresh_runner(&world, PR_WORKFLOW, 1);
    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    drop(runner);

    write_view(&base, "CLOSED", None, Some(&world.head));
    let mut resumed = resumed_runner(&world, PR_WORKFLOW, 2, false);
    assert_eq!(resumed.run().expect("resume"), RunStatus::Blocked);
    drop(resumed);

    let task = Issue::open(&world.issue)
        .expect("issue opens")
        .task(1)
        .expect("task 1")
        .clone();
    assert_eq!(task.status, Status::ReadyForAgent);
    assert_eq!(task.merged, None);
    assert_eq!(task.pr.as_ref().map(|pr| pr.number), Some(17));
    let repair = repair_containing(&world.issue, &["PR #17", "closed without merging"])
        .expect("the repair names the closed PR");
    assert!(repair.contains("closed"), "{repair}");
    let document = run_md(&world.issue);
    assert_eq!(document.front.get("status"), Some("blocked"));
    assert!(
        document
            .body
            .contains("PR #17 for task 01 was closed without merging"),
        "{}",
        document.body
    );
    assert!(
        !document.body.contains("| merged |"),
        "a closed PR writes no merged row:\n{}",
        document.body
    );
    assert!(
        git_succeeds(
            &world.root,
            &[
                "rev-parse",
                "--verify",
                &format!("refs/heads/{}", world.branch)
            ]
        ),
        "the branch stays"
    );
    assert!(world.worktree_path.exists(), "the worktree stays");
    assert!(
        git_succeeds(
            &world.remote,
            &[
                "rev-parse",
                "--verify",
                &format!("refs/heads/{}", world.branch)
            ]
        ),
        "the remote branch stays"
    );
    let log = gh_log();
    let lines: Vec<&str> = log.lines().collect();
    assert!(lines.iter().any(|line| line.starts_with("pr view 17")));
    assert_no_auto_merge(&lines);
}

#[test]
fn pr_mode_passive_paths_never_call_gh() {
    const NAME: &str = "pr_mode_passive_paths_never_call_gh";
    if !is_child(NAME) {
        spawn_child(NAME, true);
        return;
    }
    let base = state_dir();
    let world = setup_world(&base, PR_WORKFLOW);
    clear_git_log();
    let _ = fs::remove_file(gh_log_path());

    let workflow = Workflow::read(warp_flow_core::layout::pinned_workflow(&world.issue))
        .expect("workflow reads");
    workflow.validate().expect("validate is passive");
    let diagnostics = workflow.diagnostics();
    assert!(
        diagnostics
            .iter()
            .all(|finding| !finding.severity.is_blocking()),
        "{diagnostics:?}"
    );
    prepare(&world.issue).expect("prepare is passive");
    assert_eq!(gh_log(), "", "passive paths never invoke gh");
    let git_log = git_log();
    for line in git_log.lines() {
        assert!(
            !line.contains(" push ")
                && !line.contains(" fetch ")
                && !line.contains(" pull ")
                && !line.contains(" ls-remote "),
            "passive paths never reach the network: `{line}`"
        );
    }
}
