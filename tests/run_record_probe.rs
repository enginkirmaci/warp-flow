//! Headless probes for the selected-step/task record: its real header and task
//! selector, the ordered sections scoped to the selected task, inline markdown
//! and unified-diff expansions, history for task/file selection, and the old
//! global Run-tab cards being gone.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use gpui::{Modifiers, Point, Role, TestAppContext, VisualTestContext, WindowHandle, px, size};
use gpui_kit::test::TestQueryExt as _;
use warp_flow::app::Launch;
use warp_flow::host::{self, Driver, DriverContext, Host, Phase};
use warp_flow::store;
use warp_flow::theme;
use warp_flow::ui::screens::Screen;
use warp_flow::ui::window::FlowApp;
use warp_flow_core::artifact::{Issue, Status};
use warp_flow_core::control::{Control, Signal};
use warp_flow_core::evidence::StepEvidence;
use warp_flow_core::run::RunStatus;

/// `HOME` is process-global and the settings document resolves from it, so the
/// scenarios take turns on one lock.
static HOME_LOCK: Mutex<()> = Mutex::new(());

fn hold_home() -> MutexGuard<'static, ()> {
    HOME_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn scratch_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!(
        "warpflow-record-probe-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&home);
    fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: every probe holds HOME_LOCK for its whole scenario.
    unsafe { std::env::set_var("HOME", &home) };
    home
}

fn cleanup(home: PathBuf) {
    let _ = fs::remove_dir_all(home);
}

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent folder");
    }
    fs::write(path, text).expect("file");
}

fn run_git(dir: &Path, args: &[&str]) {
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
}

fn git_output(dir: &Path, args: &[&str]) -> String {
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

fn commit_all(repo: &Path, message: &str) {
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "--quiet", "-m", message]);
}

/// A git repository with one base file and an initialized main branch.
fn init_repo(home: &Path, name: &str) -> PathBuf {
    let repo = home.join(name);
    fs::create_dir_all(repo.join(".scratch")).expect("repository folder");
    fs::create_dir_all(repo.join("src")).expect("source folder");
    write(&repo.join("src/lib.rs"), "alpha\n");
    run_git(&repo, &["init", "--initial-branch=main", "--quiet"]);
    run_git(&repo, &["config", "user.email", "probe@example.com"]);
    run_git(&repo, &["config", "user.name", "Record Probe"]);
    run_git(&repo, &["config", "commit.gpgsign", "false"]);
    repo
}

fn issue_dir(repo: &Path, id: &str) -> PathBuf {
    let dir = repo.join(".scratch").join(id);
    fs::create_dir_all(&dir).expect("issue folder");
    dir
}

fn seed_spec(repo: &Path, id: &str, title: &str, body: &str) {
    let dir = issue_dir(repo, id);
    write(
        &dir.join("spec.md"),
        &format!("---\nstatus: ready-for-agent\n---\n\n# {title}\n\n{body}\n"),
    );
}

fn seed_doc(repo: &Path, id: &str, relative: &str, text: &str) {
    write(&issue_dir(repo, id).join(relative), text);
}

fn seed_task(
    repo: &Path,
    id: &str,
    number: u32,
    title: &str,
    intent: &str,
    status: &str,
    branch: Option<&str>,
) {
    let branch = branch
        .map(|branch| format!("**Branch:** {branch}\n"))
        .unwrap_or_default();
    write(
        &issue_dir(repo, id).join(format!("issues/{number:02}-task.md")),
        &format!(
            "# {number:02}: {title}\n\n\
             **What to build:** {intent}\n\
             **Blocked by:** None\n\
             **Status:** {status}\n\
             **Category:** feature\n\
             {branch}\n\
             - [ ] Acceptance criterion\n"
        ),
    );
}

fn seed_workflow(repo: &Path, id: &str, steps: &str) {
    let dir = issue_dir(repo, id);
    write(
        &warp_flow_core::layout::pinned_workflow(&dir),
        &format!("schema = 3\nname = \"implement\"\nrevision = 7\n\n{steps}"),
    );
}

fn seed_run(
    repo: &Path,
    id: &str,
    status: &str,
    step: &str,
    budget: Option<u32>,
    rows: &[(&str, &str, u32, &str, &str)],
) {
    let dir = issue_dir(repo, id);
    let mut body = format!(
        "# Run: implement\n\n**Issue:** `{id}`\n\n**Workflow:** `implement` revision 7\n\n\
         ## Log\n\n| Step | Task | Attempt | Outcome | At |\n\
         | --- | --- | --- | --- | --- |\n"
    );
    for (row_step, task, attempt, outcome, at) in rows {
        body.push_str(&format!(
            "| {row_step} | {task} | {attempt} | {outcome} | {at} |\n"
        ));
    }
    let budget = budget
        .map(|budget| format!("max_attempts: {budget}\n"))
        .unwrap_or_default();
    write(
        &dir.join("run.md"),
        &format!(
            "---\nissue: {id}\nworkflow: implement\nrevision: 7\nrunning: {step}\n\
             status: {status}\n{budget}started: 2026-11-21T11:00:00Z\n\
             updated: 2026-11-21T12:10:00Z\n---\n{body}"
        ),
    );
}

#[expect(
    clippy::too_many_arguments,
    reason = "a probe seeds one session record field by field"
)]
fn seed_session(
    repo: &Path,
    id: &str,
    name: &str,
    step: &str,
    task: Option<u32>,
    attempt: u32,
    status: &str,
    updated: &str,
    text: &str,
) {
    let mut front = format!("---\nsession: ses_{step}\nharness: dsh\nstep: {step}\n");
    if let Some(task) = task {
        front.push_str(&format!("task: {task:02}\n"));
    }
    front.push_str(&format!(
        "attempt: {attempt}\nstatus: {status}\nupdated: {updated}\n---\n\n# Session: {step}\n\n{text}\n"
    ));
    write(&issue_dir(repo, id).join("sessions").join(name), &front);
}

#[expect(
    clippy::too_many_arguments,
    reason = "a probe seeds one repair record field by field"
)]
fn seed_repair(
    repo: &Path,
    id: &str,
    number: u32,
    step: &str,
    task: Option<u32>,
    attempt: u32,
    of: u32,
    outcome: &str,
    at: &str,
    summary: &str,
) {
    let task = task
        .map(|task| format!("task: {task:02}\n"))
        .unwrap_or_default();
    write(
        &issue_dir(repo, id).join(format!("repairs/{number:02}.md")),
        &format!(
            "---\nstep: {step}\n{task}attempt: {attempt}\nof: {of}\noutcome: {outcome}\n\
             at: {at}\n---\n\n# Repair {number:02}\n\n{summary}\n"
        ),
    );
}

fn open_app(
    cx: &mut TestAppContext,
    repos: Vec<PathBuf>,
) -> (WindowHandle<FlowApp>, gpui::Entity<FlowApp>) {
    let mut page = None;
    let handle = cx.open_window(size(px(1500.), px(1600.)), |window, cx| {
        let app = FlowApp::new(Launch { repos }, window, cx);
        page = Some(cx.entity());
        app
    });
    let page = page.expect("the window entity exists");
    cx.update(|app| {
        page.update(app, |page, cx| {
            page.set_filter_for_probe(store::RunFilter::All, cx);
        });
    });
    (handle, page)
}

fn open_app_with_host(
    cx: &mut TestAppContext,
    repos: Vec<PathBuf>,
    host: Arc<Host>,
) -> (WindowHandle<FlowApp>, gpui::Entity<FlowApp>) {
    let mut page = None;
    let handle = cx.open_window(size(px(1500.), px(1600.)), |window, cx| {
        let app = FlowApp::with_host(Launch { repos }, host, window, cx);
        page = Some(cx.entity());
        app
    });
    let page = page.expect("the window entity exists");
    cx.update(|app| {
        page.update(app, |page, cx| {
            page.set_filter_for_probe(store::RunFilter::All, cx);
        });
    });
    (handle, page)
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));
    }
}

fn wait_for(
    cx: &mut VisualTestContext,
    what: &str,
    mut ready: impl FnMut(&mut VisualTestContext) -> bool,
) {
    for _ in 0..30 {
        settle(cx);
        if ready(cx) {
            return;
        }
    }
    panic!("{what} did not arrive");
}

fn wait_for_bounds(cx: &mut VisualTestContext, name: &str) {
    for _ in 0..30 {
        settle(cx);
        if cx.debug_bounds(selector(name)).is_some() {
            return;
        }
    }
    panic!("{name} did not arrive");
}

/// Open the phase group holding `step` when the design's default left it
/// folded (Plan and Close fold unless they hold the current step).
fn reveal_rail_step(cx: &mut VisualTestContext, group: &str, step: &str) {
    let step_selector = format!("flow-rail-step-{step}");
    if cx.debug_bounds(selector(&step_selector)).is_none() {
        click(cx, &format!("flow-rail-group-{group}"));
    }
}

fn selector(selector: &str) -> &'static str {
    Box::leak(selector.to_string().into_boxed_str())
}

fn bounds(cx: &mut VisualTestContext, name: &str) -> gpui::Bounds<gpui::Pixels> {
    cx.debug_bounds(selector(name))
        .unwrap_or_else(|| panic!("{name} is missing from the frame"))
}

fn click(cx: &mut VisualTestContext, name: &str) {
    let bounds = bounds(cx, name);
    let center = Point {
        x: bounds.origin.x + bounds.size.width / 2.,
        y: bounds.origin.y + bounds.size.height / 2.,
    };
    cx.simulate_click(center, Modifiers::default());
    settle(cx);
}

