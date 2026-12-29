//! Headless probe for the Changes desk.
//!
//! The screen is built as its own entity over a real temporary repository: the
//! task rail lists the real tasks with their foundation intent and progress,
//! the selected task scopes the real file list and the patch drawn by
//! `warpui-kit-diff`, and the conflict and read-error states are preserved.
//! Non-selected task stats load off the UI thread and are unknown (`—`) until
//! they arrive. A window-level scenario drives the real `FlowApp` history:
//! selecting a task or file pushes the view being left and Back restores the
//! exact prior selection.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use gpui::{Entity, Modifiers, Point, TestAppContext, VisualTestContext, WindowHandle, px, size};
use gpui_kit::test::TestQueryExt as _;
use warp_flow::app::Launch;
use warp_flow::host::{Driver, Host};
use warp_flow::store::{self, TaskProgress};
use warp_flow::theme;
use warp_flow::ui::changes_model::{EmptyState, TaskStats};
use warp_flow::ui::screens::{ChangesScreen, ScreenRun};
use warp_flow::ui::window::FlowApp;
use warp_flow_core::artifact::{Issue, Status};

/// `HOME` is process-global and `gpui_kit::init` resolves the shared settings
/// from it, so the scenarios take turns on one lock.
static HOME_LOCK: Mutex<()> = Mutex::new(());

fn hold_home() -> MutexGuard<'static, ()> {
    HOME_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn scratch_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!(
        "warpflow-changes-probe-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: every probe holds HOME_LOCK for its whole scenario.
    unsafe { std::env::set_var("HOME", &home) };
    home
}

fn cleanup(home: PathBuf) {
    let _ = std::fs::remove_dir_all(home);
}

/// A repository on `main` with one issue folder, and an `agent/01-demo` branch
/// whose one commit adds a line to `src/lib.rs`.
fn seed_repo(home: &Path) -> PathBuf {
    let repo = home.join("repo");
    fs::create_dir_all(repo.join("src")).expect("repository folder");
    run_git(&repo, &["init", "--initial-branch=main", "--quiet"]);
    run_git(&repo, &["config", "user.email", "probe@example.com"]);
    run_git(&repo, &["config", "user.name", "UI Probe"]);
    run_git(&repo, &["config", "commit.gpgsign", "false"]);
    fs::write(repo.join("src/lib.rs"), "alpha\n").expect("main's file");

    let issue = repo.join(".scratch/demo");
    fs::create_dir_all(issue.join("issues")).expect("issue folder");
    fs::write(
        issue.join("spec.md"),
        "---\nstatus: ready-for-agent\n---\n\n# Demo run\n\nBody.\n",
    )
    .expect("spec.md");
    fs::write(
        issue.join("issues/01-demo.md"),
        "# 01: Demo\n\n**What to build:** the first task.\n\
         **Blocked by:** None\n**Status:** ready-for-agent\n**Category:** feature\n\
         **Branch:** agent/01-demo\n",
    )
    .expect("task 01");
    fs::write(
        issue.join("issues/02-later.md"),
        "# 02: Later\n\n**What to build:** the second task.\n\
         **Blocked by:** 01\n**Status:** needs-triage\n**Category:** feature\n",
    )
    .expect("task 02");
    run_git(&repo, &["add", "-A"]);
    run_git(&repo, &["commit", "--quiet", "-m", "seed"]);

    run_git(&repo, &["checkout", "-b", "agent/01-demo"]);
    fs::write(repo.join("src/lib.rs"), "alpha\nbeta\n").expect("branch's file");
    run_git(&repo, &["add", "-A"]);
    run_git(&repo, &["commit", "--quiet", "-m", "the branch's work"]);
    run_git(&repo, &["checkout", "main"]);
    repo
}

/// Give task 01 a second changed file so a file-row click has another file to
/// select; the branch now adds three lines over two files.
fn add_second_file(repo: &Path) {
    run_git(repo, &["checkout", "agent/01-demo"]);
    fs::write(repo.join("src/extra.rs"), "one\ntwo\n").expect("second branch file");
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "--quiet", "-m", "a second file"]);
    run_git(repo, &["checkout", "main"]);
}

