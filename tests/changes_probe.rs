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

use gpui::{Entity, Modifiers, Point, TestAppContext, VisualTestContext, WindowHandle, px, size};
use warp_flow::app::Launch;
use warp_flow::host::Host;
use warp_flow::store::{self, TaskProgress};
use warp_flow::theme;
use warp_flow::ui::changes_model::{EmptyState, TaskStats};
use warp_flow::ui::screens::{ChangesScreen, ScreenRun};
use warp_flow::ui::window::FlowApp;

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
    cx.open_window(size(px(1500.), px(960.)), |window, cx| {
        FlowApp::with_host(Launch { repos }, host, window, cx)
    })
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
    click(cx, "flow-nav-diff");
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