/// Open the board's card through the keyboard path, which also reveals a card
/// whose lane sits off screen at the probe's 1500 px width.
fn open_card_from_end(cx: &mut VisualTestContext, page: &gpui::Entity<FlowApp>, lefts: usize) {
    let focus = page.read_with(cx, |page, _| page.board_focus_handle());
    cx.update(|window, cx| window.focus(&focus, cx));
    settle(cx);
    cx.simulate_keystrokes("end");
    for _ in 0..lefts {
        cx.simulate_keystrokes("left");
    }
    cx.simulate_keystrokes("enter");
    settle(cx);
}

fn history_len(cx: &mut VisualTestContext, page: &gpui::Entity<FlowApp>) -> usize {
    page.read_with(cx, |page, _| page.history_len_for_probe())
}

fn labels(cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|window, _| {
        window
            .elements()
            .into_iter()
            .filter_map(|element| element.label().map(str::to_owned))
            .collect()
    })
}

fn has_label(cx: &mut VisualTestContext, label: &str) -> bool {
    cx.update(|window, _| window.try_find_by_label(label).is_some())
}

fn role_of(cx: &mut VisualTestContext, label: &str) -> Option<Role> {
    cx.update(|window, _| window.find_by_label(label).role())
}

fn any_label_contains(cx: &mut VisualTestContext, needle: &str) -> bool {
    labels(cx).iter().any(|label| label.contains(needle))
}

fn selected_task_for(
    cx: &mut VisualTestContext,
    page: &gpui::Entity<FlowApp>,
    step: &str,
) -> Option<u32> {
    page.read_with(cx, |page, _| {
        let key = page.selected_run_for_probe()?;
        page.view_state_for_probe()
            .selected_task_for_step(key, step)
    })
}

fn file_expanded(cx: &mut VisualTestContext, page: &gpui::Entity<FlowApp>, path: &str) -> bool {
    page.read_with(cx, |page, _| {
        let Some(key) = page.selected_run_for_probe() else {
            return false;
        };
        page.view_state_for_probe().file_expanded(key, path)
    })
}

fn screen_of(cx: &mut VisualTestContext, page: &gpui::Entity<FlowApp>) -> Option<Screen> {
    page.read_with(cx, |page, _| page.screen_for_probe())
}

fn active_document(cx: &mut VisualTestContext, page: &gpui::Entity<FlowApp>) -> Option<String> {
    page.read_with(cx, |page, cx| {
        page.screens_for_probe()
            .documents_for_probe()
            .read(cx)
            .active_document_for_probe()
    })
}

/// A waiting run over a real repository: two tasks with real branches, review
/// artifacts with verdict front matter, sessions and repairs for both tasks.
fn seed_two_task_repo(home: &Path) -> PathBuf {
    let repo = init_repo(home, "repo-a");
    seed_spec(
        &repo,
        "run-record",
        "Record run",
        "The record probe's real spec body.",
    );
    seed_workflow(
        &repo,
        "run-record",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\
         produces = \"spec.md\"\n\n\
         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n\n\
         [[step]]\nid = \"review\"\nkind = \"harness\"\nskill = \"review\"\nper_task = true\n\
         produces = \"review.md\"\n\n\
         [[step]]\nid = \"test\"\nkind = \"gate\"\ncommand = \"cargo test --locked\"\n\
         per_task = true\ndepends_on = [\"review\"]\n",
    );
    seed_task(
        &repo,
        "run-record",
        1,
        "First task",
        "Build the first thing.",
        "ready-for-agent",
        Some("agent/01-first"),
    );
    seed_task(
        &repo,
        "run-record",
        2,
        "Second task",
        "Build the second thing.",
        "ready-for-agent",
        Some("agent/02-second"),
    );
    seed_run(
        &repo,
        "run-record",
        "running",
        "code@02",
        None,
        &[
            ("analyze", "-", 1, "done", "2026-11-21T12:00:00Z"),
            ("code", "01", 1, "done", "2026-11-21T12:02:00Z"),
            ("code", "02", 1, "running", "2026-11-21T12:05:00Z"),
            ("test", "01", 1, "passed", "2026-11-21T12:04:00Z"),
            ("test", "02", 1, "gate-failed", "2026-11-21T12:07:00Z"),
        ],
    );
    seed_doc(
        &repo,
        "run-record",
        "review-01.md",
        "---\nverdict: changes\n---\n\n# Review 01\n\nTask one needs another pass.\n",
    );
    seed_doc(
        &repo,
        "run-record",
        "review-02.md",
        "---\nverdict: ready\n---\n\n# Review 02\n\nTask two is ready.\n",
    );
    seed_session(
        &repo,
        "run-record",
        "analyze.md",
        "analyze",
        None,
        1,
        "done",
        "2026-11-21T12:01:00Z",
        "The analyze session's real transcript.",
    );
    seed_session(
        &repo,
        "run-record",
        "code-task-01.md",
        "code",
        Some(1),
        1,
        "done",
        "2026-11-21T12:04:00Z",
        "Task one code session transcript.",
    );
    seed_session(
        &repo,
        "run-record",
        "code-task-02.md",
        "code",
        Some(2),
        1,
        "done",
        "2026-11-21T12:08:00Z",
        "Task two code session transcript.",
    );
    let issue = issue_dir(&repo, "run-record");
    for evidence in [
        StepEvidence {
            step: "code".to_owned(),
            task: Some(1),
            kind: "harness".to_owned(),
            attempt: 1,
            round: None,
            outcome: "done".to_owned(),
            started: "2026-11-21T12:02:00Z".to_owned(),
            finished: "2026-11-21T12:04:00Z".to_owned(),
            duration_ms: 120_000,
            waited_ms: None,
            command: None,
            exit_code: None,
            session: Some("ses_code".to_owned()),
            agent: None,
            agent_requested: None,
            agent_fallback: None,
            commit: None,
            output: None,
            full_log: None,
            output_truncated: false,
            progress_status: None,
            progress_at: None,
        },
        StepEvidence {
            step: "code".to_owned(),
            task: Some(2),
            kind: "harness".to_owned(),
            attempt: 1,
            round: None,
            outcome: "done".to_owned(),
            started: "2026-11-21T12:05:00Z".to_owned(),
            finished: "2026-11-21T12:08:00Z".to_owned(),
            duration_ms: 180_000,
            waited_ms: None,
            command: None,
            exit_code: None,
            session: Some("ses_code".to_owned()),
            agent: None,
            agent_requested: None,
            agent_fallback: None,
            commit: None,
            output: None,
            full_log: None,
            output_truncated: false,
            progress_status: None,
            progress_at: None,
        },
    ] {
        evidence.write(&issue).expect("step evidence");
    }
    write(&repo.join("src/lib.rs"), "alpha\ngamma\n");
    commit_all(&repo, "seed the record run");

    run_git(&repo, &["checkout", "-b", "agent/01-first"]);
    write(&repo.join("src/lib.rs"), "alpha\nbeta\n");
    commit_all(&repo, "the first task's work");
    // The task branch also carries a `.scratch/` bookkeeping file: it is a run
    // artifact, never one of the task's changed files.
    write(
        &repo.join(".scratch/run-record/notes.md"),
        "# Task 01 notes\n\nBookkeeping written on the task branch.\n",
    );
    commit_all(&repo, "task 01's scratch bookkeeping");
    run_git(&repo, &["checkout", "main"]);
    run_git(&repo, &["checkout", "-b", "agent/02-second"]);
    write(&repo.join("src/other.rs"), "gamma\ndelta\n");
    commit_all(&repo, "the second task's work");
    run_git(&repo, &["checkout", "main"]);
    // The run's own bookkeeping file is in the issue folder (the branch added
    // it, and later record commits keep it there), so the record can render
    // its real text rather than a missing-file note.
    write(
        &repo.join(".scratch/run-record/notes.md"),
        "# Task 01 notes\n\nBookkeeping written on the task branch.\n",
    );
    repo
}