/// A repository with a real plan gate: a pinned workflow whose question step
/// is open, two task files written by analyze, and no branch yet.
fn seed_plan_repo(home: &Path) -> PathBuf {
    let repo = home.join("repo-plan");
    fs::create_dir_all(repo.join("src")).expect("repository folder");
    run_git(&repo, &["init", "--initial-branch=main", "--quiet"]);
    run_git(&repo, &["config", "user.email", "probe@example.com"]);
    run_git(&repo, &["config", "user.name", "UI Probe"]);
    run_git(&repo, &["config", "commit.gpgsign", "false"]);
    fs::write(repo.join("src/lib.rs"), "alpha\n").expect("main's file");

    let issue = repo.join(".scratch/demo");
    fs::create_dir_all(issue.join("issues")).expect("issue folder");
    fs::create_dir_all(issue.join("questions")).expect("questions folder");
    fs::write(
        issue.join("spec.md"),
        "---\nstatus: ready-for-agent\n---\n\n# Planned run\n\nBody.\n",
    )
    .expect("spec.md");
    fs::write(
        warp_flow_core::layout::pinned_workflow(&issue),
        r#"schema = 3
name = "implement"
revision = 1

[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"

[[step]]
id = "approve-plan"
kind = "question"
depends_on = ["analyze"]

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true
depends_on = ["approve-plan"]
"#,
    )
    .expect("the run's pinned workflow");
    fs::write(
        issue.join("issues/01-first.md"),
        "# 01: First slice\n\n**What to build:** the first slice.\n\
         **Blocked by:** None\n**Status:** ready-for-agent\n**Category:** feature\n",
    )
    .expect("task 01");
    fs::write(
        issue.join("issues/02-second.md"),
        "# 02: Second slice\n\n**What to build:** the second slice.\n\
         **Blocked by:** 01\n**Status:** needs-triage\n**Category:** feature\n",
    )
    .expect("task 02");
    fs::write(
        issue.join("run.md"),
        "---\nissue: demo\nworkflow: implement\nrevision: 1\nstatus: waiting\n\
         step: approve-plan\nstarted: 2026-12-19 10:00\nupdated: 2026-12-19 10:05\n---\n\n\
         # Run: implement\n",
    )
    .expect("run.md");
    fs::write(
        issue.join("questions/01.md"),
        "---\nkind: approve\noptions: yes, no\nasked_by: approve-plan\nstate: open\n---\n\n\
         # Question 01: Approve the plan?\n\nAn answer is written back into this file.\n",
    )
    .expect("open plan question");
    run_git(&repo, &["add", "-A"]);
    run_git(&repo, &["commit", "--quiet", "-m", "seed plan"]);
    repo
}

/// A real review loop whose `review` step declares a `verdict_changes` edge
/// back to `code`; `lint` sits between them so a derived chain proves it is
/// not the fixed `code, review` pair.
const REVIEW_CHAIN_WORKFLOW: &str = r#"schema = 3
name = "implement"
revision = 1
max_parallel = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true

[[step]]
id = "lint"
kind = "harness"
skill = "code"
per_task = true
depends_on = ["code"]

[[step]]
id = "review"
kind = "harness"
skill = "review"
per_task = true
produces = "review.md"
depends_on = ["lint"]

[[step.edges]]
to = "code"
when = "verdict_changes"
max = 2
"#;

/// The shipped result shape: a closing report, the result gate and cleanup.
const RESULT_GATE_WORKFLOW: &str = r#"schema = 3
name = "implement"
revision = 1
max_parallel = 1

[[step]]
id = "summary"
kind = "harness"
skill = "summary"
produces = "summary.md"

[[step]]
id = "approve-result"
kind = "question"
depends_on = ["summary"]

[[step]]
id = "cleanup"
kind = "cleanup"
depends_on = ["approve-result"]
"#;

fn write_workflow(issue: &Path, text: &str) {
    fs::write(warp_flow_core::layout::pinned_workflow(issue), text).expect("the pinned workflow");
}

fn write_task(
    issue: &Path,
    number: u32,
    slug: &str,
    title: &str,
    status: &str,
    branch: Option<&str>,
) {
    let issues = issue.join("issues");
    fs::create_dir_all(&issues).expect("issues folder");
    let branch = branch
        .map(|branch| format!("**Branch:** {branch}\n"))
        .unwrap_or_default();
    fs::write(
        issues.join(format!("{number:02}-{slug}.md")),
        format!(
            "# {number:02}: {title}\n\n\
             **What to build:** the {number:02} slice.\n\
             **Blocked by:** None\n\
             **Status:** {status}\n\
             **Category:** feature\n\
             {branch}\n\
             - [ ] Acceptance criterion\n"
        ),
    )
    .expect("task file");
}

/// A committed repository with a completed review for task 01, a real recorded
/// branch with one commit, and a `blocked` run that can still be reviewed.
/// `with_review = false` leaves task 01's review uncompleted; `with_branch =
/// false` leaves it without a recorded branch.
fn seed_review_repo_custom(home: &Path, with_review: bool, with_branch: bool) -> PathBuf {
    let repo = home.join("repo");
    fs::create_dir_all(repo.join("src")).expect("repository folder");
    run_git(&repo, &["init", "--initial-branch=main", "--quiet"]);
    run_git(&repo, &["config", "user.email", "probe@example.com"]);
    run_git(&repo, &["config", "user.name", "UI Probe"]);
    run_git(&repo, &["config", "commit.gpgsign", "false"]);
    fs::write(repo.join("src/lib.rs"), "alpha\n").expect("main's file");

    let issue = repo.join(".scratch/demo");
    fs::create_dir_all(&issue).expect("issue folder");
    fs::write(
        issue.join("spec.md"),
        "---\nstatus: ready-for-agent\n---\n\n# Review run\n\nBody.\n",
    )
    .expect("spec.md");
    write_workflow(&issue, REVIEW_CHAIN_WORKFLOW);
    write_task(
        &issue,
        1,
        "first",
        "First task",
        "ready-for-agent",
        with_branch.then_some("agent/01-first"),
    );
    write_task(&issue, 2, "second", "Second task", "needs-triage", None);
    let mut rows = String::from(
        "| code | 01 | 1 | done | 2026-12-19T10:01:00Z |\n\
         | lint | 01 | 1 | done | 2026-12-19T10:02:00Z |\n",
    );
    if with_review {
        rows.push_str("| review | 01 | 1 | done | 2026-12-19T10:03:00Z |\n");
        fs::write(
            issue.join("review-01.md"),
            "---\nverdict: ready\n---\n\n# Review\n\nOne finding.\n",
        )
        .expect("review artifact");
    }
    let step = if with_review { "review" } else { "lint" };
    fs::write(
        issue.join("run.md"),
        format!(
            "---\nissue: demo\nworkflow: implement\nrevision: 1\nstatus: blocked\n\
             step: {step}\nmax_attempts: 5\nstarted: 2026-12-19T10:00:00Z\n\
             updated: 2026-12-19T10:05:00Z\n---\n\n# Run: implement\n\n## Log\n\n\
             | Step | Task | Attempt | Outcome | At |\n\
             | --- | --- | --- | --- | --- |\n{rows}"
        ),
    )
    .expect("run.md");
    run_git(&repo, &["add", "-A"]);
    run_git(&repo, &["commit", "--quiet", "-m", "the review fixture"]);

    if with_branch {
        run_git(&repo, &["checkout", "-b", "agent/01-first"]);
        fs::write(repo.join("src/lib.rs"), "alpha\nbeta\n").expect("branch file");
        run_git(&repo, &["add", "-A"]);
        run_git(&repo, &["commit", "--quiet", "-m", "the task's work"]);
        run_git(&repo, &["checkout", "main"]);
    }
    repo
}

fn seed_review_repo(home: &Path) -> PathBuf {
    seed_review_repo_custom(home, true, true)
}

/// A committed repository waiting at an open `approve-result` question with a
/// real summary and a merged task branch.
fn seed_result_gate_repo(home: &Path) -> PathBuf {
    let repo = home.join("repo");
    fs::create_dir_all(repo.join("src")).expect("repository folder");
    run_git(&repo, &["init", "--initial-branch=main", "--quiet"]);
    run_git(&repo, &["config", "user.email", "probe@example.com"]);
    run_git(&repo, &["config", "user.name", "UI Probe"]);
    run_git(&repo, &["config", "commit.gpgsign", "false"]);
    fs::write(repo.join("src/lib.rs"), "alpha\n").expect("main's file");

    let issue = repo.join(".scratch/demo");
    fs::create_dir_all(issue.join("questions")).expect("issue folder");
    fs::write(
        issue.join("spec.md"),
        "---\nstatus: ready-for-agent\n---\n\n# Result run\n\nBody.\n",
    )
    .expect("spec.md");
    fs::write(issue.join("summary.md"), "# Summary\n\nOne landed task.\n").expect("summary.md");
    write_workflow(&issue, RESULT_GATE_WORKFLOW);
    write_task(&issue, 1, "demo", "Demo", "resolved", Some("agent/01-demo"));
    fs::write(
        issue.join("questions/01.md"),
        "---\nkind: approve\noptions: yes, no\nasked_by: approve-result\nstate: open\n---\n\n\
         # Question 01: Approve the result?\n\nAn answer is written back into this file.\n",
    )
    .expect("open result question");
    fs::write(
        issue.join("run.md"),
        "---\nissue: demo\nworkflow: implement\nrevision: 1\nstatus: waiting\n\
         step: approve-result\nmax_attempts: 4\nstarted: 2026-12-19T10:00:00Z\n\
         updated: 2026-12-19T10:05:00Z\n---\n\n# Run: implement\n\n## Log\n\n\
         | Step | Task | Attempt | Outcome | At |\n\
         | --- | --- | --- | --- | --- |\n\
         | summary | - | 1 | done | 2026-12-19T10:01:00Z |\n\
         | approve-result | - | 1 | waiting | 2026-12-19T10:02:00Z |\n",
    )
    .expect("run.md");
    run_git(&repo, &["add", "-A"]);
    run_git(&repo, &["commit", "--quiet", "-m", "the result fixture"]);

    run_git(&repo, &["checkout", "-b", "agent/01-demo"]);
    fs::write(repo.join("src/lib.rs"), "alpha\nbeta\n").expect("branch file");
    run_git(&repo, &["add", "-A"]);
    run_git(&repo, &["commit", "--quiet", "-m", "the task's work"]);
    run_git(&repo, &["checkout", "main"]);
    repo
}

/// A committed repository whose result is durably on hold: the `no` was
/// consumed, `held_result: true` is recorded, cleanup has not started and the
/// merged task's branch still exists.
fn seed_held_repo(home: &Path) -> PathBuf {
    let repo = home.join("repo");
    fs::create_dir_all(repo.join("src")).expect("repository folder");
    run_git(&repo, &["init", "--initial-branch=main", "--quiet"]);
    run_git(&repo, &["config", "user.email", "probe@example.com"]);
    run_git(&repo, &["config", "user.name", "UI Probe"]);
    run_git(&repo, &["config", "commit.gpgsign", "false"]);
    fs::write(repo.join("src/lib.rs"), "alpha\n").expect("main's file");

    let issue = repo.join(".scratch/demo");
    fs::create_dir_all(issue.join("questions")).expect("issue folder");
    fs::write(
        issue.join("spec.md"),
        "---\nstatus: ready-for-agent\n---\n\n# Held run\n\nBody.\n",
    )
    .expect("spec.md");
    fs::write(issue.join("summary.md"), "# Summary\n\nOne landed task.\n").expect("summary.md");
    write_workflow(&issue, RESULT_GATE_WORKFLOW);
    write_task(&issue, 1, "demo", "Demo", "resolved", Some("agent/01-demo"));
    fs::write(
        issue.join("questions/01.md"),
        "---\nkind: approve\noptions: yes, no\nasked_by: approve-result\n\
         state: consumed\nanswer: no\n---\n\n# Question 01: Approve the result?\n",
    )
    .expect("consumed question");
    fs::write(
        issue.join("run.md"),
        "---\nissue: demo\nworkflow: implement\nrevision: 1\nstatus: blocked\n\
         step: approve-result\nheld_result: true\nmax_attempts: 4\n\
         started: 2026-12-19T10:00:00Z\nupdated: 2026-12-19T10:05:00Z\n---\n\n\
         # Run: implement\n\n## Log\n\n\
         | Step | Task | Attempt | Outcome | At |\n\
         | --- | --- | --- | --- | --- |\n\
         | summary | - | 1 | done | 2026-12-19T10:01:00Z |\n\
         | approve-result | - | 1 | waiting | 2026-12-19T10:02:00Z |\n\
         | approve-result | - | 1 | held | 2026-12-19T10:03:00Z |\n",
    )
    .expect("run.md");
    run_git(&repo, &["add", "-A"]);
    run_git(&repo, &["commit", "--quiet", "-m", "the held fixture"]);

    run_git(&repo, &["checkout", "-b", "agent/01-demo"]);
    fs::write(repo.join("src/lib.rs"), "alpha\nbeta\n").expect("branch file");
    run_git(&repo, &["add", "-A"]);
    run_git(&repo, &["commit", "--quiet", "-m", "the task's work"]);
    run_git(&repo, &["checkout", "main"]);
    repo
}

/// Open the one run via the board's keyboard path (the card may sit in a lane
/// off the right edge of the window), switch to Changes and wait for its reads.
fn open_changes(handle: WindowHandle<FlowApp>, cx: &mut VisualTestContext) {
    for _ in 0..12 {
        settle(cx);
        let focus = state(handle, cx, |app| app.board_focus_handle());
        cx.update(|window, cx| window.focus(&focus, cx));
        settle(cx);
        cx.simulate_keystrokes("home");
        settle(cx);
        cx.simulate_keystrokes("enter");
        settle(cx);
        if cx.debug_bounds("flow-nav-changes").is_some() {
            break;
        }
    }
    assert!(
        cx.debug_bounds("flow-nav-changes").is_some(),
        "the run opened from the board"
    );
    click(cx, "flow-nav-changes");
    settle(cx);
}

/// The scan's reading of the repository's one run, as the window would hand it
/// to the screen.
fn screen_run(repo: &Path) -> ScreenRun {
    let snapshot = store::scan(&[repo.to_path_buf()]);
    let run = snapshot
        .runs()
        .next()
        .cloned()
        .expect("the scan sees the demo run");
    ScreenRun {
        run: Arc::new(run),
        repo: repo.to_path_buf(),
        driving: false,
        read_only: false,
    }
}

/// Build the screen as its own entity and show it the run, without waiting for
/// the background reads to land.
fn show_screen(
    cx: &mut TestAppContext,
    run: ScreenRun,
) -> (Entity<ChangesScreen>, &mut VisualTestContext) {
    let host = Arc::new(Host::new());
    let (screen, cx) = cx.add_window_view(|_, cx| ChangesScreen::new(host, None, cx));
    cx.update(|window, cx| {
        window.activate_window();
        screen.update(cx, |screen, cx| screen.show(run, cx));
    });
    (screen, cx)
}

/// Build the screen as its own entity, show it the run, and give it the
/// keyboard focus once the background reads have settled.
fn open_screen(
    cx: &mut TestAppContext,
    run: ScreenRun,
) -> (Entity<ChangesScreen>, &mut VisualTestContext) {
    let (screen, cx) = show_screen(cx, run);
    settle(cx);
    let focus = screen.read_with(cx, |screen, _| screen.focus_handle());
    cx.update(|window, cx| window.focus(&focus, cx));
    settle(cx);
    (screen, cx)
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));
    }
}

/// A dynamic selector as the static string `debug_bounds` looks up.
fn selector(name: &str) -> &'static str {
    Box::leak(name.to_string().into_boxed_str())
}

fn click(cx: &mut VisualTestContext, name: &str) {
    let bounds = cx
        .debug_bounds(selector(name))
        .unwrap_or_else(|| panic!("{name} is missing from the frame"));
    let center = Point {
        x: bounds.origin.x + bounds.size.width / 2.,
        y: bounds.origin.y + bounds.size.height / 2.,
    };
    cx.simulate_click(center, Modifiers::default());
    settle(cx);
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

fn git_stdout(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("git runs");
    assert!(output.status.success(), "git {args:?} failed");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// The record a conflicted merge attempt leaves in `repairs/`: front matter
/// naming the task and the outcome, then the `~~~` block of conflicting paths.
fn write_conflicted_repair(repo: &Path) {
    let repairs = repo.join(".scratch/demo/repairs");
    fs::create_dir_all(&repairs).expect("repairs folder");
    fs::write(
        repairs.join("01.md"),
        "---\nstep: merge\ntask: 01\nattempt: 1\nof: 3\noutcome: conflicted\n\
         at: 2026-11-23T12:17:33Z\n---\n\n\
         # Repair 01: merge (attempt 1 of 3)\n\n\
         the merge conflicted in: src/lib.rs\n\n~~~\nsrc/lib.rs\n~~~\n",
    )
    .expect("conflicted repair");
}

/// What a landed merge leaves behind: the task is `resolved`, and no repair is
/// written for the attempt that worked.
fn resolve_first_task(repo: &Path) {
    let path = repo.join(".scratch/demo/issues/01-demo.md");
    let text = fs::read_to_string(&path).expect("task 01");
    fs::write(
        &path,
        text.replace("**Status:** ready-for-agent", "**Status:** resolved"),
    )
    .expect("resolved task 01");
}

/// Show the screen the same run again, which reloads the selected task.
fn reload(screen: &Entity<ChangesScreen>, cx: &mut VisualTestContext, repo: &Path) {
    cx.update(|_, cx| screen.update(cx, |screen, cx| screen.show(screen_run(repo), cx)));
    settle(cx);
}

fn cards(
    screen: &Entity<ChangesScreen>,
    cx: &mut VisualTestContext,
) -> Vec<warp_flow::ui::changes_model::TaskCard> {
    screen.read_with(cx, |screen, _| screen.cards_for_probe())
}

fn open_app(cx: &mut TestAppContext, repos: Vec<PathBuf>) -> WindowHandle<FlowApp> {
    let host = Arc::new(Host::new());
    let mut page = None;
    let handle = cx.open_window(size(px(1500.), px(960.)), |window, cx| {
        let app = FlowApp::with_host(Launch { repos }, host, window, cx);
        page = Some(cx.entity());
        app
    });
    let page = page.expect("the window entity exists");
    cx.update(|app| {
        page.update(app, |page, cx| {
            page.set_filter_for_probe(warp_flow::store::RunFilter::All, cx);
        });
    });
    handle
}

/// A driver that stops immediately: a review action is applied by the engine
/// before the continuation driver runs, so the UI probes never reach
/// warp-agent's door.
struct ProbeDriver;

impl Driver for ProbeDriver {
    fn run(&mut self) -> warp_flow_core::Result<warp_flow_core::run::RunStatus> {
        Ok(warp_flow_core::run::RunStatus::Blocked)
    }
}

/// A host whose review actions apply through the real engine and whose
/// continuation driver stops without a session.
fn probe_host() -> Arc<Host> {
    Arc::new(Host::with_factory(|_| Ok(Box::new(ProbeDriver))))
}

fn open_probe_app(cx: &mut TestAppContext, repos: Vec<PathBuf>) -> WindowHandle<FlowApp> {
    let host = probe_host();
    let mut page = None;
    let handle = cx.open_window(size(px(1500.), px(960.)), |window, cx| {
        let app = FlowApp::with_host(Launch { repos }, host, window, cx);
        page = Some(cx.entity());
        app
    });
    let page = page.expect("the window entity exists");
    cx.update(|app| {
        page.update(app, |page, cx| {
            page.set_filter_for_probe(warp_flow::store::RunFilter::All, cx);
        });
    });
    handle
}

fn state<T>(
    handle: WindowHandle<FlowApp>,
    cx: &mut VisualTestContext,
    read: impl FnOnce(&FlowApp) -> T,
) -> T {
    handle
        .read_with(cx, |app, _| read(app))
        .expect("the window is open")
}

fn history_len(handle: WindowHandle<FlowApp>, cx: &mut VisualTestContext) -> usize {
    state(handle, cx, |app| app.history_len_for_probe())
}

fn advance_scan(cx: &mut VisualTestContext) {
    cx.executor()
        .advance_clock(store::POLL_INTERVAL + Duration::from_millis(1));
    settle(cx);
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

fn has_label_containing(cx: &mut VisualTestContext, needle: &str) -> bool {
    labels(cx).iter().any(|label| label.contains(needle))
}

/// A review-desk fixture on top of the review loop fixture: a review archive
/// whose `HEAD:` is the branch before one further commit, a recorded finding
/// naming a real changed file, and two archived `code` attempts.
fn seed_review_desk_repo(home: &Path) -> (PathBuf, String) {
    let repo = seed_review_repo(home);
    let issue = repo.join(".scratch/demo");
    let reviewed = git_stdout(&repo, &["rev-parse", "agent/01-first"])
        .trim()
        .to_owned();
    fs::create_dir_all(issue.join("attempts")).expect("attempts folder");
    fs::write(
        issue.join("attempts/review-01-a1.md"),
        format!(
            "---\nverdict: ready\n---\n\n# Review\n\nBranch: agent/01-first\nHEAD: {reviewed}\n\n\
             Archived review.\n"
        ),
    )
    .expect("review archive");
    fs::write(
        issue.join("review-01.md"),
        format!(
            "---\nverdict: ready\n---\n\n# Review\n\nBranch: agent/01-first\nHEAD: {reviewed}\n\n\
             - `src/lib.rs:2` tighten the check\n"
        ),
    )
    .expect("review artifact");
    fs::create_dir_all(issue.join("findings")).expect("findings folder");
    fs::write(
        issue.join("findings/01.md"),
        "---\nkind: finding\nstep: review\ntask: 01\nround: 1\nbudget: 2\n\
         edge: verdict_changes:code\nsource: request-changes\nat: 2026-12-20T10:00:00Z\n\
         file: src/lib.rs\nline: 2\n---\n\n\
         # Finding 01: review sent task 01 back to `code` (round 1 of 2)\n\n\
         A person requested changes on task 01 `First task` and wrote:\n\n\
         Return the spawn error.\n",
    )
    .expect("finding");
    let evidence = |step: &str, attempt: u32, output: &str| {
        format!(
            "---\nstep: {step}\ntask: 01\nkind: harness\nattempt: {attempt}\nround: {attempt}\n\
             outcome: done\nstarted: 2026-12-19T10:0{attempt}:00Z\n\
             finished: 2026-12-19T10:0{attempt}:01Z\nduration_ms: {}\n---\n\n\
             # Step evidence: {step} · task 01\n\nAttempt {attempt} · round {attempt} · done\n\n\
             ## Output (last 20 lines)\n\n{output}\n",
            attempt * 100
        )
    };
    fs::write(
        issue.join("attempts/code-task-01-a1.md"),
        evidence("code", 1, "old code output"),
    )
    .expect("first code archive");
    fs::write(
        issue.join("attempts/code-task-01-a2.md"),
        evidence("code", 2, "new code output"),
    )
    .expect("second code archive");
    fs::write(
        issue.join("attempts/lint-task-01-a1.md"),
        evidence("lint", 1, "lint clean"),
    )
    .expect("single lint archive");
    // One commit after the archived review, changing a second file.
    run_git(&repo, &["checkout", "agent/01-first"]);
    fs::write(repo.join("src/extra.rs"), "one\ntwo\n").expect("second branch file");
    run_git(&repo, &["add", "src/extra.rs"]);
    run_git(&repo, &["commit", "--quiet", "-m", "after the review"]);
    run_git(&repo, &["checkout", "main"]);
    (repo, reviewed)
}

#[gpui_kit::gpui::test]
fn the_selected_task_shows_task_rail_branch_base_files_and_patch(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("selected");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home);

    let (screen, cx) = open_screen(cx, screen_run(&repo));

    assert!(cx.debug_bounds("flow-diff").is_some(), "the screen draws");
    assert!(
        cx.debug_bounds("flow-changes-rail").is_some(),
        "the task rail draws at the top"
    );
    assert!(
        cx.debug_bounds("flow-changes-task-01").is_some(),
        "the task rail lists task 01"
    );
    assert!(
        cx.debug_bounds("flow-changes-task-02").is_some(),
        "the task rail lists task 02"
    );
    assert_eq!(
        screen.read_with(cx, |screen, _| screen.cursor_for_probe()),
        Some(1),
        "the first task is selected"
    );

    let rows = cards(&screen, cx);
    assert_eq!(rows.len(), 2, "one card per real task");
    assert_eq!(rows[0].number, 1);
    assert_eq!(rows[0].title, "Demo");
    assert_eq!(
        rows[0].intent.as_deref(),
        Some("the first task."),
        "the card carries the task's What to build intent"
    );
    assert!(rows[0].selected);
    assert_eq!(
        rows[0].progress,
        Some(TaskProgress::NotStarted),
        "the card carries the foundation progress state"
    );
    assert_eq!(
        rows[0].stats,
        Some(TaskStats {
            files: 1,
            added: 1,
            removed: 0,
        }),
        "the selected task's real diffstat fills its card"
    );
    assert_eq!(rows[1].number, 2);
    assert_eq!(rows[1].title, "Later");
    assert_eq!(rows[1].intent.as_deref(), Some("the second task."));
    assert!(!rows[1].selected);
    assert_eq!(
        rows[1].stats,
        Some(TaskStats::default()),
        "a task with no branch reads as no files, not an error"
    );

    let diff = screen
        .read_with(cx, |screen, _| screen.diff_for_probe().cloned())
        .expect("the selected task's branch loaded");
    assert_eq!(diff.branch, "agent/01-demo");
    assert_eq!(diff.base, "main");
    assert_eq!(diff.commits, 1);
    assert_eq!(diff.files.len(), 1);
    assert_eq!(diff.files[0].path, "src/lib.rs");
    assert_eq!(diff.files[0].added, 1);
    assert_eq!(diff.files[0].removed, 0);

    assert!(
        cx.debug_bounds("flow-diff-branch").is_some(),
        "the branch line draws"
    );
    assert!(
        cx.debug_bounds("flow-diff-base").is_some(),
        "the base line draws"
    );
    assert!(
        cx.debug_bounds("flow-diff-file-0").is_some(),
        "the file list draws the changed file"
    );
    assert_eq!(
        screen.read_with(cx, |screen, _| screen.file_rows_for_probe()),
        vec![("src/lib.rs".to_owned(), "M", 1, 0)],
        "the file row carries the real status and counters"
    );
    let patch = cx
        .debug_bounds("flow-diff-patch")
        .expect("the patch area draws");
    assert!(
        patch.size.width > px(300.) && patch.size.height > px(80.),
        "the patch keeps the right-hand column: {:?}",
        patch.size
    );
    // The kit's wrapped unified rows are numbered from the patch's first code
    // row: `alpha` is the context row, `beta` the added one.
    assert!(
        cx.debug_bounds(selector("diff-wrap-code-1-u")).is_some(),
        "the added line is a rendered row"
    );

    // Pinned horizontal bars stay hidden while word wrap is on and appear when
    // wrap is toggled off, without removing the patch viewport.
    assert!(
        cx.debug_bounds("flow-diff-scrollbars").is_none(),
        "wrapped patch draws no horizontal bar footer"
    );
    click(cx, "flow-diff-wrap");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-diff-scrollbars").is_some()
            && cx.debug_bounds("flow-diff-scrollbar-unified").is_some(),
        "unwrapped unified patch draws the pinned horizontal bar"
    );
    assert!(
        cx.debug_bounds("flow-diff-patch").is_some(),
        "patch still renders beside the horizontal bars"
    );

    // The Task and Gates cards belong to the Run step record now.
    assert!(
        cx.debug_bounds("flow-diff-task-file").is_none(),
        "the Task card is gone"
    );
    assert!(
        cx.debug_bounds("flow-diff-top").is_none(),
        "the capped Task/Gates stack is gone"
    );
    assert!(
        cx.debug_bounds("flow-diff-gates-toggle").is_none(),
        "the Gates card is gone"
    );
    assert!(
        cx.debug_bounds("flow-diff-picker").is_none(),
        "the old task chips are replaced by the task rail"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_changes_desk_shows_the_real_review_delta_findings_and_attempt_compare(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("review-desk");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, reviewed) = seed_review_desk_repo(&home);

    let (screen, cx) = open_screen(cx, screen_run(&repo));
    assert!(
        cx.debug_bounds("flow-review-delta").is_none(),
        "the standalone Review delta band no longer sits above the diff"
    );
    assert!(
        cx.debug_bounds("flow-review-delta-note").is_some(),
        "an archived review shows a quiet note inside the review bar"
    );

    let delta = screen
        .read_with(cx, |screen, _| screen.review_delta_for_probe().cloned())
        .expect("the delta reading landed");
    match &delta {
        warp_flow::ui::changes_model::ReviewDelta::CommitsSince {
            round,
            archive,
            head,
            branch,
            commits,
            ..
        } => {
            assert_eq!(head, &reviewed, "the archived HEAD is the reviewed commit");
            assert_eq!(round, &1);
            assert_eq!(archive, "attempts/review-01-a1.md");
            assert_eq!(branch, "agent/01-first");
            assert_eq!(commits, &1, "one commit landed after the archived review");
        }
        other => panic!("expected a real commit count, got {other:?}"),
    }
    assert!(
        has_label_containing(cx, "Last reviewed"),
        "the review note names the reviewed commit: {:?}",
        labels(cx)
    );
    assert!(has_label_containing(cx, &reviewed[..8]));
    assert!(has_label_containing(cx, "1 commit since"));

    let findings = screen.read_with(cx, |screen, _| screen.findings_for_probe().to_vec());
    assert!(
        findings
            .iter()
            .any(|finding| finding.id == "finding-01" && finding.round == Some(1)),
        "the engine-recorded finding is in the rail: {findings:?}"
    );
    assert!(
        findings.iter().any(|finding| matches!(
            finding.origin,
            warp_flow::ui::changes_model::FindingOrigin::ReviewArtifact { .. }
        )),
        "the review artifact's finding is in the rail"
    );
    assert!(cx.debug_bounds("flow-findings-rail").is_some());
    assert!(cx.debug_bounds("flow-finding-finding-01").is_some());
    assert!(has_label_containing(cx, "Recorded finding"));
    assert!(has_label_containing(cx, "src/lib.rs:2"));
    assert!(has_label_containing(cx, "Return the spawn error."));
    assert!(has_label_containing(cx, "Review artifact"));
    assert!(has_label_containing(cx, "tighten the check"));

    let compare = screen
        .read_with(cx, |screen, _| {
            screen.attempt_compare_for_probe(Some("code")).cloned()
        })
        .expect("the code attempt comparison landed");
    let previous = compare.previous.record().expect("previous code archive");
    assert_eq!(previous.source, "attempts/code-task-01-a1.md");
    assert_eq!(previous.output.as_deref(), Some("old code output"));
    let current = compare.current.record().expect("current code archive");
    assert_eq!(current.source, "attempts/code-task-01-a2.md");
    assert_eq!(current.output.as_deref(), Some("new code output"));
    assert_eq!(
        screen.read_with(cx, |screen, _| screen
            .selected_attempt_step_for_probe()
            .map(str::to_owned)),
        Some("code".to_owned())
    );

    assert!(cx.debug_bounds("flow-attempt-compare").is_some());
    assert!(cx.debug_bounds("flow-attempt-toggle").is_some());
    assert!(
        cx.debug_bounds("flow-attempt-previous").is_none()
            && cx.debug_bounds("flow-attempt-current").is_none(),
        "attempt details start collapsed so the diff leads"
    );
    let collapsed = cx
        .debug_bounds("flow-attempt-compare")
        .expect("compare strip");
    assert!(
        collapsed.size.height < px(48.),
        "the collapsed strip is one compact line: {collapsed:?}"
    );
    assert!(has_label_containing(cx, "attempt 2"));

    click(cx, "flow-attempt-toggle");
    assert!(cx.debug_bounds("flow-attempt-previous").is_some());
    assert!(cx.debug_bounds("flow-attempt-current").is_some());
    assert!(has_label_containing(cx, "Attempt 1 · done"));
    assert!(has_label_containing(cx, "Attempt 2 · done"));
    assert!(
        !has_label_containing(cx, "attempts/code-task-01")
            && !has_label_containing(cx, "old code output"),
        "expanded summary drops file paths and keeps raw output behind its toggle"
    );

    click(cx, "flow-attempt-output-toggle");
    assert!(has_label_containing(cx, "old code output"));
    assert!(has_label_containing(cx, "new code output"));

    assert!(
        cx.debug_bounds("flow-attempt-step-review").is_none(),
        "a step with no attempt record is not offered as a dead chip"
    );
    click(cx, "flow-attempt-step-lint");
    assert_eq!(
        screen.read_with(cx, |screen, _| screen
            .selected_attempt_step_for_probe()
            .map(str::to_owned)),
        Some("lint".to_owned())
    );
    assert!(
        cx.debug_bounds("flow-attempt-current").is_some()
            && cx.debug_bounds("flow-attempt-previous").is_none(),
        "a single attempt renders one clean summary without an empty Previous column"
    );

    // Clicking the finding opens its real file in the diff.
    click(cx, "flow-finding-finding-01");
    assert_eq!(
        screen.read_with(cx, |screen, _| screen
            .selected_file_for_probe()
            .map(str::to_owned)),
        Some("src/lib.rs".to_owned()),
        "the finding's file is selected in the diff"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_changes_file_rail_and_review_overflow_work_from_the_keyboard(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("review-keyboard");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _reviewed) = seed_review_desk_repo(&home);

    let (screen, cx) = open_screen(cx, screen_run(&repo));
    let files_focus = screen.read_with(cx, |screen, _| screen.files_focus_for_probe());
    cx.update(|window, cx| window.focus(&files_focus, cx));
    settle(cx);

    let paths: Vec<String> = screen
        .read_with(cx, |screen, _| screen.file_rows_for_probe())
        .into_iter()
        .map(|(path, _, _, _)| path)
        .collect();
    assert!(paths.len() >= 2, "the fixture changes two files: {paths:?}");
    let start = screen
        .read_with(cx, |screen, _| {
            screen.selected_file_for_probe().map(str::to_owned)
        })
        .expect("the default file is selected");
    let start_index = paths
        .iter()
        .position(|path| path == &start)
        .expect("the selected file is a rail row");
    let (move_key, target, back_key) = if start_index + 1 < paths.len() {
        ("down", paths[start_index + 1].clone(), "up")
    } else {
        ("up", paths[start_index - 1].clone(), "down")
    };
    cx.simulate_keystrokes(move_key);
    settle(cx);
    assert_eq!(
        screen.read_with(cx, |screen, _| screen
            .file_cursor_for_probe()
            .map(str::to_owned)),
        Some(target.clone()),
        "the arrow moves the file cursor"
    );
    assert_eq!(
        screen.read_with(cx, |screen, _| screen
            .selected_file_for_probe()
            .map(str::to_owned)),
        Some(start.clone()),
        "moving the cursor alone does not change the diff"
    );
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert_eq!(
        screen.read_with(cx, |screen, _| screen
            .selected_file_for_probe()
            .map(str::to_owned)),
        Some(target.clone()),
        "Enter selects the cursor's file"
    );
    cx.simulate_keystrokes(back_key);
    settle(cx);
    cx.simulate_keystrokes("space");
    settle(cx);
    assert_eq!(
        screen.read_with(cx, |screen, _| screen
            .selected_file_for_probe()
            .map(str::to_owned)),
        Some(start.clone()),
        "Space selects the cursor's file too"
    );

    // Esc on the file rail returns focus to the screen root, whose arrows
    // move the task rail again.
    cx.simulate_keystrokes("escape");
    settle(cx);
    cx.simulate_keystrokes("down");
    settle(cx);
    assert_eq!(
        screen.read_with(cx, |screen, _| screen.cursor_for_probe()),
        Some(2),
        "after Esc the screen root owns the arrow keys"
    );
    cx.simulate_keystrokes("up");
    settle(cx);

    // The review overflow trigger is a real focus stop: Enter opens it, Esc
    // closes it and returns focus to the trigger, Enter/Space activates.
    let overflow_focus = screen.read_with(cx, |screen, _| screen.overflow_focus_for_probe());
    cx.update(|window, cx| window.focus(&overflow_focus, cx));
    settle(cx);
    assert!(cx.debug_bounds("flow-review-overflow").is_some());
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-review-overflow-menu").is_some(),
        "Enter opens the review overflow"
    );
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-review-overflow-menu").is_none(),
        "Esc closes the review overflow"
    );
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-review-overflow-menu").is_some(),
        "focus stayed on the trigger after Esc"
    );
    cx.simulate_keystrokes("enter");
    settle(cx);
    let pending = screen.read_with(cx, |screen, _| screen.pending_modal_for_probe());
    assert!(
        pending,
        "Enter activates the selected overflow action through the shared confirmation seam"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn non_selected_task_stats_show_unknown_until_the_off_thread_read_lands(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("stats");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home);

    let (screen, cx) = show_screen(cx, screen_run(&repo));
    let before = cards(&screen, cx);
    assert_eq!(before.len(), 2);
    assert_eq!(
        before[0].stats, None,
        "no task stat is fabricated before its read lands"
    );
    assert_eq!(before[1].stats, None);
    assert!(
        screen.read_with(cx, |screen, _| screen.diff_for_probe().is_none()),
        "the selected task's diff is loaded off the UI thread too"
    );

    settle(cx);
    let after = cards(&screen, cx);
    assert_eq!(
        after[0].stats,
        Some(TaskStats {
            files: 1,
            added: 1,
            removed: 0,
        }),
        "the selected task's file count and diffstat are real"
    );
    assert_eq!(
        after[1].stats,
        Some(TaskStats::default()),
        "the non-selected task's summary came from task_read"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn plan_gate_cards_are_planned_and_the_empty_state_names_the_real_count(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("plan");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_plan_repo(&home);

    let (screen, cx) = open_screen(cx, screen_run(&repo));

    let rows = cards(&screen, cx);
    assert_eq!(rows.len(), 2);
    for card in &rows {
        assert_eq!(
            card.progress,
            Some(TaskProgress::Planned),
            "a task with an open plan gate and no per-task work is planned"
        );
        assert_eq!(
            card.stats,
            Some(TaskStats::default()),
            "planned tasks have no branch and no files, honestly"
        );
    }
    assert!(
        cx.debug_bounds("flow-changes-task-01").is_some()
            && cx.debug_bounds("flow-changes-task-02").is_some(),
        "the task rail stays visible while there are no files"
    );
    assert!(cx.debug_bounds("flow-diff-patch").is_none());
    assert!(
        cx.debug_bounds("flow-diff-empty-branch").is_some(),
        "the selected planned task's no-files state draws"
    );
    let empty = screen
        .read_with(cx, |screen, _| screen.empty_state_for_probe())
        .expect("the no-files empty state is known");
    assert_eq!(empty.title, "Nothing to review yet");
    assert!(
        empty.detail.contains("No files for this task."),
        "the selected task's no-files sentence is shown: {}",
        empty.detail
    );
    assert!(
        empty.detail.contains("2 tasks planned"),
        "the real planned task count is shown: {}",
        empty.detail
    );
    assert_eq!(empty.planned, Some(2));

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn selecting_a_task_scopes_the_list_and_diff_and_an_invalid_selection_falls_back(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("scoping");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home);

    let (screen, cx) = open_screen(cx, screen_run(&repo));
    assert_eq!(
        screen.read_with(cx, |screen, _| screen.cursor_for_probe()),
        Some(1)
    );
    assert!(cx.debug_bounds("flow-diff-patch").is_some());

    click(cx, "flow-changes-task-02");
    assert_eq!(
        screen.read_with(cx, |screen, _| screen.cursor_for_probe()),
        Some(2),
        "clicking a task card selects it"
    );
    let rows = cards(&screen, cx);
    assert!(!rows[0].selected && rows[1].selected);
    let diff = screen
        .read_with(cx, |screen, _| screen.diff_for_probe().cloned())
        .expect("task 02's own read landed");
    assert_eq!(diff.task, 2);
    assert!(!diff.exists, "task 02 has no branch");
    assert!(
        cx.debug_bounds("flow-diff-file-0").is_none()
            && cx.debug_bounds("flow-diff-patch").is_none(),
        "task 01's file and patch left with the selection"
    );
    assert!(
        cx.debug_bounds("flow-diff-empty-branch").is_some(),
        "the no-files state draws"
    );
    let empty = screen
        .read_with(cx, |screen, _| screen.empty_state_for_probe())
        .expect("the no-files state is the selected task's");
    assert_eq!(empty.title, "Nothing to review yet");
    assert_eq!(empty.detail, "No files for this task.");
    assert_eq!(empty.planned, None);
    assert!(
        cx.debug_bounds("flow-changes-task-01").is_some(),
        "the task rail stays visible"
    );

    click(cx, "flow-changes-task-01");
    assert_eq!(
        screen.read_with(cx, |screen, _| screen.cursor_for_probe()),
        Some(1)
    );
    assert_eq!(
        screen.read_with(cx, |screen, _| screen
            .diff_for_probe()
            .map(|diff| diff.task)),
        Some(1)
    );
    assert!(
        cx.debug_bounds("flow-diff-patch").is_some(),
        "the first task's patch comes back"
    );

    // An invalid restored selection falls back to the run's current task or the
    // first task, never a panic and never an empty panel.
    cx.update(|_, cx| {
        screen.update(cx, |screen, cx| {
            screen.show_with_selection(screen_run(&repo), Some(99), None, cx);
        });
    });
    settle(cx);
    assert_eq!(
        screen.read_with(cx, |screen, _| screen.cursor_for_probe()),
        Some(1),
        "an invalid selection falls back to the first task"
    );
    assert_eq!(
        screen.read_with(cx, |screen, _| screen
            .diff_for_probe()
            .map(|diff| diff.task)),
        Some(1)
    );

    // A valid stored selection is restored instead of the default.
    cx.update(|_, cx| {
        screen.update(cx, |screen, cx| {
            screen.show_with_selection(screen_run(&repo), Some(2), None, cx);
        });
    });
    settle(cx);
    assert_eq!(
        screen.read_with(cx, |screen, _| screen.cursor_for_probe()),
        Some(2)
    );
    assert!(cx.debug_bounds("flow-diff-empty-branch").is_some());

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn selecting_a_file_updates_the_diff_and_its_header(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("files");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home);
    add_second_file(&repo);

    let (screen, cx) = open_screen(cx, screen_run(&repo));
    let diff = screen
        .read_with(cx, |screen, _| screen.diff_for_probe().cloned())
        .expect("the branch loaded");
    assert_eq!(diff.files.len(), 2);
    assert_eq!(diff.commits, 2);
    let first = screen
        .read_with(cx, |screen, _| {
            screen.selected_file_for_probe().map(str::to_owned)
        })
        .expect("the rail opens on the first file");
    let target = diff
        .files
        .iter()
        .find(|file| file.path != first)
        .expect("the branch has a second file")
        .path
        .clone();
    let index = diff
        .files
        .iter()
        .position(|file| file.path == target)
        .expect("the second file's index");

    click(cx, &format!("flow-diff-file-{index}"));
    assert_eq!(
        screen.read_with(cx, |screen, _| {
            screen.selected_file_for_probe().map(str::to_owned)
        }),
        Some(target.clone()),
        "the clicked file is selected"
    );
    assert!(
        cx.debug_bounds("flow-diff-path").is_some(),
        "the diff header names the selected file"
    );
    assert!(
        cx.debug_bounds("flow-diff-patch").is_some(),
        "the selected file's diff draws"
    );
    let rows = cards(&screen, cx);
    assert_eq!(
        rows[0].stats,
        Some(TaskStats {
            files: 2,
            added: 3,
            removed: 0,
        }),
        "the card shows the real two-file diffstat"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_keyboard_switches_tasks_and_reloads_the_panel(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("keyboard");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home);

    let (screen, cx) = open_screen(cx, screen_run(&repo));
    assert!(
        cx.debug_bounds("flow-diff-patch").is_some(),
        "task 01 starts with a patch"
    );

    cx.simulate_keystrokes("down");
    settle(cx);
    assert_eq!(
        screen.read_with(cx, |screen, _| screen.cursor_for_probe()),
        Some(2),
        "Down moves the screen's own selection"
    );
    let rows = cards(&screen, cx);
    assert!(rows[1].selected, "the selected card follows the cursor");
    let second = screen
        .read_with(cx, |screen, _| screen.diff_for_probe().cloned())
        .expect("task 02's branch loaded");
    assert!(!second.exists, "task 02 has no branch");
    assert_eq!(second.branch, "agent/02-later");
    assert!(
        cx.debug_bounds("flow-diff-empty-branch").is_some(),
        "the no-branch state draws"
    );
    assert!(
        cx.debug_bounds("flow-diff-patch").is_none(),
        "the previous task's patch is gone"
    );

    cx.simulate_keystrokes("up");
    settle(cx);
    assert_eq!(
        screen.read_with(cx, |screen, _| screen.cursor_for_probe()),
        Some(1),
        "Up returns to the first task"
    );
    let first = screen
        .read_with(cx, |screen, _| screen.diff_for_probe().cloned())
        .expect("task 01's branch loaded again");
    assert!(first.exists, "task 01's branch is back");
    assert_eq!(first.branch, "agent/01-demo");
    assert!(
        cx.debug_bounds("flow-diff-patch").is_some(),
        "the patch reloaded"
    );
    assert!(
        cx.debug_bounds("diff-wrap-code-1-u").is_some(),
        "the added line draws again"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_run_without_tasks_shows_the_real_empty_state(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("no-tasks");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home);
    // A run the scan still finds, before its analyze step wrote `issues/`.
    fs::remove_dir_all(repo.join(".scratch/demo/issues")).expect("drop the task folder");

    let (screen, cx) = open_screen(cx, screen_run(&repo));

    assert!(
        cx.debug_bounds("flow-diff-empty-tasks").is_some(),
        "the empty-task state draws"
    );
    assert!(
        cx.debug_bounds("flow-changes-task-01").is_none(),
        "there is no task card to pick"
    );
    assert!(
        cx.debug_bounds("flow-diff-patch").is_none(),
        "there is no patch to draw"
    );
    assert!(cards(&screen, cx).is_empty());
    let empty = screen
        .read_with(cx, |screen, _| screen.empty_state_for_probe())
        .expect("the no-tasks state is known");
    assert_eq!(empty, EmptyState::no_tasks());

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_git_failure_is_one_readable_line(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("git-failure");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home);
    // The branch's base is what the diff reads; without `main` git cannot
    // count what the branch adds over it.
    run_git(&repo, &["checkout", "agent/01-demo"]);
    run_git(&repo, &["branch", "-D", "main"]);

    let (screen, cx) = open_screen(cx, screen_run(&repo));

    assert!(
        screen.read_with(cx, |screen, _| screen.diff_for_probe().is_none()),
        "a failed read keeps no stale branch"
    );
    assert!(
        cx.debug_bounds("flow-diff-error").is_some(),
        "the failure is shown as a line"
    );

    cleanup(home);
}

/// The regression: a run whose merge eventually landed cleanly still showed the
/// conflict for the rest of its life. The successful attempt writes no repair,
/// so the last conflicted record stood — but a `resolved` task's work is in
/// `main`, and no conflict can be current for it.
#[gpui_kit::gpui::test]
fn a_resolved_task_clears_the_conflict_a_retried_merge_recorded(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("resolved-conflict");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home);
    write_conflicted_repair(&repo);
    resolve_first_task(&repo);

    let (screen, cx) = open_screen(cx, screen_run(&repo));

    assert!(
        screen.read_with(cx, |screen, _| screen.diff_for_probe().is_some()),
        "the resolved task's branch still loads, so this is not a failure path"
    );
    assert!(
        cx.debug_bounds("flow-diff-conflict-bar").is_none(),
        "a resolved task's work landed, so no conflict is current"
    );
    assert!(
        cx.debug_bounds("flow-diff-group-conflicts").is_none(),
        "the rail has no Conflicts group for a landed task"
    );
    assert!(
        cx.debug_bounds("flow-diff-group-changed").is_some(),
        "its branch is the ordinary changed list"
    );
    assert!(
        cx.debug_bounds("flow-diff-patch").is_some(),
        "the diff draws in the ordinary patch body, not a conflict block"
    );

    cleanup(home);
}

/// The other half of the rule: an open task still shows the conflict its newest
/// repair records, and a later repair for that task is a retry that clears it.
#[gpui_kit::gpui::test]
fn an_open_task_keeps_its_record_until_a_later_repair_clears_it(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("open-conflict");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home);
    write_conflicted_repair(&repo);

    let (screen, cx) = open_screen(cx, screen_run(&repo));

    assert!(
        cx.debug_bounds("flow-diff-conflict-bar").is_some(),
        "the newest repair for an open task is still the run's state"
    );
    assert!(
        cx.debug_bounds("flow-diff-group-conflicts").is_some(),
        "the rail groups the recorded conflict first"
    );

    // A later repair for the same task records a retry that did not conflict.
    fs::write(
        repo.join(".scratch/demo/repairs/02.md"),
        "---\nstep: merge\ntask: 01\nattempt: 2\nof: 3\noutcome: blocked\n\
         at: 2026-11-23T12:20:00Z\n---\n\n\
         # Repair 02: merge (attempt 2 of 3)\n\nthe merge was refused\n",
    )
    .expect("later repair");
    reload(&screen, cx, &repo);

    assert!(
        cx.debug_bounds("flow-diff-conflict-bar").is_none(),
        "a later repair for the task clears the conflict"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn clicking_tasks_and_files_pushes_history_and_back_restores_the_exact_selection(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("history");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home);
    add_second_file(&repo);

    let handle = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    click(cx, "flow-card-repo-demo");
    assert_eq!(history_len(handle, cx), 1, "opening the run pushed once");
    click(cx, "flow-nav-changes");
    assert!(cx.debug_bounds("flow-diff").is_some());
    assert_eq!(history_len(handle, cx), 2, "opening Changes pushed once");
    settle(cx);

    let key = state(handle, cx, |app| {
        app.selected_run_for_probe()
            .cloned()
            .expect("a run is open")
    });
    let changes = state(handle, cx, |app| {
        app.screens_for_probe().changes_for_probe()
    });
    let initial_file = state(handle, cx, |app| {
        app.view_state_for_probe()
            .selected_file(&key)
            .map(str::to_owned)
    })
    .expect("the screen's default file is noted as the run's selection");
    let diff = changes
        .read_with(cx, |screen, _| screen.diff_for_probe().cloned())
        .expect("the selected task's diff loaded");
    assert_eq!(diff.files.len(), 2);
    let target = diff
        .files
        .iter()
        .find(|file| file.path != initial_file)
        .expect("the branch has another file")
        .path
        .clone();
    let index = diff
        .files
        .iter()
        .position(|file| file.path == target)
        .expect("the other file's index");

    // Selecting another task pushes one view and scopes the screen to it.
    click(cx, "flow-changes-task-02");
    assert_eq!(history_len(handle, cx), 3, "task selection pushed once");
    assert_eq!(
        state(handle, cx, |app| app
            .view_state_for_probe()
            .selected_task(&key)),
        Some(2)
    );
    assert_eq!(
        changes.read_with(cx, |screen, _| screen.cursor_for_probe()),
        Some(2),
        "the screen follows the stored selection"
    );
    assert!(
        cx.debug_bounds("flow-diff-empty-branch").is_some(),
        "task 02 has no files to review"
    );

    click(cx, "flow-changes-task-01");
    assert_eq!(history_len(handle, cx), 4, "task selection pushed once");
    assert_eq!(
        state(handle, cx, |app| app
            .view_state_for_probe()
            .selected_task(&key)),
        Some(1)
    );
    assert_eq!(
        changes.read_with(cx, |screen, _| screen.cursor_for_probe()),
        Some(1)
    );

    // Selecting a file pushes one view and updates the header's file.
    click(cx, &format!("flow-diff-file-{index}"));
    assert_eq!(history_len(handle, cx), 5, "file selection pushed once");
    assert_eq!(
        state(handle, cx, |app| app
            .view_state_for_probe()
            .selected_file(&key)
            .map(str::to_owned)),
        Some(target.clone())
    );
    assert_eq!(
        changes.read_with(cx, |screen, _| {
            screen.selected_file_for_probe().map(str::to_owned)
        }),
        Some(target.clone()),
        "the diff header follows the selected file"
    );

    // Back restores the file selection the click left.
    click(cx, "flow-back");
    assert_eq!(history_len(handle, cx), 4);
    assert_eq!(
        state(handle, cx, |app| app
            .view_state_for_probe()
            .selected_file(&key)
            .map(str::to_owned)),
        Some(initial_file.clone())
    );
    assert_eq!(
        changes.read_with(cx, |screen, _| {
            screen.selected_file_for_probe().map(str::to_owned)
        }),
        Some(initial_file.clone()),
        "the screen follows the restored file"
    );
    assert_eq!(
        state(handle, cx, |app| app
            .view_state_for_probe()
            .selected_task(&key)),
        Some(1)
    );

    // Back restores the task the task click left.
    click(cx, "flow-back");
    assert_eq!(history_len(handle, cx), 3);
    assert_eq!(
        state(handle, cx, |app| app
            .view_state_for_probe()
            .selected_task(&key)),
        Some(2)
    );
    assert_eq!(
        changes.read_with(cx, |screen, _| screen.cursor_for_probe()),
        Some(2),
        "the screen follows the restored task"
    );

    // Back restores the missing initial preference, which resolves to the
    // first task rather than an invalid selection.
    click(cx, "flow-back");
    assert_eq!(history_len(handle, cx), 2);
    assert_eq!(
        state(handle, cx, |app| app
            .view_state_for_probe()
            .selected_task(&key)),
        None,
        "the stored preference is not rewritten by fallback resolution"
    );
    assert_eq!(
        changes.read_with(cx, |screen, _| screen.cursor_for_probe()),
        Some(1),
        "a missing selection falls back to the first task"
    );
    assert!(
        cx.debug_bounds("flow-diff-patch").is_some(),
        "the first task's diff is back"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn landed_review_bar_is_quiet_and_names_real_landing_facts(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("review-landed");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home);
    let issue = repo.join(".scratch/demo");
    resolve_first_task(&repo);
    fs::write(
        issue.join("run.md"),
        "---\nissue: demo\nworkflow: implement\nrevision: 1\nstatus: done\n\
         step: cleanup\nmax_attempts: 4\nstarted: 2026-12-19T10:00:00Z\n\
         updated: 2026-12-19T10:05:00Z\n---\n\n# Run: implement\n\n## Log\n\n\
         | Step | Task | Attempt | Outcome | At |\n\
         | --- | --- | --- | --- | --- |\n\
         | code | 01 | 1 | done | 2026-12-19T10:01:00Z |\n\
         | cleanup | - | 1 | done | 2026-12-19T10:06:00Z |\n",
    )
    .expect("landed run");

    let handle = open_probe_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    open_changes(handle, cx);

    assert!(
        cx.debug_bounds("flow-review-bar").is_some(),
        "the bar draws"
    );
    assert!(
        has_label(cx, "Landed"),
        "the bar is quiet and says it landed: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "Flow: implement@1"),
        "the bar names the real workflow: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "Recorded tasks: 1/2"),
        "the bar names the real task facts: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "Recorded attempts: 2"),
        "the bar names the recorded attempts: {:?}",
        labels(cx)
    );
    for selector in [
        "flow-review-approve",
        "flow-review-request",
        "flow-review-restart",
        "flow-review-overflow",
    ] {
        assert!(
            cx.debug_bounds(selector).is_none(),
            "{selector} must not be offered on a landed run"
        );
    }

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn open_result_gate_approve_answers_the_run_question_once(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("review-open-gate");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);
    let repo = seed_result_gate_repo(&home);
    let question = repo.join(".scratch/demo/questions/01.md");
    let run_before = fs::read_to_string(repo.join(".scratch/demo/run.md")).expect("run.md");

    let handle = open_probe_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    open_changes(handle, cx);
    let base = history_len(handle, cx);

    assert!(cx.debug_bounds("flow-review-bar").is_some());
    assert!(
        has_label(cx, "Result gate open"),
        "the open result gate has its own bar state: {:?}",
        labels(cx)
    );
    assert!(
        cx.debug_bounds("flow-review-approve").is_some(),
        "the open result gate offers Approve result"
    );
    assert!(
        cx.debug_bounds("flow-review-request").is_none()
            && cx.debug_bounds("flow-review-restart").is_none()
            && cx.debug_bounds("flow-review-overflow").is_none(),
        "the task actions are hidden while the engine refuses them"
    );
    assert!(
        has_label_containing(cx, "Merged work is already on main"),
        "the helper says the merges are already on main: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(
            cx,
            "Approve result finishes the run and removes the task worktrees"
        ),
        "the helper names the approve outcome: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "Hold the run keeps them for review"),
        "the helper names the hold outcome: {:?}",
        labels(cx)
    );
    assert!(
        has_label(cx, "Hold the run"),
        "the open result gate offers the hold side with the Run card's words"
    );
    assert!(
        cx.debug_bounds("flow-review-hold").is_some(),
        "the hold side is a bar control"
    );
    assert!(
        cx.debug_bounds("flow-diff-patch").is_some(),
        "the diff is intact"
    );

    // Opening pushes one history step; every close path consumes it and
    // sends no answer.
    click(cx, "flow-review-approve");
    assert!(
        cx.debug_bounds("flow-review-modal").is_some(),
        "the modal opens"
    );
    assert_eq!(history_len(handle, cx), base + 1, "opening pushes once");
    assert!(cx.debug_bounds("flow-review-card").is_some());
    assert!(
        has_label_containing(cx, "task 01"),
        "the modal's Scope names the real task: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "1 file"),
        "the modal's Scope names the real file count: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "summary.md is published"),
        "the modal names the published summary: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "agent/01-demo"),
        "the modal names the real merged branch: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "nothing merged is touched"),
        "the modal's Not touched row is honest: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "Answers the open result question with yes"),
        "the modal says the answer is yes: {:?}",
        labels(cx)
    );
    assert!(
        cx.debug_bounds("flow-review-note").is_none(),
        "Approve has no note field"
    );

    click(cx, "flow-review-cancel");
    assert!(
        cx.debug_bounds("flow-review-modal").is_none(),
        "Cancel closes"
    );
    assert_eq!(
        history_len(handle, cx),
        base,
        "Cancel consumes its one step"
    );
    assert!(
        !fs::read_to_string(&question)
            .expect("question")
            .contains("answer:")
    );
    assert!(
        cx.debug_bounds("flow-diff-patch").is_some(),
        "diff stays intact"
    );

    click(cx, "flow-review-approve");
    assert_eq!(history_len(handle, cx), base + 1);
    click(cx, "flow-review-x");
    assert!(cx.debug_bounds("flow-review-modal").is_none(), "× closes");
    assert_eq!(history_len(handle, cx), base);
    assert!(
        !fs::read_to_string(&question)
            .expect("question")
            .contains("answer:")
    );

    click(cx, "flow-review-approve");
    assert_eq!(history_len(handle, cx), base + 1);
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(cx.debug_bounds("flow-review-modal").is_none(), "Esc closes");
    assert_eq!(history_len(handle, cx), base);
    assert!(
        !fs::read_to_string(&question)
            .expect("question")
            .contains("answer:")
    );

    click(cx, "flow-review-approve");
    assert_eq!(history_len(handle, cx), base + 1);
    let card = cx
        .debug_bounds("flow-review-card")
        .expect("the card bounds are known");
    let outside = Point {
        x: card.origin.x - px(30.),
        y: card.origin.y + card.size.height / 2.,
    };
    cx.simulate_click(outside, Modifiers::default());
    settle(cx);
    assert!(
        cx.debug_bounds("flow-review-modal").is_none(),
        "the scrim closes"
    );
    assert_eq!(history_len(handle, cx), base);
    assert!(
        !fs::read_to_string(&question)
            .expect("question")
            .contains("answer:")
    );

    click(cx, "flow-review-approve");
    assert_eq!(history_len(handle, cx), base + 1);
    cx.simulate_keystrokes("alt-left");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-review-modal").is_none(),
        "Back closes"
    );
    assert_eq!(history_len(handle, cx), base);
    assert!(
        cx.debug_bounds("flow-diff").is_some(),
        "Back stays on Changes"
    );
    assert!(
        !fs::read_to_string(&question)
            .expect("question")
            .contains("answer:")
    );

    // Confirm sends one Host::answer with literal yes, closes, and neither
    // surface offers the answered gate again.
    click(cx, "flow-review-approve");
    assert_eq!(history_len(handle, cx), base + 1);
    click(cx, "flow-review-confirm");
    assert!(
        cx.debug_bounds("flow-review-modal").is_none(),
        "confirm closes the modal"
    );
    assert_eq!(
        history_len(handle, cx),
        base,
        "confirm consumes its one step"
    );
    let answered = fs::read_to_string(&question).expect("question");
    assert!(answered.contains("answer: yes"), "{answered}");
    assert!(answered.contains("state: answered"), "{answered}");
    assert_eq!(
        answered.matches("answer: yes").count(),
        1,
        "the question is answered exactly once:\n{answered}"
    );
    assert_eq!(
        fs::read_to_string(repo.join(".scratch/demo/run.md")).expect("run.md"),
        run_before,
        "Host::answer writes only the question"
    );
    assert!(
        cx.debug_bounds("flow-review-approve").is_none(),
        "the answered gate is not offered twice before the scan"
    );
    assert!(
        cx.debug_bounds("flow-diff-patch").is_some(),
        "the diff is untouched"
    );

    // The Run card shares the same one-shot answer guard before the scan.
    click(cx, "flow-nav-run");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-answer-pending").is_some(),
        "the Run card knows the shared question was just answered"
    );
    assert_eq!(
        fs::read_to_string(&question)
            .expect("question")
            .matches("answer: yes")
            .count(),
        1,
        "the Run card cannot send a second answer"
    );

    advance_scan(cx);
    assert!(
        cx.debug_bounds("flow-run-question").is_none(),
        "the Run card stops offering the answered question"
    );
    click(cx, "flow-nav-changes");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-review-approve").is_none(),
        "the Changes bar stops offering the answered gate after the scan"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn open_result_gate_hold_answers_no_through_the_same_answer_seam(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("review-open-gate-hold");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);
    let repo = seed_result_gate_repo(&home);
    let question = repo.join(".scratch/demo/questions/01.md");
    let run_before = fs::read_to_string(repo.join(".scratch/demo/run.md")).expect("run.md");

    let handle = open_probe_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    open_changes(handle, cx);
    let base = history_len(handle, cx);

    // The bar offers both sides: Approve result and Hold the run.
    assert!(cx.debug_bounds("flow-review-approve").is_some());
    assert!(cx.debug_bounds("flow-review-hold").is_some());
    assert!(has_label(cx, "Hold the run"));

    // Opening the hold confirmation pushes one step and sends nothing.
    click(cx, "flow-review-hold");
    assert!(
        cx.debug_bounds("flow-review-modal").is_some(),
        "the modal opens"
    );
    assert_eq!(history_len(handle, cx), base + 1, "opening pushes once");
    assert!(
        has_label_containing(cx, "Hold the result confirmation"),
        "the confirmation is worded as the Run card's Hold side: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "Nothing is sent until you confirm"),
        "the modal says nothing is sent early: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "with no"),
        "the modal says the answer is no: {:?}",
        labels(cx)
    );
    assert!(
        !fs::read_to_string(&question)
            .expect("question")
            .contains("answer:"),
        "opening the confirmation writes nothing"
    );

    // Cancel writes nothing and consumes the step.
    click(cx, "flow-review-cancel");
    assert!(cx.debug_bounds("flow-review-modal").is_none());
    assert_eq!(history_len(handle, cx), base);
    assert!(
        !fs::read_to_string(&question)
            .expect("question")
            .contains("answer:"),
        "Cancel writes nothing"
    );

    // Confirm writes the literal no through Host::answer, exactly once.
    click(cx, "flow-review-hold");
    click(cx, "flow-review-confirm");
    assert!(
        cx.debug_bounds("flow-review-modal").is_none(),
        "confirm closes"
    );
    assert_eq!(
        history_len(handle, cx),
        base,
        "confirm consumes its one step"
    );
    let answered = fs::read_to_string(&question).expect("question");
    assert!(
        answered.contains("answer: no"),
        "hold writes the literal no: {answered}"
    );
    assert!(answered.contains("state: answered"), "{answered}");
    assert_eq!(
        answered.matches("answer: no").count(),
        1,
        "the question is answered exactly once:\n{answered}"
    );
    assert_eq!(
        fs::read_to_string(repo.join(".scratch/demo/run.md")).expect("run.md"),
        run_before,
        "the hold writes only the question, not the run record"
    );
    assert!(
        cx.debug_bounds("flow-review-approve").is_none()
            && cx.debug_bounds("flow-review-hold").is_none(),
        "the answered gate is not offered twice before the scan"
    );

    // The Run card shares the same one-shot answer guard.
    click(cx, "flow-nav-run");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-answer-pending").is_some(),
        "the Run card knows the shared question was just answered"
    );

    advance_scan(cx);
    click(cx, "flow-nav-changes");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-review-approve").is_none()
            && cx.debug_bounds("flow-review-hold").is_none(),
        "the Changes bar stops offering the answered gate after the scan"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn held_result_approval_uses_the_host_action_and_shows_real_cleanup_scope(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("review-held");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_held_repo(&home);
    let run_path = repo.join(".scratch/demo/run.md");
    let question = repo.join(".scratch/demo/questions/01.md");

    let handle = open_probe_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    open_changes(handle, cx);
    let base = history_len(handle, cx);

    assert!(
        has_label(cx, "Result on hold"),
        "the durable held marker is its own bar state: {:?}",
        labels(cx)
    );
    assert!(
        cx.debug_bounds("flow-review-approve").is_some(),
        "the held result offers the host's held approval"
    );
    assert!(
        cx.debug_bounds("flow-review-request").is_none()
            && cx.debug_bounds("flow-review-restart").is_none()
            && cx.debug_bounds("flow-review-overflow").is_none(),
        "no task reset is offered on a held result"
    );
    assert!(
        has_label_containing(cx, "cleanup")
            && has_label_containing(cx, "nothing has been removed yet"),
        "the helper says cleanup starts and nothing was removed yet: {:?}",
        labels(cx)
    );

    click(cx, "flow-review-approve");
    assert!(cx.debug_bounds("flow-review-modal").is_some());
    assert_eq!(history_len(handle, cx), base + 1);
    assert!(has_label_containing(cx, "task 01"));
    assert!(has_label_containing(cx, "summary.md is published"));
    assert!(has_label_containing(cx, "agent/01-demo"));
    assert!(
        has_label_containing(cx, "nothing merged is touched"),
        "the held approval leaves merged work alone: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "earlier hold stays in the record"),
        "the modal does not rewrite the earlier no: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "budget 4"),
        "the attempt row reads the record's budget, not a fixed 3: {:?}",
        labels(cx)
    );

    click(cx, "flow-review-confirm");
    assert!(
        cx.debug_bounds("flow-review-modal").is_none(),
        "confirm closes"
    );
    assert_eq!(history_len(handle, cx), base);
    let run = fs::read_to_string(&run_path).expect("run.md");
    assert!(
        run.contains("held result approved"),
        "the host approval is durable in the record:\n{run}"
    );
    assert!(
        run.contains("| approve-result | - | 1 | done |"),
        "the result gate is satisfied:\n{run}"
    );
    assert!(
        !run.contains("held_result: true"),
        "the durable held marker is cleared:\n{run}"
    );
    let question_text = fs::read_to_string(&question).expect("question");
    assert!(question_text.contains("state: consumed"), "{question_text}");
    assert!(question_text.contains("answer: no"), "{question_text}");
    assert!(
        cx.debug_bounds("flow-review-approve").is_none(),
        "the held approval is not offered twice before the scan"
    );
    advance_scan(cx);
    assert!(
        cx.debug_bounds("flow-review-approve").is_none(),
        "the held approval is gone after the scan"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_blocked_run_without_the_held_marker_offers_no_held_approval(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("review-not-held");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_held_repo(&home);
    let run_path = repo.join(".scratch/demo/run.md");
    let text = fs::read_to_string(&run_path).expect("run.md");
    fs::write(
        &run_path,
        text.replace("held_result: true", "held_result: false"),
    )
    .expect("unheld run.md");

    let handle = open_probe_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    open_changes(handle, cx);

    assert!(cx.debug_bounds("flow-review-bar").is_some());
    assert!(
        cx.debug_bounds("flow-review-approve").is_none(),
        "an ordinary blocked run never offers the held approval"
    );
    assert!(
        cx.debug_bounds("flow-review-request").is_none()
            && cx.debug_bounds("flow-review-restart").is_none()
            && cx.debug_bounds("flow-review-overflow").is_none(),
        "the engine refuses every reset once a merge has landed"
    );
    assert!(
        has_label_containing(cx, "merge has already landed"),
        "the bar shows the engine's real reason instead of dead buttons: {:?}",
        labels(cx)
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn review_bar_actions_and_modal_rows_come_from_eligibility_and_the_pinned_graph(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("review-actions");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_review_repo(&home);

    let handle = open_probe_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    open_changes(handle, cx);
    let base = history_len(handle, cx);

    assert!(
        has_label(cx, "Review"),
        "the task review state is its own bar: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "task 01 · First task"),
        "the bar names the selected task: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "Actions apply to task 01 · First task"),
        "the helper says what the actions apply to: {:?}",
        labels(cx)
    );
    assert!(cx.debug_bounds("flow-review-request").is_some());
    assert!(cx.debug_bounds("flow-review-restart").is_some());
    assert!(cx.debug_bounds("flow-review-overflow").is_some());
    assert!(cx.debug_bounds("flow-review-approve").is_none());

    // Request changes: real next code attempt/budget, real graph chain and
    // the current review/gates/result approval as the discarded facts.
    click(cx, "flow-review-request");
    assert!(cx.debug_bounds("flow-review-modal").is_some());
    assert_eq!(history_len(handle, cx), base + 1);
    assert!(
        has_label_containing(cx, "attempt 2 of 5"),
        "the attempt is the record's next code attempt and real budget: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "code, lint, review"),
        "the Will run row is the graph's real chain: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "current review, gates and result approval for task 01"),
        "the Discarded row names the task's current review state: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "round 1 of 2"),
        "the real verdict_changes edge round is shown: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "Plan, other tasks, the pinned flow"),
        "the confirmation names what is reused: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "After a merge")
            && has_label_containing(cx, "refused for the rest of this run"),
        "the confirmation explains the post-merge limit before the click: {:?}",
        labels(cx)
    );
    assert!(
        cx.debug_bounds("flow-review-note").is_some(),
        "Request changes needs a note"
    );
    assert!(cx.debug_bounds("flow-review-destructive").is_none());
    click(cx, "flow-review-cancel");
    assert!(cx.debug_bounds("flow-review-modal").is_none());
    assert_eq!(history_len(handle, cx), base);

    // Restart from code: a fresh attempt window and the graph-derived reopened
    // chain; the result gate and current review/gates are discarded.
    click(cx, "flow-review-restart");
    assert!(cx.debug_bounds("flow-review-modal").is_some());
    assert_eq!(history_len(handle, cx), base + 1);
    assert!(
        has_label_containing(cx, "attempt 1 of 5"),
        "a restart opens a fresh window at attempt 1 with the real budget: {:?}",
        labels(cx)
    );
    assert!(has_label_containing(cx, "code, lint, review"));
    assert!(
        has_label_containing(cx, "result gate and current review/gates for task 01"),
        "the Discarded row names what the restart clears: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "fresh attempt window"),
        "the Then row states the real restart consequence: {:?}",
        labels(cx)
    );
    assert!(cx.debug_bounds("flow-review-destructive").is_none());
    click(cx, "flow-review-cancel");
    assert_eq!(history_len(handle, cx), base);

    // Restore last good: the destructive confirmation, the recorded branch and
    // the pause at code.
    click(cx, "flow-review-overflow");
    assert!(cx.debug_bounds("flow-review-overflow-menu").is_some());
    click(cx, "flow-review-restore");
    assert!(cx.debug_bounds("flow-review-modal").is_some());
    assert_eq!(history_len(handle, cx), base + 1);
    assert!(
        has_label_containing(cx, "agent/01-first"),
        "the Will revert row names the recorded branch: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "journal notes are kept"),
        "the revert preserves history: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "pauses at code"),
        "the Then row states the pause: {:?}",
        labels(cx)
    );
    assert!(has_label_containing(cx, "attempt 1 of 5"));
    assert!(has_label_containing(cx, "code, lint, review"));
    assert!(
        cx.debug_bounds("flow-review-destructive").is_some(),
        "Restore's confirm is destructive-styled"
    );
    click(cx, "flow-review-cancel");
    assert!(cx.debug_bounds("flow-review-modal").is_none());
    assert_eq!(history_len(handle, cx), base);
    assert!(
        cx.debug_bounds("flow-diff-patch").is_some(),
        "Cancel leaves the diff"
    );
    assert!(
        !git_stdout(&repo, &["branch", "--list", "agent/01-first"])
            .trim()
            .is_empty(),
        "Cancel never removes the branch"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn eligibility_disables_supported_actions_with_the_engine_reason(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("review-disabled");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_review_repo_custom(&home, false, true);
    let issue = repo.join(".scratch/demo");

    let handle = open_probe_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    open_changes(handle, cx);
    let base = history_len(handle, cx);

    assert!(
        cx.debug_bounds("flow-review-request").is_some(),
        "an ineligible supported action is shown disabled"
    );
    assert!(
        cx.debug_bounds("flow-review-restart").is_some(),
        "the eligible action stays live beside it"
    );
    assert!(
        has_label_containing(cx, "has no completed review step"),
        "the disabled action carries the engine's reason: {:?}",
        labels(cx)
    );
    click(cx, "flow-review-request");
    assert!(
        cx.debug_bounds("flow-review-modal").is_none(),
        "a disabled action opens nothing"
    );
    assert_eq!(history_len(handle, cx), base);
    assert!(
        !issue.join("findings").exists(),
        "a disabled action sends nothing to the host"
    );
    click(cx, "flow-review-restart");
    assert!(cx.debug_bounds("flow-review-modal").is_some());
    click(cx, "flow-review-cancel");
    assert_eq!(history_len(handle, cx), base);

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn an_ineligible_restore_stays_in_the_overflow_with_its_real_reason(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("review-restore-disabled");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_review_repo_custom(&home, true, false);

    let handle = open_probe_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    open_changes(handle, cx);
    let base = history_len(handle, cx);

    assert!(cx.debug_bounds("flow-review-request").is_some());
    assert!(cx.debug_bounds("flow-review-restart").is_some());
    assert!(cx.debug_bounds("flow-review-overflow").is_some());
    click(cx, "flow-review-overflow");
    assert!(cx.debug_bounds("flow-review-overflow-menu").is_some());
    assert!(cx.debug_bounds("flow-review-restore").is_some());
    assert!(
        has_label_containing(cx, "no recorded branch yet"),
        "the overflow item carries the engine's reason: {:?}",
        labels(cx)
    );
    click(cx, "flow-review-restore");
    assert!(
        cx.debug_bounds("flow-review-modal").is_none(),
        "the refused restore opens nothing"
    );
    assert_eq!(history_len(handle, cx), base);

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn request_changes_requires_a_note_and_confirms_one_finding(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("review-request-note");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_review_repo(&home);
    let issue = repo.join(".scratch/demo");
    let run_before = fs::read_to_string(issue.join("run.md")).expect("run.md");

    let handle = open_probe_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    open_changes(handle, cx);
    let base = history_len(handle, cx);

    click(cx, "flow-review-request");
    assert!(cx.debug_bounds("flow-review-modal").is_some());
    assert_eq!(history_len(handle, cx), base + 1);
    assert!(cx.debug_bounds("flow-review-note").is_some());

    // An empty note cannot confirm and sends nothing.
    click(cx, "flow-review-confirm");
    assert!(
        cx.debug_bounds("flow-review-modal").is_some(),
        "the modal stays open without a note"
    );
    assert_eq!(history_len(handle, cx), base + 1);
    assert!(
        has_label_containing(cx, "Write what should change"),
        "the empty-note error is shown: {:?}",
        labels(cx)
    );
    assert!(!issue.join("findings").exists(), "nothing was written");
    assert_eq!(
        fs::read_to_string(issue.join("run.md")).expect("run.md"),
        run_before
    );

    click(cx, "flow-review-note");
    cx.simulate_input("Handle the empty list.");
    settle(cx);
    click(cx, "flow-review-confirm");

    assert!(
        cx.debug_bounds("flow-review-modal").is_none(),
        "confirm closes: {:?}",
        state(handle, cx, |app| app.review_modal_error_for_probe())
    );
    assert_eq!(
        history_len(handle, cx),
        base,
        "confirm consumes its one step"
    );
    let findings: Vec<_> = fs::read_dir(issue.join("findings"))
        .expect("the finding was written")
        .filter_map(Result::ok)
        .collect();
    assert_eq!(findings.len(), 1, "exactly one finding was written");
    let finding = fs::read_to_string(findings[0].path()).expect("finding body");
    assert!(
        finding.contains("\n\nHandle the empty list.\n"),
        "the note passes unchanged into the finding:\n{finding}"
    );
    let run = fs::read_to_string(issue.join("run.md")).expect("run.md");
    assert!(
        run.contains("| review | 01 | 1 | sent-back:code:verdict_changes |"),
        "one edge round was taken:\n{run}"
    );
    assert_eq!(
        run.matches("sent-back:code:verdict_changes").count(),
        1,
        "exactly one host call was sent:\n{run}"
    );
    assert!(
        cx.debug_bounds("flow-diff-patch").is_some(),
        "success never removes the diff ahead of the engine scan"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn host_errors_show_in_the_modal_and_mutate_nothing(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("review-host-error");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_review_repo(&home);
    let issue = repo.join(".scratch/demo");
    let run_before = fs::read_to_string(issue.join("run.md")).expect("run.md");

    let handle = open_probe_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    open_changes(handle, cx);
    let base = history_len(handle, cx);

    click(cx, "flow-review-request");
    click(cx, "flow-review-note");
    cx.simulate_input("Send it back.");
    settle(cx);
    assert_eq!(history_len(handle, cx), base + 1);

    // The record changes under the open modal: the host now refuses because a
    // question is open, and nothing is mutated.
    fs::create_dir_all(issue.join("questions")).expect("questions folder");
    fs::write(
        issue.join("questions/01.md"),
        "---\nkind: text\nasked_by: review\nstate: open\n---\n\n# Question 01: Which?\n",
    )
    .expect("open question");
    click(cx, "flow-review-confirm");

    assert!(
        cx.debug_bounds("flow-review-modal").is_some(),
        "the modal stays open on a host error"
    );
    assert_eq!(history_len(handle, cx), base + 1);
    assert!(cx.debug_bounds("flow-review-error").is_some());
    assert!(
        has_label_containing(cx, "still open"),
        "the engine's refusal is shown: {:?}",
        labels(cx)
    );
    assert!(!issue.join("findings").exists(), "a refusal writes nothing");
    assert_eq!(
        fs::read_to_string(issue.join("run.md")).expect("run.md"),
        run_before
    );
    assert!(
        cx.debug_bounds("flow-diff-patch").is_some(),
        "the diff is intact"
    );

    click(cx, "flow-review-cancel");
    assert!(cx.debug_bounds("flow-review-modal").is_none());
    assert_eq!(history_len(handle, cx), base);
    assert!(!issue.join("findings").exists());
    assert_eq!(
        fs::read_to_string(issue.join("run.md")).expect("run.md"),
        run_before
    );
    assert!(cx.debug_bounds("flow-diff-patch").is_some());

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_merged_run_with_no_eligible_action_shows_the_engine_reason_instead_of_buttons(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("review-merged");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_review_repo(&home);
    let task = repo.join(".scratch/demo/issues/01-first.md");
    let text = fs::read_to_string(&task).expect("task 01");
    fs::write(
        &task,
        text.replace("**Status:** ready-for-agent", "**Status:** resolved"),
    )
    .expect("resolved task");

    let handle = open_probe_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    open_changes(handle, cx);

    assert!(cx.debug_bounds("flow-review-bar").is_some());
    for selector in [
        "flow-review-request",
        "flow-review-restart",
        "flow-review-overflow",
    ] {
        assert!(
            cx.debug_bounds(selector).is_none(),
            "{selector} is not shown as a dead button"
        );
    }
    assert!(
        has_label_containing(cx, "merge has already landed"),
        "the bar shows the engine's reason: {:?}",
        labels(cx)
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_merged_cleaned_task_keeps_its_diff_from_recorded_references(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("merged-diff");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home);
    let issue = repo.join(".scratch/demo");
    let base = git_stdout(&repo, &["rev-parse", "main"]).trim().to_owned();
    run_git(
        &repo,
        &[
            "merge",
            "--no-ff",
            "--quiet",
            "-m",
            "flow: merge task 01 (agent/01-demo)",
            "agent/01-demo",
        ],
    );
    let merged = git_stdout(&repo, &["rev-parse", "main"]).trim().to_owned();
    run_git(&repo, &["branch", "-d", "agent/01-demo"]);
    let mut opened = Issue::open(&issue).expect("issue opens");
    opened.set_base(1, &base).expect("base is recorded");
    opened.set_merged(1, &merged).expect("merge is recorded");
    opened
        .set_status(1, Status::Resolved)
        .expect("task is resolved");

    let (screen, cx) = open_screen(cx, screen_run(&repo));

    let diff = screen
        .read_with(cx, |screen, _| screen.diff_for_probe().cloned())
        .expect("the task's diff loaded");
    assert!(!diff.exists, "cleanup removed the branch ref");
    assert!(
        diff.diff_available,
        "the recorded base and merge commit still resolve the diff"
    );
    assert_eq!(diff.files.len(), 1);
    assert_eq!(diff.files[0].path, "src/lib.rs");
    assert!(
        diff.base.starts_with(&format!("main @ {}", &base[..7])),
        "the base names the recorded commit: {}",
        diff.base
    );
    assert!(
        cx.debug_bounds("flow-diff-patch").is_some(),
        "the merged task's diff draws after cleanup"
    );
    assert!(
        cx.debug_bounds("flow-diff-branch-cleaned").is_none(),
        "a resolvable diff is not replaced by the landed placeholder"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_deleted_branch_without_references_explains_the_missing_diff(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("missing-diff");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home);
    let issue = repo.join(".scratch/demo");
    run_git(
        &repo,
        &[
            "merge",
            "--no-ff",
            "--quiet",
            "-m",
            "flow: merge task 01 (agent/01-demo)",
            "agent/01-demo",
        ],
    );
    run_git(&repo, &["branch", "-d", "agent/01-demo"]);
    let mut opened = Issue::open(&issue).expect("issue opens");
    opened
        .set_status(1, Status::Resolved)
        .expect("task is resolved");

    let (screen, cx) = open_screen(cx, screen_run(&repo));

    let diff = screen
        .read_with(cx, |screen, _| screen.diff_for_probe().cloned())
        .expect("the task's diff read landed");
    assert!(!diff.diff_available);
    let note = diff.note.as_deref().expect("the gap is named");
    assert!(
        note.contains("no base or merge commit"),
        "the note says what was not recorded: {note}"
    );
    assert!(
        cx.debug_bounds("flow-diff-unavailable").is_some(),
        "Changes names the missing reference instead of claiming no changes"
    );
    assert!(
        screen
            .read_with(cx, |screen, _| screen.empty_state_for_probe())
            .is_none(),
        "the generic empty state is not drawn over the explanation"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn skip_task_requires_a_reason_confirms_consequences_and_records_the_disposition(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("review-skip-task");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_review_repo(&home);
    let issue = repo.join(".scratch/demo");
    let task_path = issue.join("issues/01-first.md");
    let task_before = fs::read_to_string(&task_path).expect("task file");

    let handle = open_probe_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    open_changes(handle, cx);
    let base = history_len(handle, cx);

    assert!(cx.debug_bounds("flow-review-overflow").is_some());
    click(cx, "flow-review-overflow");
    assert!(cx.debug_bounds("flow-review-overflow-menu").is_some());
    assert!(
        cx.debug_bounds("flow-review-skip").is_some(),
        "the overflow offers Skip task"
    );
    assert!(
        has_label_containing(cx, "Skip task…"),
        "the overflow names Skip task: {:?}",
        labels(cx)
    );
    click(cx, "flow-review-skip");
    assert!(
        cx.debug_bounds("flow-review-modal").is_some(),
        "Skip task opens the shared confirmation"
    );
    assert_eq!(history_len(handle, cx), base + 1);
    assert!(
        has_label_containing(cx, "Task 01 is skipped as wontfix"),
        "the confirmation says the task is skipped as wontfix: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "Tasks blocked by task 01 stay blocked"),
        "the confirmation names dependents staying blocked: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "never merged, resolved or counted as landed"),
        "the confirmation says it never counts as landed: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "stay in place for Debris/gc"),
        "the confirmation says the branch/worktree is left for gc: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "The run continues with the remaining tasks"),
        "the confirmation says the run continues: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "Why is this task being skipped?"),
        "the reason field is labelled for Skip task: {:?}",
        labels(cx)
    );
    assert!(cx.debug_bounds("flow-review-note").is_some());

    // Esc closes without sending anything and returns the history step.
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(cx.debug_bounds("flow-review-modal").is_none());
    assert_eq!(history_len(handle, cx), base);
    assert_eq!(
        fs::read_to_string(&task_path).expect("task file"),
        task_before,
        "closing the modal mutates nothing"
    );

    // Reopen: an empty reason is refused before any host call.
    click(cx, "flow-review-overflow");
    click(cx, "flow-review-skip");
    assert!(cx.debug_bounds("flow-review-modal").is_some());
    click(cx, "flow-review-confirm");
    assert!(
        cx.debug_bounds("flow-review-modal").is_some(),
        "the modal stays open without a reason"
    );
    assert!(
        has_label_containing(cx, "Skip task, unavailable"),
        "the confirm is disabled without a reason: {:?}",
        labels(cx)
    );
    assert_eq!(
        fs::read_to_string(&task_path).expect("task file"),
        task_before,
        "an empty reason writes nothing"
    );

    // Type the reason and confirm: the task file and run.md carry the
    // engine's disposition and record note.
    click(cx, "flow-review-note");
    cx.simulate_input("out of scope for this run");
    settle(cx);
    click(cx, "flow-review-confirm");
    assert!(
        cx.debug_bounds("flow-review-modal").is_none(),
        "confirm closes the modal: {:?}",
        state(handle, cx, |app| app.review_modal_error_for_probe())
    );
    assert_eq!(
        history_len(handle, cx),
        base,
        "confirm consumes its one history step"
    );
    let mut recorded = false;
    for _ in 0..40 {
        settle(cx);
        let task = fs::read_to_string(&task_path).expect("task file");
        if task.contains("**Skipped:** out of scope for this run · ") {
            recorded = true;
            break;
        }
        advance_scan(cx);
    }
    assert!(
        recorded,
        "the engine wrote the skip disposition on the task file"
    );
    let task = fs::read_to_string(&task_path).expect("task file");
    assert!(task.contains("**Status:** wontfix"), "{task}");
    let run = fs::read_to_string(issue.join("run.md")).expect("run.md");
    assert!(
        run.contains("**Record:** task 01 skipped: out of scope for this run"),
        "{run}"
    );
    assert!(
        !run.contains("**Status:** resolved") && !task.contains("**Status:** resolved"),
        "a skipped task is never resolved"
    );

    // The next scan shows the task honestly as skipped (never landed) and
    // disables Skip task again with the engine's reason.
    let mut honest = false;
    for _ in 0..40 {
        advance_scan(cx);
        if has_label_containing(cx, "out of scope for this run") {
            honest = true;
            break;
        }
    }
    assert!(
        honest,
        "the task surface shows the skip reason: {:?}",
        labels(cx)
    );
    assert!(
        cx.debug_bounds("flow-changes-task-progress-01").is_some(),
        "the task rail still lists task 01"
    );
    click(cx, "flow-review-overflow");
    assert!(cx.debug_bounds("flow-review-overflow-menu").is_some());
    assert!(
        has_label_containing(cx, "already skipped"),
        "Skip task is disabled with the already-skipped reason: {:?}",
        labels(cx)
    );
    let before_click = fs::read_to_string(&task_path).expect("task file");
    click(cx, "flow-review-skip");
    assert!(
        cx.debug_bounds("flow-review-modal").is_none(),
        "a refused Skip task opens nothing"
    );
    assert_eq!(
        fs::read_to_string(&task_path).expect("task file"),
        before_click
    );

    cleanup(home);
}