#[gpui_kit::gpui::test]
fn the_record_header_and_task_selector_are_real_and_scoped_selection_pushes_history(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("header");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_two_task_repo(&home);

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-record");
    assert_eq!(history_len(cx, &page), 1);

    assert!(cx.debug_bounds("flow-selected-step").is_some());
    assert!(cx.debug_bounds("flow-selected-step-code").is_some());
    assert!(cx.debug_bounds("flow-record-task-selector").is_some());
    assert!(cx.debug_bounds("flow-record-task-01").is_some());
    assert!(cx.debug_bounds("flow-record-task-02").is_some());
    assert_eq!(role_of(cx, "Kind: harness"), Some(Role::Status));
    assert_eq!(role_of(cx, "Task scope: per task"), Some(Role::Status));
    assert_eq!(role_of(cx, "pinned revision 7"), Some(Role::Status));
    assert_eq!(role_of(cx, "duration 3m 00s"), Some(Role::Status));
    assert!(
        has_label(cx, "Selected step code: running"),
        "the selected task's real state/outcome is shown: {:?}",
        labels(cx)
    );
    assert!(cx.debug_bounds("flow-selected-step-state-code").is_some());
    assert!(
        has_label(cx, "Task 02: Second task") && has_label(cx, "Task 01: First task"),
        "the selector lists the real tasks"
    );
    assert!(
        has_label(cx, "Task 02 · Second task") && has_label(cx, "Build the second thing."),
        "the selected task's title and intent are shown"
    );
    assert!(
        !has_label(cx, "Build the first thing."),
        "another task's intent is not mixed into the selected record"
    );

    // Selecting task 01 scopes every section and pushes one history step.
    click(cx, "flow-record-task-01");
    assert_eq!(history_len(cx, &page), 2);
    assert_eq!(selected_task_for(cx, &page, "code"), Some(1));
    assert!(has_label(cx, "Task 01 · First task"));
    assert!(has_label(cx, "Build the first thing."));
    assert!(!has_label(cx, "Build the second thing."));
    assert_eq!(role_of(cx, "duration 2m 00s"), Some(Role::Status));
    assert!(has_label(
        cx,
        "Selected step code: 2 tasks written in worktrees"
    ));

    // Reselecting the shown task is not navigation.
    click(cx, "flow-record-task-01");
    assert_eq!(history_len(cx, &page), 2);

    // Back restores the selection the view has before the click.
    click(cx, "flow-back");
    assert_eq!(history_len(cx, &page), 1);
    assert_eq!(selected_task_for(cx, &page, "code"), None);
    assert!(has_label(cx, "Task 02 · Second task"));
    assert!(!has_label(cx, "Build the first thing."));

    // The design's section order, only for sections with real data. The code
    // step has no primary document or gate.
    wait_for_bounds(cx, "flow-record-changed-files");
    wait_for_bounds(cx, "flow-record-artifacts");
    assert!(cx.debug_bounds("flow-record-what-happened").is_some());
    assert!(cx.debug_bounds("flow-record-attempts").is_some());
    assert!(cx.debug_bounds("flow-record-log").is_some());
    assert!(cx.debug_bounds("flow-record-primary").is_none());
    assert!(cx.debug_bounds("flow-record-gate").is_none());
    let what = bounds(cx, "flow-record-what-happened");
    let changed = bounds(cx, "flow-record-changed-files");
    let artifacts = bounds(cx, "flow-record-artifacts");
    let attempts = bounds(cx, "flow-record-attempts");
    let log = bounds(cx, "flow-record-log");
    assert!(
        what.origin.y < changed.origin.y,
        "What happened comes first"
    );
    assert!(
        changed.origin.y < artifacts.origin.y,
        "Changed files precedes Artifacts"
    );
    assert!(
        artifacts.origin.y < attempts.origin.y,
        "Artifacts precedes Attempts"
    );
    assert!(attempts.origin.y < log.origin.y, "Attempts precedes Log");

    // No fixed budget is invented when the record carries none.
    let labels = labels(cx);
    assert!(
        !labels
            .iter()
            .any(|label| label.contains("Attempt") && label.contains(" of ")),
        "a record with no budget shows no 'of N': {labels:?}"
    );

    // The old global Run-tab cards are gone.
    for old in [
        "flow-tasks",
        "flow-run-attempts",
        "flow-run-engine-log",
        "flow-run-sessions",
        "flow-run-matrix-head",
        "flow-run-task-01",
        "flow-run-level-0",
    ] {
        assert!(
            cx.debug_bounds(old).is_none(),
            "the old global card selector {old} is removed"
        );
    }

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn primary_documents_show_real_declared_artifacts_verdicts_and_missing_explanations(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("primary");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = init_repo(&home, "repo-a");
    seed_spec(
        &repo,
        "run-primary",
        "Primary run",
        "Real spec body sentinel. The prose says verdict: ready, which is not front matter.",
    );
    seed_doc(
        &repo,
        "run-primary",
        "review-01.md",
        "---\nverdict: changes\n---\n\n# Review\n\nReal review body sentinel.\n",
    );
    seed_doc(
        &repo,
        "run-primary",
        "summary.md",
        "# Summary\n\nReal summary body sentinel.\n",
    );
    seed_workflow(
        &repo,
        "run-primary",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\
         produces = \"spec.md\"\n\n\
         [[step]]\nid = \"review\"\nkind = \"harness\"\nskill = \"review\"\nper_task = true\n\
         produces = \"review.md\"\n\n\
         [[step]]\nid = \"summary\"\nkind = \"harness\"\nskill = \"summary\"\n\
         produces = \"summary.md\"\n\n\
         [[step]]\nid = \"report\"\nkind = \"harness\"\nskill = \"code\"\n\
         produces = \"report.md\"\n",
    );
    seed_task(
        &repo,
        "run-primary",
        1,
        "Only task",
        "Do the work.",
        "ready-for-agent",
        None,
    );
    seed_run(
        &repo,
        "run-primary",
        "running",
        "review@01",
        None,
        &[
            ("analyze", "-", 1, "done", "2026-11-21T12:00:00Z"),
            ("review", "01", 1, "done", "2026-11-21T12:02:00Z"),
            ("summary", "-", 1, "done", "2026-11-21T12:03:00Z"),
            ("report", "-", 1, "done", "2026-11-21T12:04:00Z"),
        ],
    );
    commit_all(&repo, "seed the primary run");

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-primary");
    assert!(cx.debug_bounds("flow-selected-step-review").is_some());
    // One task: no selector, but the selected task's title and intent are real.
    assert!(cx.debug_bounds("flow-record-task-selector").is_none());
    assert!(has_label(cx, "Task 01 · Only task"));
    assert!(has_label(cx, "Do the work."));

    // The per-task declared `review.md` is the real `review-01.md` artifact;
    // its verdict comes only from front matter.
    wait_for_bounds(cx, "flow-record-primary-review-01-md");
    assert_eq!(
        role_of(cx, "Primary document review-01.md"),
        Some(Role::Heading)
    );
    assert!(
        cx.debug_bounds("flow-record-primary-review-01-md-body")
            .is_some()
    );
    assert_eq!(role_of(cx, "Verdict: changes"), Some(Role::Status));
    assert!(
        any_label_contains(cx, "review-01.md"),
        "the primary document names its real path"
    );

    // `spec.md` is declared by analyze; its prose `verdict: ready` is not a
    // front-matter verdict.
    reveal_rail_step(cx, "plan", "analyze");
    click(cx, "flow-rail-step-analyze");
    wait_for_bounds(cx, "flow-record-primary-spec-md");
    assert!(
        cx.debug_bounds("flow-record-primary-spec-md-body")
            .is_some()
    );
    assert!(
        cx.debug_bounds("flow-record-primary-spec-md-verdict")
            .is_none()
    );
    assert!(
        !has_label(cx, "Verdict: ready"),
        "a verdict word in the body is never shown as a verdict"
    );

    // A declared artifact that is absent gets a one-line explanation, not a
    // completed-looking panel.
    click(cx, "flow-rail-step-report");
    wait_for_bounds(cx, "flow-record-primary-report-md-missing");
    assert!(
        cx.debug_bounds("flow-record-primary-report-md-body")
            .is_none()
    );
    assert!(
        has_label(
            cx,
            "Declared artifact report.md is not in this issue folder."
        ),
        "the missing declared artifact is explained: {:?}",
        labels(cx)
    );

    reveal_rail_step(cx, "close", "summary");
    click(cx, "flow-rail-step-summary");
    wait_for_bounds(cx, "flow-record-primary-summary-md");
    assert_eq!(
        role_of(cx, "Primary document summary.md"),
        Some(Role::Heading)
    );
    assert!(
        cx.debug_bounds("flow-record-primary-summary-md-body")
            .is_some()
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn changed_files_expand_their_real_unified_diff_and_never_show_another_task(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("changed");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_two_task_repo(&home);

    let (handle, page) = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-record");
    click(cx, "flow-record-task-01");
    wait_for_bounds(cx, "flow-record-changed-files");
    assert!(
        has_label(cx, "Changed files · 1 file"),
        "Changed files counts only the task's real work: {:?}",
        labels(cx)
    );
    // The section's one labelled action sits at the head's right edge; the
    // provenance line below is plain meta with no button at all.
    let section = bounds(cx, "flow-record-changed-files");
    let head_action = bounds(cx, "flow-record-open-changes");
    assert!(
        head_action.top() <= section.top() + px(44.)
            && head_action.right() >= section.right() - px(30.),
        "the Changes action sits at the section head's right edge: {head_action:?} in {section:?}"
    );
    assert_eq!(
        role_of(cx, "Open in Changes"),
        Some(Role::Button),
        "the head action names its destination once"
    );
    let provenance = bounds(cx, "flow-record-changed-provenance");
    assert!(
        provenance.top() >= head_action.bottom() - px(1.),
        "the provenance line sits below the head and carries no button"
    );
    assert_eq!(
        cx.update(|window, _| window.find_all_by_label("Open in Changes").len()),
        1,
        "the section says Open in Changes once, not per row"
    );
    // Each file row keeps its own quiet glyph, which names its file and, on
    // hover, takes the change counts' place inside the row ahead of the
    // inline-diff chevron. Counts and glyph share one right edge.
    let file_row = bounds(cx, "flow-record-file-src-lib-rs");
    let file_action = bounds(cx, "flow-record-file-open-src-lib-rs");
    let file_meta = bounds(cx, "flow-record-file-src-lib-rs-meta");
    assert!(
        file_action.top() >= file_row.top() - px(2.)
            && file_action.bottom() <= file_row.bottom() + px(2.)
            && file_action.right() < file_row.right(),
        "the file's glyph sits inside its row: {file_action:?} in {file_row:?}"
    );
    assert!(
        (file_meta.right() - file_action.right()).abs() <= px(1.),
        "the counts and the glyph share the row's right edge: {file_meta:?} vs {file_action:?}"
    );
    assert_eq!(
        role_of(cx, "Open src/lib.rs in Changes"),
        Some(Role::Button),
        "the file glyph names the file it opens"
    );
    // Hovering replaces the counts with the glyph in the same slot: neither
    // moves, so the row stays right-aligned instead of reflowing.
    cx.simulate_mouse_move(file_row.center(), None, Modifiers::default());
    settle(cx);
    let hovered_meta = bounds(cx, "flow-record-file-src-lib-rs-meta");
    let hovered_action = bounds(cx, "flow-record-file-open-src-lib-rs");
    assert!(
        (hovered_meta.right() - file_meta.right()).abs() <= px(1.)
            && (hovered_action.right() - file_action.right()).abs() <= px(1.),
        "hovering leaves the counts and glyph on the same right edge: {hovered_meta:?} / \
         {hovered_action:?} vs {file_meta:?} / {file_action:?}"
    );
    assert!(cx.debug_bounds("flow-record-file-src-lib-rs").is_some());
    assert!(
        cx.debug_bounds("flow-record-file-src-other-rs").is_none(),
        "task 02's file is not in task 01's record"
    );
    assert!(
        cx.debug_bounds("flow-record-file-scratch-run-record-notes-md")
            .is_none(),
        "the .scratch/ bookkeeping is not a Changed files row"
    );
    // The .scratch/ bookkeeping is its own collapsed section, separate from
    // Changed files, and the path is named there rather than among the work.
    wait_for_bounds(cx, "flow-record-run-artifacts");
    assert_eq!(
        role_of(cx, "Run artifacts · 1 item"),
        Some(Role::Heading),
        "Run artifacts is its own section heading: {:?}",
        labels(cx)
    );
    let run_artifacts_row = cx.update(|window, _| {
        window
            .elements()
            .into_iter()
            .find(|element| {
                element.label().is_some_and(|label| {
                    label.starts_with("Run artifact ") && label.contains(".scratch")
                })
            })
            .expect("a Run artifact row names the .scratch/ path")
    });
    assert_eq!(
        run_artifacts_row.checked(),
        Some(false),
        "the row announces its collapsed state; the body stays folded"
    );
    assert!(
        cx.debug_bounds("flow-record-run-artifact-body--scratch-run-record-notes-md")
            .is_none(),
        "Run artifacts starts collapsed"
    );
    let changed_region = bounds(cx, "flow-record-changed-files");
    let artifacts_region = bounds(cx, "flow-record-run-artifacts");
    assert!(
        changed_region.origin.y < artifacts_region.origin.y,
        "Run artifacts follows Changed files"
    );
    // Expanding the run artifact grows its real markdown inline.
    click(cx, "flow-record-run-artifact--scratch-run-record-notes-md");
    wait_for_bounds(
        cx,
        "flow-record-run-artifact-body--scratch-run-record-notes-md",
    );
    assert!(
        cx.debug_bounds("flow-record-run-artifact-markdown--scratch-run-record-notes-md")
            .is_some(),
        "the expanded run artifact renders its real document: {:?}",
        labels(cx)
    );
    assert!(
        has_label(cx, "Task 01 · agent/01-first → main"),
        "the changed-files provenance is the task's real branch and base"
    );
    let base = history_len(cx, &page);

    // Expanding a file grows its unified diff inline with hunks and old/new
    // line numbers; it pushes history and preserves the expansion.
    click(cx, "flow-record-file-src-lib-rs");
    assert_eq!(history_len(cx, &page), base + 1);
    assert!(file_expanded(cx, &page, "src/lib.rs"));
    wait_for_bounds(cx, "flow-record-file-src-lib-rs-body");
    let labels = labels(cx);
    assert!(
        labels
            .iter()
            .any(|label| label.starts_with("@@") && label.contains("-1,2 +1,2")),
        "the real hunk header is shown: {labels:?}"
    );
    assert!(
        labels
            .iter()
            .any(|label| label.contains("old — · new 2 · + beta")),
        "the added line carries its new number: {labels:?}"
    );
    assert!(
        labels
            .iter()
            .any(|label| label.contains("old 2 · new — · − gamma")),
        "the removed line carries its old number: {labels:?}"
    );
    assert!(
        labels
            .iter()
            .any(|label| label.contains("old 1 · new 1") && label.contains("alpha")),
        "the context line carries both numbers: {labels:?}"
    );

    // The head action opens the whole task in Changes with no file picked.
    let before_head = history_len(cx, &page);
    click(cx, "flow-record-open-changes");
    wait_for_bounds(cx, "flow-diff-patch");
    assert_eq!(screen_of(cx, &page), Some(Screen::Changes));
    assert_eq!(
        page.read_with(cx, |page, _| {
            let key = page.selected_run_for_probe().expect("a run is open");
            page.view_state_for_probe().selected_task(key)
        }),
        Some(1),
        "the head action opens the selected task in Changes"
    );
    assert_eq!(
        history_len(cx, &page),
        before_head + 1,
        "the head action is one history step"
    );
    click(cx, "flow-back");
    wait_for_bounds(cx, "flow-record-file-src-lib-rs-body");

    // A changed file's own glyph opens Changes at that task and file as one
    // history step; Back returns to the expanded Run record.
    let before_open = history_len(cx, &page);
    click(cx, "flow-record-file-open-src-lib-rs");
    assert_eq!(
        history_len(cx, &page),
        before_open + 1,
        "Run → Changes is one history step"
    );
    wait_for_bounds(cx, "flow-diff-patch");
    assert_eq!(screen_of(cx, &page), Some(Screen::Changes));
    let key = page.read_with(cx, |page, _| {
        page.selected_run_for_probe()
            .cloned()
            .expect("a run is open")
    });
    assert_eq!(
        page.read_with(cx, |page, _| {
            page.view_state_for_probe().selected_task(&key)
        }),
        Some(1),
        "the file's task is selected in Changes"
    );
    let changes = page.read_with(cx, |page, _| page.screens_for_probe().changes_for_probe());
    assert_eq!(
        changes.read_with(cx, |screen, _| {
            screen.selected_file_for_probe().map(str::to_owned)
        }),
        Some("src/lib.rs".to_owned()),
        "the clicked file is selected in Changes"
    );
    click(cx, "flow-back");
    wait_for_bounds(cx, "flow-record-file-src-lib-rs-body");
    assert_eq!(history_len(cx, &page), before_open);

    // Selecting task 02 swaps in only task 02's files.
    click(cx, "flow-record-task-02");
    wait_for_bounds(cx, "flow-record-file-src-other-rs");
    assert!(cx.debug_bounds("flow-record-file-src-lib-rs").is_none());
    assert!(
        cx.debug_bounds("flow-record-file-src-other-rs-body")
            .is_none()
    );

    // Back restores task 01 with its expanded file; Back again collapses it.
    click(cx, "flow-back");
    wait_for_bounds(cx, "flow-record-file-src-lib-rs-body");
    assert_eq!(history_len(cx, &page), base + 1);
    click(cx, "flow-back");
    assert_eq!(history_len(cx, &page), base);
    assert!(
        cx.debug_bounds("flow-record-file-src-lib-rs-body")
            .is_none()
    );
    assert!(!file_expanded(cx, &page, "src/lib.rs"));

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn artifacts_expand_inline_scope_to_the_task_and_open_in_documents(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("artifacts");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = init_repo(&home, "repo-a");
    seed_spec(&repo, "run-artifacts", "Artifacts run", "Body.");
    seed_workflow(
        &repo,
        "run-artifacts",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\n\
         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n",
    );
    seed_task(
        &repo,
        "run-artifacts",
        1,
        "First task",
        "Build the first thing.",
        "ready-for-agent",
        None,
    );
    seed_task(
        &repo,
        "run-artifacts",
        2,
        "Second task",
        "Build the second thing.",
        "ready-for-agent",
        None,
    );
    seed_run(
        &repo,
        "run-artifacts",
        "running",
        "code@02",
        None,
        &[
            ("analyze", "-", 1, "done", "2026-11-21T12:00:00Z"),
            ("code", "01", 1, "done", "2026-11-21T12:02:00Z"),
            ("code", "02", 1, "running", "2026-11-21T12:05:00Z"),
        ],
    );
    seed_session(
        &repo,
        "run-artifacts",
        "analyze.md",
        "analyze",
        None,
        1,
        "done",
        "2026-11-21T12:01:00Z",
        "The analyze transcript.",
    );
    seed_session(
        &repo,
        "run-artifacts",
        "code-task-01.md",
        "code",
        Some(1),
        1,
        "done",
        "2026-11-21T12:03:00Z",
        "Task one transcript sentinel.",
    );
    seed_session(
        &repo,
        "run-artifacts",
        "code-task-02.md",
        "code",
        Some(2),
        1,
        "running",
        "2026-11-21T12:06:00Z",
        "Task two transcript sentinel.",
    );
    seed_repair(
        &repo,
        "run-artifacts",
        1,
        "code",
        Some(1),
        1,
        3,
        "blocked",
        "2026-11-21T12:04:00Z",
        "Task one repair record.",
    );
    seed_repair(
        &repo,
        "run-artifacts",
        2,
        "code",
        Some(2),
        1,
        3,
        "blocked",
        "2026-11-21T12:07:00Z",
        "Task two repair record.",
    );
    commit_all(&repo, "seed the artifacts run");

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-artifacts");
    wait_for_bounds(cx, "flow-record-artifact-sessions-code-task-02-md");
    wait_for_bounds(cx, "flow-record-artifact-repairs-02-md");
    assert!(
        cx.debug_bounds("flow-record-artifact-issues-02-task-md")
            .is_some()
    );
    for other in [
        "flow-record-artifact-sessions-code-task-01-md",
        "flow-record-artifact-sessions-analyze-md",
        "flow-record-artifact-repairs-01-md",
        "flow-record-artifact-issues-01-task-md",
    ] {
        assert!(
            cx.debug_bounds(other).is_none(),
            "another step/task's artifact {other} never appears in this record"
        );
    }
    assert!(has_label(cx, "Artifact sessions/code-task-02.md"));

    // Expanding an artifact grows the real session inline without navigating.
    let base = history_len(cx, &page);
    click(cx, "flow-record-artifact-sessions-code-task-02-md");
    assert_eq!(history_len(cx, &page), base, "expanding is not navigation");
    assert!(
        cx.debug_bounds("flow-record-artifact-body-sessions-code-task-02-md")
            .is_some()
    );
    assert!(
        cx.debug_bounds("flow-record-artifact-markdown-sessions-code-task-02-md")
            .is_some(),
        "the session renders through the shared markdown reader"
    );

    // Open in Documents switches to the real file and pushes one history step.
    click(cx, "flow-record-artifact-open-sessions-code-task-02-md");
    wait_for(cx, "the Documents tab to reveal the session", |cx| {
        active_document(cx, &page) == Some("sessions/code-task-02.md".to_owned())
    });
    assert_eq!(screen_of(cx, &page), Some(Screen::Documents));
    assert_eq!(history_len(cx, &page), base + 1);

    click(cx, "flow-back");
    settle(cx);
    assert_eq!(screen_of(cx, &page), Some(Screen::Run));
    assert!(has_label(cx, "Task 02 · Second task"));
    assert!(
        cx.debug_bounds("flow-record-artifact-body-sessions-code-task-02-md")
            .is_some(),
        "Back restores the expanded record state"
    );

    // Selecting task 01 swaps the artifacts, never mixing tasks.
    click(cx, "flow-record-task-01");
    wait_for_bounds(cx, "flow-record-artifact-sessions-code-task-01-md");
    wait_for_bounds(cx, "flow-record-artifact-repairs-01-md");
    assert!(
        cx.debug_bounds("flow-record-artifact-sessions-code-task-02-md")
            .is_none()
    );
    assert!(
        cx.debug_bounds("flow-record-artifact-repairs-02-md")
            .is_none()
    );

    // Selecting another step shows that step's own artifact set.
    reveal_rail_step(cx, "plan", "analyze");
    click(cx, "flow-rail-step-analyze");
    wait_for_bounds(cx, "flow-record-artifact-sessions-analyze-md");
    assert!(
        cx.debug_bounds("flow-record-artifact-sessions-code-task-01-md")
            .is_none()
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn gate_attempts_and_log_show_only_the_selected_task_and_the_real_budget(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("gate");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = init_repo(&home, "repo-a");
    seed_spec(&repo, "run-gate", "Gate run", "Body.");
    seed_workflow(
        &repo,
        "run-gate",
        "[[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n\n\
         [[step]]\nid = \"test\"\nkind = \"gate\"\ncommand = \"cargo test --locked\"\n\
         per_task = true\ndepends_on = [\"code\"]\n\n\
         [[step]]\nid = \"docs\"\nkind = \"gate\"\ncommand = \"cargo doc\"\n\
         depends_on = [\"test\"]\n",
    );
    seed_task(
        &repo,
        "run-gate",
        1,
        "First task",
        "Build the first thing.",
        "ready-for-agent",
        None,
    );
    seed_task(
        &repo,
        "run-gate",
        2,
        "Second task",
        "Build the second thing.",
        "ready-for-agent",
        None,
    );
    seed_run(
        &repo,
        "run-gate",
        "blocked",
        "test@02",
        Some(3),
        &[
            ("code", "01", 1, "done", "2026-11-21T12:00:00Z"),
            ("code", "02", 1, "done", "2026-11-21T12:01:00Z"),
            ("test", "01", 1, "passed", "2026-11-21T12:02:00Z"),
            ("test", "02", 1, "gate-failed", "2026-11-21T12:04:00Z"),
            ("test", "02", 2, "gate-failed", "2026-11-21T12:06:00Z"),
        ],
    );
    seed_repair(
        &repo,
        "run-gate",
        1,
        "test",
        Some(2),
        1,
        3,
        "failed",
        "2026-11-21T12:04:00Z",
        "the gate exited 101: test failed on task two",
    );
    seed_repair(
        &repo,
        "run-gate",
        2,
        "test",
        Some(2),
        2,
        3,
        "failed",
        "2026-11-21T12:06:00Z",
        "the gate exited 101: still failing on task two",
    );
    StepEvidence {
        step: "test".to_owned(),
        task: Some(2),
        kind: "gate".to_owned(),
        attempt: 2,
        round: None,
        outcome: "failed".to_owned(),
        started: "2026-11-21T12:04:00Z".to_owned(),
        finished: "2026-11-21T12:06:00Z".to_owned(),
        duration_ms: 120_000,
        waited_ms: None,
        command: Some("cargo test --locked".to_owned()),
        exit_code: Some(101),
        session: None,
        agent: None,
        agent_requested: None,
        agent_fallback: None,
        commit: None,
        output: Some("test failed on task two\nsecond line".to_owned()),
        full_log: None,
        output_truncated: false,
        progress_status: None,
        progress_at: None,
    }
    .write(&issue_dir(&repo, "run-gate"))
    .expect("gate evidence");
    commit_all(&repo, "seed the gate run");

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_card_from_end(cx, &page, 0);
    click(cx, "flow-rail-step-test");

    assert!(cx.debug_bounds("flow-record-gate").is_some());
    assert!(cx.debug_bounds("flow-record-gate-output").is_some());
    assert!(
        any_label_contains(cx, "OUTPUT · last 20 lines · exit code 101"),
        "the recorded output names the exit code: {:?}",
        labels(cx)
    );
    assert!(
        any_label_contains(cx, "Gate output: test failed on task two"),
        "the recorded 20-line tail is shown: {:?}",
        labels(cx)
    );
    assert!(cx.debug_bounds("flow-record-attempts").is_some());
    assert!(cx.debug_bounds("flow-record-log").is_some());
    assert_cx_label(cx, "Command: cargo test --locked");
    assert_cx_label(cx, "Task 02 · gate-failed");
    assert!(
        any_label_contains(cx, "Attempt 2 of 3 · gate-failed · 2026-11-21T12:06:00Z"),
        "the gate's real attempt facts are shown: {:?}",
        labels(cx)
    );
    assert!(
        any_label_contains(
            cx,
            "test attempt 2: the gate exited 101: still failing on task two"
        ),
        "the gate's real failure line is shown: {:?}",
        labels(cx)
    );
    assert!(
        any_label_contains(
            cx,
            "attempt 2: the gate exited 101: still failing on task two"
        ),
        "What happened quotes the same repair"
    );
    assert_cx_label(cx, "Attempt budget: 3");
    assert!(has_label(
        cx,
        "Attempt 1 of 3 · gate-failed · 2026-11-21T12:04:00Z"
    ));
    assert!(any_label_contains(
        cx,
        "the gate exited 101: test failed on task two"
    ));
    assert!(has_label(
        cx,
        "task 02 · attempt 1 · gate-failed · 2026-11-21T12:04:00Z"
    ));
    assert!(has_label(
        cx,
        "task 02 · attempt 2 · gate-failed · 2026-11-21T12:06:00Z"
    ));
    let shown = labels(cx);
    assert!(
        !shown
            .iter()
            .any(|label| label.contains("task 01 · attempt 1 · passed")),
        "task 01's log line is not in task 02's record: {shown:?}"
    );
    assert!(
        !shown.iter().any(|label| label.contains("passed")),
        "task 01's passing attempt is not in task 02's record: {shown:?}"
    );
    assert!(
        !shown
            .iter()
            .any(|label| label.to_ascii_lowercase().contains("timeout")),
        "no fixed timeout is shown for a gate that declares none: {shown:?}"
    );

    // Gate < Artifacts < Attempts < Log; Changed files is omitted (no branch
    // files) and Primary document is omitted (a gate writes no document).
    wait_for_bounds(cx, "flow-record-artifacts");
    assert!(cx.debug_bounds("flow-record-changed-files").is_none());
    assert!(cx.debug_bounds("flow-record-primary").is_none());
    let gate = bounds(cx, "flow-record-gate");
    let artifacts = bounds(cx, "flow-record-artifacts");
    let attempts = bounds(cx, "flow-record-attempts");
    let log = bounds(cx, "flow-record-log");
    assert!(gate.origin.y < artifacts.origin.y);
    assert!(artifacts.origin.y < attempts.origin.y);
    assert!(attempts.origin.y < log.origin.y);

    // Task 01 shows only its own passing attempt and log.
    click(cx, "flow-record-task-01");
    assert_cx_label(cx, "Task 01 · passed");
    assert!(
        cx.debug_bounds("flow-record-gate-no-output").is_some(),
        "a gate without evidence says so instead of showing generic prose"
    );
    assert!(
        has_label(cx, "duration not recorded"),
        "a step without recorded evidence names the missing duration: {:?}",
        labels(cx)
    );
    assert!(has_label(
        cx,
        "task 01 · attempt 1 · passed · 2026-11-21T12:02:00Z"
    ));
    wait_for_bounds(cx, "flow-record-artifact-issues-01-task-md");
    assert!(
        cx.debug_bounds("flow-record-artifact-repairs-02-md")
            .is_none(),
        "task 02's repair is not in task 01's artifacts"
    );
    assert!(
        cx.debug_bounds("flow-record-attempt-1").is_none(),
        "task 02's second attempt is not in task 01's attempts"
    );
    assert!(
        cx.debug_bounds("flow-record-gate-failure").is_none(),
        "task 02's failure line is not in task 01's gate section"
    );
    let shown = labels(cx);
    assert!(
        !shown
            .iter()
            .any(|label| label.contains("task 02 · attempt")),
        "task 02's log rows are not in task 01's record: {shown:?}"
    );

    cleanup(home);
}

fn assert_cx_label(cx: &mut VisualTestContext, label: &str) {
    assert!(
        has_label(cx, label),
        "missing label {label:?}: {:?}",
        labels(cx)
    );
}

#[gpui_kit::gpui::test]
fn custom_step_ids_render_generically_and_empty_sections_are_omitted(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("custom");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = init_repo(&home, "repo-a");
    seed_spec(&repo, "run-custom", "Custom run", "Body.");
    seed_doc(
        &repo,
        "run-custom",
        "dossier.md",
        "# Dossier\n\nA real gathered dossier.\n",
    );
    seed_workflow(
        &repo,
        "run-custom",
        "[[step]]\nid = \"gather\"\nkind = \"harness\"\nskill = \"analyze\"\n\
         produces = \"dossier.md\"\n\n\
         [[step]]\nid = \"quality-check\"\nkind = \"gate\"\ncommand = \"python3 scripts/check.py\"\n\
         per_task = true\n\n\
         [[step]]\nid = \"ship-it\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n\n\
         [[step]]\nid = \"idle-step\"\nkind = \"harness\"\nskill = \"code\"\n\
         depends_on = [\"ship-it\"]\n",
    );
    seed_task(
        &repo,
        "run-custom",
        1,
        "First custom task",
        "Ship the first custom thing.",
        "ready-for-agent",
        None,
    );
    seed_task(
        &repo,
        "run-custom",
        2,
        "Second custom task",
        "Ship the second custom thing.",
        "ready-for-agent",
        None,
    );
    seed_run(
        &repo,
        "run-custom",
        "running",
        "quality-check@02",
        None,
        &[
            ("gather", "-", 1, "done", "2026-11-21T12:00:00Z"),
            ("quality-check", "01", 1, "passed", "2026-11-21T12:02:00Z"),
            (
                "quality-check",
                "02",
                1,
                "gate-failed",
                "2026-11-21T12:04:00Z",
            ),
        ],
    );
    commit_all(&repo, "seed the custom run");

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-custom");
    assert!(cx.debug_bounds("flow-rail-step-quality-check").is_some());
    assert!(
        cx.debug_bounds("flow-selected-step-quality-check")
            .is_some()
    );
    assert_cx_label(cx, "Kind: gate");
    assert_cx_label(cx, "Task scope: per task");
    assert_cx_label(cx, "pinned revision 7");
    assert_cx_label(cx, "Command: python3 scripts/check.py");
    assert_cx_label(cx, "Task 02 · gate-failed");
    assert_cx_label(cx, "Selected step quality-check: gate-failed");
    let shown = labels(cx);
    for fixture in [
        "analyze",
        "approve-plan",
        "review",
        "14-step",
        "attempt 3 of 3",
    ] {
        assert!(
            !shown.iter().any(|label| label.contains(fixture)),
            "custom step ids render no fixture {fixture:?}: {shown:?}"
        );
    }
    for old in [
        "flow-tasks",
        "flow-run-attempts",
        "flow-run-engine-log",
        "flow-run-sessions",
        "flow-run-session-0",
        "flow-run-matrix-head",
    ] {
        assert!(
            cx.debug_bounds(old).is_none(),
            "old global card {old} is gone"
        );
    }

    // A custom harness step with a declared real document shows it as primary.
    reveal_rail_step(cx, "plan", "gather");
    click(cx, "flow-rail-step-gather");
    wait_for_bounds(cx, "flow-record-primary-dossier-md");
    assert_eq!(
        role_of(cx, "Primary document dossier.md"),
        Some(Role::Heading)
    );
    assert!(
        cx.debug_bounds("flow-record-primary-dossier-md-body")
            .is_some()
    );

    // A step with no real data has only What happened; every empty section is
    // omitted.
    click(cx, "flow-rail-step-idle-step");
    settle(cx);
    assert!(cx.debug_bounds("flow-record-what-happened").is_some());
    for empty in [
        "flow-record-primary",
        "flow-record-gate",
        "flow-record-changed-files",
        "flow-record-run-artifacts",
        "flow-record-artifacts",
        "flow-record-attempts",
        "flow-record-log",
    ] {
        assert!(
            cx.debug_bounds(empty).is_none(),
            "empty section {empty} is omitted"
        );
    }
    assert_cx_label(cx, "Kind: harness");
    assert!(
        !has_label(cx, "Task scope: once per run"),
        "a once-per-run step carries no redundant scope word"
    );
    assert!(has_label(cx, "Selected step idle-step: waits for ship-it"));

    cleanup(home);
}

/// The live engine log lines are scoped to the selected step and task: a
/// per-task line for another task (or a run-global line) is never shown in the
/// selected task's Log.
struct ScopedLogDriver {
    context: DriverContext,
}

impl Driver for ScopedLogDriver {
    fn run(&mut self) -> warp_flow_core::Result<RunStatus> {
        let issue = self.context.issue.clone();
        let _ = fs::write(
            issue.join("run.md"),
            "---\nissue: demo\nworkflow: implement\nrevision: 7\nrunning: code@01\n\
             status: running\n---\n\n# Run\n\n## Log\n\n| Step | Task | Attempt | Outcome | At |\n\
             | --- | --- | --- | --- | --- |\n\
             | code | 01 | 1 | running | 2026-11-21T12:00:00Z |\n\
             | code | 02 | 1 | waiting | 2026-11-21T12:01:00Z |\n",
        );
        self.context.log.push("analyze attempt 1: done");
        self.context.log.push("code/01 attempt 1: running");
        self.context.log.push("code/02 attempt 1: waiting");
        self.context.log.push("run blocked");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match self.context.control.check() {
                Signal::Pause => {
                    let _ = fs::write(
                        issue.join("run.md"),
                        "---\nissue: demo\nworkflow: implement\nrevision: 7\nrunning: code@01\n\
                         status: paused\n---\n\n# Run\n",
                    );
                    return Ok(RunStatus::Paused);
                }
                Signal::Abandon => {
                    let _ = fs::write(
                        issue.join("run.md"),
                        "---\nissue: demo\nworkflow: implement\nrevision: 7\nrunning: code@01\n\
                         status: abandoned\n---\n\n# Run\n",
                    );
                    return Ok(RunStatus::Abandoned);
                }
                Signal::Continue => {}
            }
            if Instant::now() >= deadline {
                return Ok(RunStatus::Done);
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}

fn pump_until_phase(
    cx: &mut VisualTestContext,
    page: &gpui::Entity<FlowApp>,
    issue: &Path,
    what: &str,
    ready: impl Fn(Phase) -> bool,
) -> Phase {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        cx.executor().advance_clock(host::POLL_INTERVAL);
        settle(cx);
        let phase = page.read_with(cx, |page, _| {
            page.host_snapshot_for_probe()
                .run(issue)
                .map(|run| run.phase)
        });
        if let Some(phase) = phase
            && ready(phase)
        {
            return phase;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

fn stop_host(cx: &mut VisualTestContext, page: &gpui::Entity<FlowApp>) {
    page.read_with(cx, |page, _| {
        page.host_for_probe()
            .shutdown_within(Duration::from_millis(500));
    });
    settle(cx);
}

#[gpui_kit::gpui::test]
fn live_log_lines_are_scoped_to_the_selected_step_and_task(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("live-log");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = init_repo(&home, "repo-a");
    seed_spec(&repo, "demo", "Live log run", "Body.");
    seed_workflow(
        &repo,
        "demo",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\n\
         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n",
    );
    seed_task(
        &repo,
        "demo",
        1,
        "First task",
        "Build the first thing.",
        "ready-for-agent",
        None,
    );
    seed_task(
        &repo,
        "demo",
        2,
        "Second task",
        "Build the second thing.",
        "ready-for-agent",
        None,
    );
    commit_all(&repo, "seed the live log run");

    let host = Arc::new(Host::with_factory(|context| {
        Ok(Box::new(ScopedLogDriver { context }) as Box<dyn Driver + Send>)
    }));
    let (handle, page) = open_app_with_host(cx, vec![repo], host);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-demo");
    click(cx, "flow-run-start");
    pump_until_phase(
        cx,
        &page,
        &issue_dir(&home.join("repo-a"), "demo"),
        "the run to drive",
        Phase::is_driving,
    );

    // Let the file scan pick up the run.md the driver wrote and the host poll
    // pick up its log lines.
    for _ in 0..10 {
        cx.executor()
            .advance_clock(store::POLL_INTERVAL + Duration::from_millis(1));
        cx.executor()
            .advance_clock(host::POLL_INTERVAL + Duration::from_millis(1));
        settle(cx);
        if cx.debug_bounds("flow-record-log-live-0").is_some() {
            break;
        }
    }
    wait_for_bounds(cx, "flow-record-log-live-0");
    assert!(
        any_label_contains(cx, "code/01 attempt 1: running"),
        "the selected task's live line is shown: {:?}",
        labels(cx)
    );
    assert!(has_label(
        cx,
        "task 01 · attempt 1 · running · 2026-11-21T12:00:00Z"
    ));
    let shown = labels(cx);
    assert!(
        !shown
            .iter()
            .any(|label| label.contains("code/02 attempt 1: waiting")),
        "another task's live line is never shown: {shown:?}"
    );
    assert!(
        !shown
            .iter()
            .any(|label| label.contains("analyze attempt 1: done")),
        "another step's live line is never shown: {shown:?}"
    );
    assert!(
        !shown.iter().any(|label| label == "run blocked"),
        "a run-global line is not attributed to this step/task: {shown:?}"
    );
    assert!(
        !shown
            .iter()
            .any(|label| label.contains("task 02 · attempt")),
        "another task's durable row is never shown: {shown:?}"
    );

    // Selecting task 02 switches the scoped live line with it.
    click(cx, "flow-record-task-02");
    wait_for(cx, "task 02's live line", |cx| {
        any_label_contains(cx, "code/02 attempt 1: waiting")
    });
    let shown = labels(cx);
    assert!(
        !shown
            .iter()
            .any(|label| label.contains("code/01 attempt 1: running")),
        "task 01's live line leaves with the selection: {shown:?}"
    );
    assert!(has_label(
        cx,
        "task 02 · attempt 1 · waiting · 2026-11-21T12:01:00Z"
    ));

    stop_host(cx, &page);
    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_merged_run_shows_gate_output_evidence_and_opens_the_diff_in_changes(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("end-to-end");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = init_repo(&home, "repo-a");
    seed_spec(&repo, "run-evidence", "Merged evidence run", "Body.");
    seed_workflow(
        &repo,
        "run-evidence",
        "[[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n\n\
         [[step]]\nid = \"test\"\nkind = \"gate\"\ncommand = \"cargo test --locked\"\n\
         per_task = true\ndepends_on = [\"code\"]\n",
    );
    seed_task(
        &repo,
        "run-evidence",
        1,
        "First task",
        "Build the first thing.",
        "ready-for-agent",
        Some("agent/01-first"),
    );
    seed_run(
        &repo,
        "run-evidence",
        "done",
        "test@01",
        None,
        &[
            ("code", "01", 1, "done", "2026-11-21T12:02:00Z"),
            ("test", "01", 1, "passed", "2026-11-21T12:04:00Z"),
        ],
    );
    write(&repo.join("src/lib.rs"), "alpha\ngamma\n");
    commit_all(&repo, "seed the evidence run");
    let base = git_output(&repo, &["rev-parse", "main"]).trim().to_owned();
    run_git(&repo, &["checkout", "-b", "agent/01-first"]);
    write(&repo.join("src/lib.rs"), "alpha\nbeta\n");
    commit_all(&repo, "task 01 work");
    run_git(&repo, &["checkout", "main"]);
    run_git(
        &repo,
        &[
            "merge",
            "--no-ff",
            "--quiet",
            "-m",
            "flow: merge task 01 (agent/01-first)",
            "agent/01-first",
        ],
    );
    let merged = git_output(&repo, &["rev-parse", "main"]).trim().to_owned();
    run_git(&repo, &["branch", "-d", "agent/01-first"]);
    let issue = repo.join(".scratch/run-evidence");
    let mut opened = Issue::open(&issue).expect("issue opens");
    opened.set_base(1, &base).expect("base recorded");
    opened.set_merged(1, &merged).expect("merge recorded");
    opened
        .set_status(1, Status::Resolved)
        .expect("task resolved");
    for evidence in [
        StepEvidence {
            step: "code".to_owned(),
            task: Some(1),
            kind: "harness".to_owned(),
            attempt: 1,
            round: None,
            outcome: "done".to_owned(),
            started: "2026-11-21T12:02:00Z".to_owned(),
            finished: "2026-11-21T12:04:10Z".to_owned(),
            duration_ms: 120_000,
            waited_ms: None,
            command: None,
            exit_code: None,
            session: Some("ses_code".to_owned()),
            agent: None,
            agent_requested: None,
            agent_fallback: None,
            commit: None,
            output: None,
            full_log: None,
            output_truncated: false,
            progress_status: None,
            progress_at: None,
        },
        StepEvidence {
            step: "test".to_owned(),
            task: Some(1),
            kind: "gate".to_owned(),
            attempt: 1,
            round: None,
            outcome: "passed".to_owned(),
            started: "2026-11-21T12:04:10Z".to_owned(),
            finished: "2026-11-21T12:04:40Z".to_owned(),
            duration_ms: 30_000,
            waited_ms: None,
            command: Some("cargo test --locked".to_owned()),
            exit_code: Some(0),
            session: None,
            agent: None,
            agent_requested: None,
            agent_fallback: None,
            commit: None,
            output: Some("all tests passed".to_owned()),
            full_log: None,
            output_truncated: false,
            progress_status: None,
            progress_at: None,
        },
    ] {
        evidence.write(&issue).expect("step evidence");
    }

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_card_from_end(cx, &page, 0);
    reveal_rail_step(cx, "build", "code");
    click(cx, "flow-rail-step-code");
    wait_for_bounds(cx, "flow-record-changed-files");
    assert!(
        cx.debug_bounds("flow-record-file-src-lib-rs").is_some(),
        "the merged task's file list survives cleanup"
    );
    assert!(
        has_label(cx, "duration 2m 00s"),
        "the code step's recorded duration is in its header: {:?}",
        labels(cx)
    );
    assert!(
        has_label(cx, "code duration: 2m 00s"),
        "the rail reads the same recorded evidence: {:?}",
        labels(cx)
    );

    click(cx, "flow-record-file-open-src-lib-rs");
    wait_for_bounds(cx, "flow-diff-patch");
    assert_eq!(screen_of(cx, &page), Some(Screen::Changes));
    let changes = page.read_with(cx, |page, _| page.screens_for_probe().changes_for_probe());
    let diff = changes
        .read_with(cx, |screen, _| screen.diff_for_probe().cloned())
        .expect("the merged task's diff loaded");
    assert!(
        diff.diff_available,
        "the recorded references resolve the diff"
    );
    assert!(!diff.exists, "the cleanup deleted the branch ref");
    assert_eq!(diff.files.len(), 1);
    assert_eq!(diff.files[0].path, "src/lib.rs");
    assert!(diff.patch.contains("+beta"), "{}", diff.patch);

    click(cx, "flow-back");
    wait_for_bounds(cx, "flow-record-changed-files");
    reveal_rail_step(cx, "verify", "test");
    click(cx, "flow-rail-step-test");
    wait_for_bounds(cx, "flow-record-gate-output");
    assert!(
        cx.debug_bounds("flow-record-changed-files").is_none(),
        "a gate step renders its own command and output, never the task's file list"
    );
    assert!(
        cx.debug_bounds("flow-record-file-src-lib-rs").is_none(),
        "the gate's record has no per-file row"
    );
    assert!(
        cx.debug_bounds("flow-record-run-artifacts").is_none(),
        "a task branch with no .scratch/ bookkeeping omits Run artifacts"
    );
    assert!(
        has_label(cx, "Gate output: all tests passed"),
        "the passing gate's recorded output is visible: {:?}",
        labels(cx)
    );
    assert!(
        any_label_contains(cx, "OUTPUT · last 20 lines · exit code 0"),
        "the output block names the exit code: {:?}",
        labels(cx)
    );
    assert!(
        has_label(cx, "duration 30s"),
        "the gate step's recorded duration is in its header: {:?}",
        labels(cx)
    );
    assert!(
        has_label(cx, "test duration: 30s"),
        "the rail names the gate's recorded duration: {:?}",
        labels(cx)
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_fallback_agent_attempt_keeps_a_warning_on_the_run(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("agent-fallback");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_two_task_repo(&home);
    let issue = issue_dir(&repo, "run-record");
    let requested = "warp-flow-repo-a-run-record-abcdef";
    StepEvidence {
        step: "code".to_owned(),
        task: Some(1),
        kind: "harness".to_owned(),
        attempt: 1,
        round: None,
        outcome: "done".to_owned(),
        started: "2026-11-21T12:02:00Z".to_owned(),
        finished: "2026-11-21T12:04:00Z".to_owned(),
        duration_ms: 120_000,
        waited_ms: None,
        command: None,
        exit_code: None,
        session: Some("ses_code".to_owned()),
        agent: None,
        agent_requested: Some(requested.to_owned()),
        agent_fallback: Some("not-installed".to_owned()),
        commit: None,
        output: None,
        full_log: None,
        output_truncated: false,
        progress_status: None,
        progress_at: None,
    }
    .write(&issue)
    .expect("fallback evidence");
    commit_all(&repo, "record the agent fallback");

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-record");
    wait_for_bounds(cx, "flow-run-agent-fallback");

    let _ = std::fs::remove_dir_all(&home);
}

/// A driver that records a running run and blocks until the probe releases it,
/// so the live progress line can be read while a worker really drives.
struct LiveProgressDriver {
    context: DriverContext,
    release: Arc<AtomicBool>,
}

impl Driver for LiveProgressDriver {
    fn run(&mut self) -> warp_flow_core::Result<RunStatus> {
        let issue = self.context.issue.clone();
        let _ = fs::write(
            issue.join("run.md"),
            "---\nissue: demo\nworkflow: implement\nrevision: 7\nmax_attempts: 5\n\
             running: code@01\nstatus: running\nstarted: 2026-11-21T11:00:00Z\n\
             updated: 2026-11-21T12:10:00Z\n---\n\n# Run: implement\n\n## Log\n\n\
             | Step | Task | Attempt | Outcome | At |\n| --- | --- | --- | --- | --- |\n",
        );
        let deadline = Instant::now() + Duration::from_secs(8);
        while !self.release.load(Ordering::SeqCst) && Instant::now() < deadline {
            match self.context.control.check() {
                Signal::Pause => return Ok(RunStatus::Paused),
                Signal::Abandon => return Ok(RunStatus::Abandoned),
                Signal::Continue => {}
            }
            thread::sleep(Duration::from_millis(5));
        }
        Ok(RunStatus::Paused)
    }
}

#[gpui_kit::gpui::test]
fn live_progress_shows_start_elapsed_session_state_and_the_budget(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("live-progress");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = init_repo(&home, "repo-a");
    seed_spec(&repo, "demo", "Live progress run", "Body.");
    seed_workflow(
        &repo,
        "demo",
        "[[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n",
    );
    seed_task(
        &repo,
        "demo",
        1,
        "First task",
        "Build it.",
        "ready-for-agent",
        None,
    );
    let started =
        warp_flow_core::run::timestamp(std::time::SystemTime::now() - Duration::from_secs(65));
    let observed =
        warp_flow_core::run::timestamp(std::time::SystemTime::now() - Duration::from_secs(5));
    StepEvidence {
        step: "code".to_owned(),
        task: Some(1),
        kind: "harness".to_owned(),
        attempt: 1,
        round: Some(1),
        outcome: "running".to_owned(),
        started,
        finished: String::new(),
        session: Some("ses_live".to_owned()),
        progress_status: Some("busy".to_owned()),
        progress_at: Some(observed),
        ..StepEvidence::default()
    }
    .write_running(&issue_dir(&repo, "demo"))
    .expect("running evidence");
    commit_all(&repo, "seed live progress");

    let release = Arc::new(AtomicBool::new(false));
    let factory_release = Arc::clone(&release);
    let host = Arc::new(Host::with_factory(move |context| {
        Ok(Box::new(LiveProgressDriver {
            context,
            release: Arc::clone(&factory_release),
        }) as Box<dyn Driver + Send>)
    }));
    let (handle, page) = open_app_with_host(cx, vec![repo], host);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-demo");
    click(cx, "flow-run-start");
    pump_until_phase(
        cx,
        &page,
        &issue_dir(&home.join("repo-a"), "demo"),
        "the run to drive",
        Phase::is_driving,
    );

    // Let the file scan pick up the run.md the driver wrote.
    for _ in 0..15 {
        cx.executor()
            .advance_clock(store::POLL_INTERVAL + Duration::from_millis(1));
        cx.executor()
            .advance_clock(host::POLL_INTERVAL + Duration::from_millis(1));
        settle(cx);
        if any_label_contains(cx, "Started ") && any_label_contains(cx, "elapsed ") {
            break;
        }
    }
    wait_for_bounds(cx, "flow-run-live");
    assert!(cx.debug_bounds("flow-run-focus-spinner").is_some());
    for needle in [
        "Started ",
        "elapsed ",
        "session ses_live",
        "busy",
        "last seen ",
    ] {
        assert!(
            any_label_contains(cx, needle),
            "live progress names {needle:?}: {:?}",
            labels(cx)
        );
    }
    assert!(
        !labels(cx)
            .iter()
            .any(|label| label.contains("no live worker drives it")),
        "a driven attempt is never called stale: {:?}",
        labels(cx)
    );
    assert!(cx.debug_bounds("flow-run-budget").is_some());
    assert!(any_label_contains(cx, "Attempt budget: 5"));

    release.store(true, Ordering::SeqCst);
    stop_host(cx, &page);
    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_gate_section_opens_and_copies_the_full_log_with_the_tail_fallback(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("gate-full-log");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = init_repo(&home, "repo-a");
    seed_spec(&repo, "run-gate", "Gate run", "Body.");
    seed_workflow(
        &repo,
        "run-gate",
        "[[step]]\nid = \"test\"\nkind = \"gate\"\ncommand = \"cargo test --locked\"\n\
         per_task = true\n",
    );
    seed_task(
        &repo,
        "run-gate",
        2,
        "Second task",
        "Build the second thing.",
        "ready-for-agent",
        None,
    );
    seed_run(
        &repo,
        "run-gate",
        "blocked",
        "test@02",
        Some(3),
        &[("test", "02", 1, "failed", "2026-11-21T12:04:00Z")],
    );
    seed_repair(
        &repo,
        "run-gate",
        1,
        "test",
        Some(2),
        1,
        3,
        "failed",
        "2026-11-21T12:04:00Z",
        "the gate exited 101: test failed on task two",
    );
    let dir = issue_dir(&repo, "run-gate");
    let full: String = (1..=40)
        .map(|line| format!("full log line {line}\n"))
        .collect();
    write(&dir.join("attempts/test-task-02-a1-gate.log"), &full);
    StepEvidence {
        step: "test".to_owned(),
        task: Some(2),
        kind: "gate".to_owned(),
        attempt: 1,
        round: Some(1),
        outcome: "failed".to_owned(),
        started: "2026-11-21T12:02:00Z".to_owned(),
        finished: "2026-11-21T12:04:00Z".to_owned(),
        duration_ms: 120_000,
        command: Some("cargo test --locked".to_owned()),
        exit_code: Some(101),
        output: Some("full log line 21\nfull log line 22".to_owned()),
        full_log: Some("attempts/test-task-02-a1-gate.log".to_owned()),
        ..StepEvidence::default()
    }
    .write_attempt(&dir, 1)
    .expect("gate evidence");
    commit_all(&repo, "seed the gate run with a full log");

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_card_from_end(cx, &page, 0);
    click(cx, "flow-rail-step-test");
    wait_for_bounds(cx, "flow-record-gate-full");

    // The 20-line tail stays the body's preview and the old fallback.
    assert!(cx.debug_bounds("flow-record-gate-output").is_some());
    assert!(any_label_contains(
        cx,
        "OUTPUT · last 20 lines · exit code 101"
    ));
    assert!(
        any_label_contains(
            cx,
            "FULL LOG · attempts/test-task-02-a1-gate.log · 40 lines"
        ),
        "the Gate section names the full log artifact and its size: {:?}",
        labels(cx)
    );
    assert!(
        cx.debug_bounds("flow-record-gate-full-text").is_none(),
        "the full log is collapsed until opened"
    );

    // Open log shows the full bounded, redacted artifact, not the 20-line tail.
    click(cx, "flow-record-gate-open-log");
    wait_for_bounds(cx, "flow-record-gate-full-text");
    assert!(
        any_label_contains(cx, "Full gate log: full log line 1"),
        "opening the log shows the beginning the tail dropped: {:?}",
        labels(cx)
    );
    assert!(any_label_contains(cx, "full log line 40"));

    // Copy log puts the whole recorded artifact on the clipboard.
    click(cx, "flow-record-gate-copy-log");
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some(full.clone()),
        "Copy log copies the full artifact text"
    );

    // Hide log collapses it again; the tail preview stays.
    click(cx, "flow-record-gate-open-log");
    settle(cx);
    assert!(cx.debug_bounds("flow-record-gate-full-text").is_none());
    assert!(cx.debug_bounds("flow-record-gate-output").is_some());

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn an_old_gate_record_keeps_the_twenty_line_tail_and_says_no_full_log_exists(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("gate-old-record");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = init_repo(&home, "repo-a");
    seed_spec(&repo, "run-old-gate", "Old gate run", "Body.");
    seed_workflow(
        &repo,
        "run-old-gate",
        "[[step]]\nid = \"docs\"\nkind = \"gate\"\ncommand = \"cargo doc\"\n",
    );
    seed_run(
        &repo,
        "run-old-gate",
        "blocked",
        "docs",
        None,
        &[("docs", "-", 1, "failed", "2026-11-21T12:04:00Z")],
    );
    StepEvidence {
        step: "docs".to_owned(),
        kind: "gate".to_owned(),
        attempt: 1,
        round: Some(1),
        outcome: "failed".to_owned(),
        started: "2026-11-21T12:02:00Z".to_owned(),
        finished: "2026-11-21T12:04:00Z".to_owned(),
        duration_ms: 120_000,
        command: Some("cargo doc".to_owned()),
        exit_code: Some(1),
        output: Some("old tail line 1\nold tail line 2".to_owned()),
        ..StepEvidence::default()
    }
    .write_attempt(&issue_dir(&repo, "run-old-gate"), 1)
    .expect("old evidence");
    commit_all(&repo, "seed the old gate record");

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_card_from_end(cx, &page, 0);
    click(cx, "flow-rail-step-docs");
    wait_for_bounds(cx, "flow-record-gate-output");

    assert!(any_label_contains(
        cx,
        "OUTPUT · last 20 lines · exit code 1"
    ));
    assert!(any_label_contains(cx, "Gate output: old tail line 1"));
    assert!(
        cx.debug_bounds("flow-record-gate-full").is_none(),
        "an old record has no full log to open"
    );
    assert!(
        cx.debug_bounds("flow-record-gate-no-full-log").is_some(),
        "the old record says why it shows the tail instead"
    );
    assert!(any_label_contains(
        cx,
        "Full gate log was not recorded for this attempt; showing the recorded last 20 lines."
    ));

    cleanup(home);
}
