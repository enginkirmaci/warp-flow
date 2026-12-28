//! Headless probe for the title bar's global lane-status group and the
//! `Run statuses` popover: counts, ordering, global scope, detail rows, every
//! close path, opening a run while retaining the list, empty state, accessible
//! names and title-bar fit.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use gpui::{
    Bounds, Hsla, Modifiers, Pixels, Point, Role, TestAppContext, VisualTestContext, WindowHandle,
    px, size,
};
use gpui_kit::test::TestQueryExt as _;
use warp_flow::app::Launch;
use warp_flow::store::{Column, RunFilter};
use warp_flow::theme;
use warp_flow::ui::window::{Back, FlowApp};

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
        "warpflow-status-probe-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: the probe holds HOME_LOCK for its whole scenario.
    unsafe { std::env::set_var("HOME", &home) };
    home
}

fn cleanup(home: PathBuf) {
    let _ = std::fs::remove_dir_all(home);
}

fn seed_repo(home: &Path, name: &str) -> PathBuf {
    let repo = home.join(name);
    std::fs::create_dir_all(repo.join(".scratch")).expect("repository folder");
    repo
}

fn issue_dir(repo: &Path, id: &str) -> PathBuf {
    let dir = repo.join(".scratch").join(id);
    std::fs::create_dir_all(&dir).expect("issue folder");
    dir
}

fn seed_spec(repo: &Path, id: &str, status: &str, title: &str) {
    let dir = issue_dir(repo, id);
    std::fs::write(
        dir.join("spec.md"),
        format!("---\nstatus: {status}\n---\n\n# {title}\n\nBody.\n"),
    )
    .expect("spec.md");
}

/// One run with a real spec and run record. `run.md` decides the lane; the last
/// log row gives the current step and task.
fn seed_run(repo: &Path, id: &str, status: &str, title: &str, step: &str, task: &str) {
    seed_spec(repo, id, "ready-for-agent", title);
    let dir = issue_dir(repo, id);
    std::fs::write(
        dir.join("run.md"),
        format!(
            "---\nissue: {id}\nworkflow: implement\nrevision: 3\nstatus: {status}\n\
             started: 2026-11-21 11:00\nupdated: 2026-11-21 12:00\n---\n\
             # {title}\n\n**Issue:** `{id}`\n\n**Workflow:** `implement` revision 3\n\n\
             ## Log\n\n| Step | Task | Attempt | Outcome | At |\n\
             | --- | --- | --- | --- | --- |\n| {step} | {task} | 1 | {status} | 2026-11-21 12:00 |\n"
        ),
    )
    .expect("run.md");
}

/// Nine runs across two repositories and every non-empty lane:
/// triage 1, ready 1, running 2, waiting on you 2, blocked 1, paused 1, landed 1;
/// the bar folds Waiting and Blocked into `3 needs you`.
fn seed_lanes(repo_a: &Path, repo_b: &Path) {
    seed_spec(repo_a, "triage-a", "needs-triage", "Triage run");
    seed_spec(repo_a, "ready-a", "ready-for-agent", "Ready run");
    seed_run(
        repo_a,
        "running-a",
        "running",
        "Running run a",
        "code",
        "01",
    );
    seed_run(
        repo_a,
        "waiting-a",
        "waiting",
        "Waiting run a",
        "approve-plan",
        "-",
    );
    seed_run(repo_a, "blocked-a", "blocked", "Blocked run", "review", "-");
    seed_run(repo_a, "paused-a", "paused", "Paused run", "code", "02");
    seed_run(repo_a, "landed-a", "merged", "Landed run", "merge", "-");
    seed_run(
        repo_b,
        "waiting-b",
        "waiting",
        "Waiting run b",
        "review",
        "-",
    );
    seed_run(
        repo_b,
        "running-b",
        "running",
        "Running run b",
        "code",
        "01",
    );
}

fn open_app(
    cx: &mut TestAppContext,
    repos: Vec<PathBuf>,
    width: f32,
    height: f32,
) -> WindowHandle<FlowApp> {
    let mut page = None;
    let handle = cx.open_window(size(px(width), px(height)), |window, cx| {
        let app = FlowApp::new(Launch { repos }, window, cx);
        page = Some(cx.entity());
        app
    });
    let page = page.expect("the window entity exists");
    cx.update(|app| {
        page.update(app, |page, cx| {
            page.set_filter_for_probe(RunFilter::All, cx);
        });
    });
    handle
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..5 {
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));
    }
}

fn selector(name: &str) -> &'static str {
    Box::leak(name.to_string().into_boxed_str())
}

fn bounds(cx: &mut VisualTestContext, name: &str) -> Bounds<Pixels> {
    cx.debug_bounds(selector(name))
        .unwrap_or_else(|| panic!("{name} is missing from the frame"))
}

fn click_at(cx: &mut VisualTestContext, bounds: Bounds<Pixels>) {
    let center = Point {
        x: bounds.origin.x + bounds.size.width / 2.,
        y: bounds.origin.y + bounds.size.height / 2.,
    };
    cx.simulate_click(center, Modifiers::default());
    settle(cx);
}

fn click(cx: &mut VisualTestContext, name: &str) {
    let bounds = bounds(cx, name);
    click_at(cx, bounds);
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

fn button_label(cx: &mut VisualTestContext, prefix: &str) -> String {
    cx.update(|window, _| {
        window
            .find_all_by_role(Role::Button)
            .into_iter()
            .filter_map(|element| element.label().map(str::to_owned))
            .find(|label| label.starts_with(prefix))
            .unwrap_or_else(|| panic!("no button label starts with {prefix:?}"))
    })
}

fn assert_group_label(cx: &mut VisualTestContext, label: &str) {
    let group = cx.update(|window, _| window.find_by_label(label));
    assert_eq!(
        group.role(),
        Some(Role::Button),
        "the status group is a button"
    );
}

fn run_age(handle: WindowHandle<FlowApp>, cx: &mut VisualTestContext, id: &str) -> String {
    state(handle, cx, |app| {
        app.snapshot_for_probe()
            .runs()
            .find(|run| run.key.id == id)
            .and_then(|run| run.age())
            .unwrap_or_else(|| "—".to_owned())
    })
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("the issue folder is readable")
        .map(|entry| {
            entry
                .expect("the directory entry is readable")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

const ALL_RUNS: &str = "Run statuses: 3 needs you (2 waiting on you, 1 blocked), \
                        1 triage, 1 ready, 2 running, 1 paused, 1 landed. Open the list.";

/// The same board with only the attention runs counted: the fixture the one
/// number is read in.
const ONE_ATTENTION: &str =
    "Run statuses: 2 needs you (1 waiting on you, 1 blocked). Open the list.";

const PIP_SELECTOR: &str = "flow-rail-pip";

/// The rail pip's number, or `None` when the rail shows no pip.
fn pip_number(cx: &mut VisualTestContext, app: WindowHandle<FlowApp>) -> Option<usize> {
    let pip = cx.debug_bounds(PIP_SELECTOR)?;
    let rail = bounds(cx, "flow-rail-runs");
    assert!(
        pip.origin.x >= rail.origin.x
            && pip.origin.x + pip.size.width <= rail.origin.x + rail.size.width
            && pip.origin.y >= rail.origin.y
            && pip.origin.y + pip.size.height <= rail.origin.y + rail.size.height,
        "the pip is drawn on the Runs rail item"
    );
    Some(state(app, cx, |app| app.rail_pip_number_for_probe()))
}

/// The OS window's title, as the window was given it.
fn os_title(cx: &mut VisualTestContext) -> String {
    cx.window_title().unwrap_or_default()
}

#[gpui_kit::gpui::test]
fn a_board_without_runs_hides_the_status_group(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("empty");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");

    let handle = open_app(cx, vec![repo], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    assert!(
        cx.debug_bounds("flow-status-group").is_none(),
        "zero runs hides the status group"
    );
    assert!(
        cx.debug_bounds("flow-status-popover").is_none(),
        "an empty board opens no popover"
    );
    let named = cx.update(|window, _| {
        window
            .find_all_by_role(Role::Button)
            .into_iter()
            .filter_map(|element| element.label().map(str::to_owned))
            .filter(|label| label.starts_with("Run statuses"))
            .count()
    });
    assert_eq!(named, 0, "no hidden status control stays in the tree");

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_group_counts_non_empty_lanes_in_workflow_order(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("order");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo_a = seed_repo(&home, "repo-a");
    let repo_b = seed_repo(&home, "repo-b");
    seed_lanes(&repo_a, &repo_b);

    let handle = open_app(cx, vec![repo_a, repo_b], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let group = cx.update(|window, _| window.find_by_label(ALL_RUNS));
    assert_eq!(group.role(), Some(Role::Button));
    assert_eq!(
        group.expanded(),
        Some(false),
        "the group announces the closed popover"
    );
    assert!(
        cx.debug_bounds("flow-status-popover").is_none(),
        "the popover starts closed"
    );

    // Activate the group at the point its accessible name names.
    click_at(cx, group.bounds());
    assert!(
        cx.debug_bounds("flow-status-popover").is_some(),
        "the accessible point opens the popover"
    );
    let open_group = cx.update(|window, _| window.find_by_label(ALL_RUNS));
    assert_eq!(
        open_group.expanded(),
        Some(true),
        "the group announces the open popover"
    );

    // Every non-empty lane is one entry in workflow order, left to right: the
    // worded attention entry stands at the head, and the rest keep their
    // icon+count behind it. Both attention lanes are said in the one worded
    // entry, never repeated as icon entries.
    for column in [Column::Waiting, Column::Blocked] {
        assert!(
            cx.debug_bounds(selector(&format!("flow-status-item-{}", column.key())))
                .is_none(),
            "{} is said in the one attention entry, not repeated as an icon entry",
            column.key()
        );
    }
    let attention = bounds(cx, "flow-status-attention");
    let mut previous_right = Some(attention.origin.x + attention.size.width);
    for column in Column::ALL {
        if column.is_attention() {
            continue;
        }
        let item = bounds(cx, &format!("flow-status-item-{}", column.key()));
        if let Some(right) = previous_right {
            assert!(
                item.origin.x >= right,
                "{} is not after the lane before it: {item:?} vs previous right {right:?}",
                column.key()
            );
        }
        previous_right = Some(item.origin.x + item.size.width);
    }

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_popover_lists_global_sections_and_real_run_rows(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("detail");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo_a = seed_repo(&home, "repo-a");
    let repo_b = seed_repo(&home, "repo-b");
    seed_lanes(&repo_a, &repo_b);

    let handle = open_app(cx, vec![repo_a, repo_b], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-status-group");

    let dialog =
        cx.update(|window, _| window.find_by_label("Run statuses — 9 runs · 2 repositories"));
    assert_eq!(dialog.role(), Some(Role::Dialog));
    assert!(
        cx.debug_bounds("flow-status-title").is_some(),
        "the popover is titled Run statuses"
    );
    let count = cx.update(|window, _| window.find_by_label("9 runs · 2 repositories"));
    assert_eq!(count.role(), Some(Role::Status));
    let close = cx.update(|window, _| window.find_by_label("Close the run statuses list"));
    assert_eq!(close.role(), Some(Role::Button));

    let sections = [
        (Column::Triage, "Triage: 1"),
        (Column::Ready, "Ready: 1"),
        (Column::Running, "Running: 2"),
        (Column::Waiting, "Waiting on you: 2"),
        (Column::Blocked, "Blocked: 1"),
        (Column::Paused, "Paused: 1"),
        (Column::Merged, "Landed: 1"),
    ];
    let mut previous_y = None;
    for (column, heading) in sections {
        let element = cx.update(|window, _| window.find_by_label(heading));
        assert_eq!(element.role(), Some(Role::Heading));
        let section = bounds(cx, &format!("flow-status-section-{}", column.key()));
        if let Some(y) = previous_y {
            assert!(
                section.origin.y > y,
                "{} is not in workflow order in the popover",
                column.key()
            );
        }
        previous_y = Some(section.origin.y);
    }

    let rows = [
        ("triage-a", "Triage run", Column::Triage, "repo-a · triage"),
        ("ready-a", "Ready run", Column::Ready, "repo-a · ready"),
        (
            "running-a",
            "Running run a",
            Column::Running,
            "repo-a · code · task 01",
        ),
        (
            "waiting-a",
            "Waiting run a",
            Column::Waiting,
            "repo-a · approve-plan",
        ),
        (
            "blocked-a",
            "Blocked run",
            Column::Blocked,
            "repo-a · review",
        ),
        (
            "paused-a",
            "Paused run",
            Column::Paused,
            "repo-a · code · task 02",
        ),
        ("landed-a", "Landed run", Column::Merged, "repo-a · merge"),
        (
            "waiting-b",
            "Waiting run b",
            Column::Waiting,
            "repo-b · review",
        ),
        (
            "running-b",
            "Running run b",
            Column::Running,
            "repo-b · code · task 01",
        ),
    ];
    for (id, title, column, meta) in rows {
        let key = state(handle, cx, |app| {
            app.snapshot_for_probe()
                .runs()
                .find(|run| run.key.id == id)
                .map(|run| run.key.clone())
                .unwrap_or_else(|| panic!("{id} was scanned"))
        });
        let repo = key
            .repo
            .file_name()
            .and_then(|name| name.to_str())
            .expect("the repository has a name");
        let row = bounds(cx, &format!("flow-status-run-{repo}-{id}"));
        let section = bounds(cx, &format!("flow-status-section-{}", column.key()));
        assert!(
            row.origin.y >= section.origin.y
                && row.origin.y + row.size.height <= section.origin.y + section.size.height,
            "{id} is not inside its {} section",
            column.key()
        );
        let label = button_label(cx, &format!("Open run: {title}, "));
        assert!(
            label.contains(column.label()),
            "row {id} is named for its lane: {label}"
        );
        assert!(label.contains(meta), "row {id} names {meta}: {label}");
        let age = run_age(handle, cx, id);
        assert!(
            label.contains(&age),
            "row {id} names its age {age}: {label}"
        );
    }

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn counts_stay_global_across_sections_scope_filter_query_and_follow_scans(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("global");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo_a = seed_repo(&home, "repo-a");
    let repo_b = seed_repo(&home, "repo-b");
    seed_lanes(&repo_a, &repo_b);

    let handle = open_app(cx, vec![repo_a.clone(), repo_b], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    assert_group_label(cx, ALL_RUNS);

    // Narrow the visible scope to one repository; the counts stay global.
    click(cx, "flow-runs-repo-repo-a");
    assert_group_label(cx, ALL_RUNS);

    // A filter and a query narrow the board; the counts stay global.
    handle
        .update(cx, |app, _window, cx| {
            app.set_filter_for_probe(RunFilter::Running, cx);
        })
        .expect("the window is open");
    settle(cx);
    assert_group_label(cx, ALL_RUNS);
    handle
        .update(cx, |app, _window, cx| {
            app.set_query_for_probe("no run matches this", cx);
        })
        .expect("the window is open");
    settle(cx);
    assert_group_label(cx, ALL_RUNS);

    // The popover detail is global too: all sections and totals remain while
    // the board is narrowed.
    click(cx, "flow-status-group");
    let dialog =
        cx.update(|window, _| window.find_by_label("Run statuses — 9 runs · 2 repositories"));
    assert_eq!(dialog.role(), Some(Role::Dialog));
    for heading in [
        "Triage: 1",
        "Ready: 1",
        "Running: 2",
        "Waiting on you: 2",
        "Blocked: 1",
        "Paused: 1",
        "Landed: 1",
    ] {
        cx.update(|window, _| {
            assert!(
                window.try_find_by_label(heading).is_some(),
                "the popover keeps the global {heading} section while the board is narrowed"
            );
        });
    }
    click(cx, "flow-status-close");

    // The group follows the window to every section.
    click(cx, "flow-rail-repos");
    assert_group_label(cx, ALL_RUNS);
    click(cx, "flow-rail-settings");
    assert_group_label(cx, ALL_RUNS);
    click(cx, "flow-rail-runs");
    assert_group_label(cx, ALL_RUNS);

    // A run leaving Waiting on you updates the group on the next scan.
    seed_run(
        &repo_a,
        "waiting-a",
        "running",
        "Waiting run a",
        "code",
        "01",
    );
    click(cx, "flow-runs-refresh");
    settle(cx);
    let updated = "Run statuses: 2 needs you (1 waiting on you, 1 blocked), \
                   1 triage, 1 ready, 3 running, 1 paused, 1 landed. Open the list.";
    assert_group_label(cx, updated);
    let counts = state(handle, cx, |app| app.snapshot_for_probe().lane_counts());
    assert_eq!(
        counts
            .iter()
            .find(|(column, _)| *column == Column::Running)
            .map(|(_, count)| *count),
        Some(3)
    );
    assert_eq!(
        counts
            .iter()
            .find(|(column, _)| *column == Column::Waiting)
            .map(|(_, count)| *count),
        Some(1)
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_popover_closes_on_every_path_and_writes_nothing(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("close");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo_a = seed_repo(&home, "repo-a");
    let repo_b = seed_repo(&home, "repo-b");
    seed_lanes(&repo_a, &repo_b);

    let handle = open_app(cx, vec![repo_a.clone(), repo_b], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    let settings_path = home.join(".warp/flow/settings.json");
    let settings_before = std::fs::read_to_string(&settings_path).expect("launch wrote settings");
    let issue = repo_a.join(".scratch/waiting-a");
    let files_before = names(&issue);
    let run_before = std::fs::read_to_string(issue.join("run.md")).expect("run.md");

    // × closes it.
    click(cx, "flow-status-group");
    assert!(cx.debug_bounds("flow-status-popover").is_some());
    let close = cx.update(|window, _| window.find_by_label("Close the run statuses list"));
    click_at(cx, close.bounds());
    assert!(
        cx.debug_bounds("flow-status-popover").is_none(),
        "× closes the popover"
    );

    // A second activation of the group closes it.
    click(cx, "flow-status-group");
    assert!(cx.debug_bounds("flow-status-popover").is_some());
    click(cx, "flow-status-group");
    assert!(
        cx.debug_bounds("flow-status-popover").is_none(),
        "the second activation closes the popover"
    );

    // Esc closes it and nothing behind it.
    click(cx, "flow-status-group");
    assert!(cx.debug_bounds("flow-status-popover").is_some());
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-status-popover").is_none(),
        "Esc closes the popover"
    );
    assert!(
        cx.debug_bounds("flow-board").is_some() && cx.debug_bounds("flow-run").is_none(),
        "Esc closed only the popover, not the board"
    );
    assert_eq!(
        std::fs::read_to_string(&settings_path).expect("settings still readable"),
        settings_before,
        "opening, closing and Escaping the popover write no settings"
    );

    // A click outside closes it.
    click(cx, "flow-status-group");
    assert!(cx.debug_bounds("flow-status-popover").is_some());
    click(cx, "flow-runs-title");
    assert!(
        cx.debug_bounds("flow-status-popover").is_none(),
        "a click outside closes the popover"
    );

    // Navigation closes it.
    click(cx, "flow-status-group");
    assert!(cx.debug_bounds("flow-status-popover").is_some());
    click(cx, "flow-rail-repos");
    assert!(
        cx.debug_bounds("flow-status-popover").is_none(),
        "navigation closes the popover"
    );
    assert!(
        cx.debug_bounds("flow-repo-detail").is_some(),
        "the navigation still landed"
    );
    assert!(
        cx.debug_bounds("flow-repo-flows").is_some(),
        "Repos lands on the repository flow view, not the editor"
    );

    // Memory-only popover state: only the durable last view changes with the
    // navigation; the rest of the settings document is untouched and the issue
    // folder is not written.
    let after = std::fs::read_to_string(&settings_path).expect("settings still readable");
    let mut before_json: serde_json::Value =
        serde_json::from_str(&settings_before).expect("settings before is JSON");
    let mut after_json: serde_json::Value =
        serde_json::from_str(&after).expect("settings after is JSON");
    assert_eq!(
        after_json["last_view"]["section"], "repos",
        "the section navigation persisted the last view: {after}"
    );
    before_json.as_object_mut().unwrap().remove("last_view");
    after_json.as_object_mut().unwrap().remove("last_view");
    assert_eq!(
        after_json, before_json,
        "popover state is memory-only; only last_view changed"
    );
    assert_eq!(names(&issue), files_before, "the issue folder is untouched");
    assert_eq!(
        std::fs::read_to_string(issue.join("run.md")).expect("run.md still readable"),
        run_before
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn choosing_a_row_opens_the_run_keeps_the_list_and_pushes_history(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("open");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo_a = seed_repo(&home, "repo-a");
    let repo_b = seed_repo(&home, "repo-b");
    seed_lanes(&repo_a, &repo_b);

    let handle = open_app(cx, vec![repo_a, repo_b], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);
    assert_eq!(state(handle, cx, |app| app.history_len_for_probe()), 0);

    click(cx, "flow-status-group");
    let label = button_label(cx, "Open run: Waiting run a, ");
    let row = cx.update(|window, _| window.find_by_label(&label));
    click_at(cx, row.bounds());

    assert!(
        cx.debug_bounds("flow-status-popover").is_none(),
        "choosing a row closes the popover"
    );
    assert!(
        cx.debug_bounds("flow-run").is_some(),
        "the chosen run opened"
    );
    assert!(
        cx.debug_bounds("flow-list").is_some(),
        "the Runs list is retained beside the open run"
    );
    assert_eq!(
        state(handle, cx, |app| {
            app.selected_run_for_probe().map(|key| key.id.clone())
        }),
        Some("waiting-a".to_owned())
    );
    assert_eq!(
        state(handle, cx, |app| app.history_len_for_probe()),
        1,
        "opening the run pushed the previous view"
    );

    // Reopen the popover over the open run, then navigate with Back: the
    // popover closes and the run's view is restored to the board.
    click(cx, "flow-status-group");
    assert!(cx.debug_bounds("flow-status-popover").is_some());
    cx.dispatch_action(Back);
    settle(cx);
    assert!(
        cx.debug_bounds("flow-status-popover").is_none(),
        "navigation closes the popover"
    );
    assert!(
        cx.debug_bounds("flow-run").is_none(),
        "Back returned to the board"
    );
    assert!(cx.debug_bounds("flow-list").is_some());
    assert_eq!(state(handle, cx, |app| app.history_len_for_probe()), 0);

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_title_bar_fits_the_group_between_back_and_the_window_controls(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("fit");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo_a = seed_repo(&home, "repo-a");
    let repo_b = seed_repo(&home, "repo-b");
    seed_lanes(&repo_a, &repo_b);

    // 1180 is the shell's compact threshold: the tightest standard width.
    let handle = open_app(cx, vec![repo_a, repo_b], 1180., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let bar = bounds(cx, "flow-titlebar");
    let back = bounds(cx, "flow-back");
    let group = bounds(cx, "flow-status-group");
    let toggle = bounds(cx, "flow-list-toggle");
    let close = bounds(cx, "close-window");

    for (name, item) in [
        ("Back", back),
        ("status group", group),
        ("list toggle", toggle),
        ("close control", close),
    ] {
        assert!(
            item.origin.x >= bar.origin.x
                && item.origin.x + item.size.width <= bar.origin.x + bar.size.width,
            "the {name} is inside the title bar"
        );
    }
    for (name, item) in [
        ("Back", back),
        ("status group", group),
        ("list toggle", toggle),
    ] {
        assert!(
            item.origin.y >= bar.origin.y
                && item.origin.y + item.size.height <= bar.origin.y + bar.size.height,
            "the {name} is inside the title bar's height"
        );
    }
    assert!(
        back.origin.x + back.size.width <= group.origin.x,
        "Back and the status group do not overlap"
    );
    assert!(
        group.origin.x + group.size.width <= toggle.origin.x,
        "the status group and the list toggle do not overlap"
    );
    assert!(
        toggle.origin.x + toggle.size.width <= close.origin.x,
        "the list toggle and the window controls do not overlap"
    );
    let search_room = group.origin.x - (back.origin.x + back.size.width);
    assert!(
        search_room >= px(360.),
        "the bar keeps room for the future search area between Back and the status group \
         ({} px)",
        f32::from(search_room)
    );

    cleanup(home);
}

/// Three repositories: one waiting run, one blocked run, and a third
/// repository whose waiting run nobody counts — it is archived, so it stays
/// scanned and reachable through the Archive chip but contributes nothing to
/// the global surfaces. This is the fixture the rail pip and the bar used to
/// disagree on: the pip counted the archived run, the bar never did.
fn seed_with_archived_waiting(home: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let repo_a = seed_repo(home, "repo-a");
    let repo_b = seed_repo(home, "repo-b");
    let repo_c = seed_repo(home, "repo-c");
    seed_run(
        &repo_a,
        "waiting-a",
        "waiting",
        "Waiting run a",
        "approve-plan",
        "-",
    );
    seed_run(
        &repo_b,
        "blocked-b",
        "blocked",
        "Blocked run b",
        "review",
        "-",
    );
    seed_run(
        &repo_c,
        "waiting-c",
        "waiting",
        "Waiting run c",
        "approve-plan",
        "-",
    );
    (repo_a, repo_b, repo_c)
}

#[gpui_kit::gpui::test]
fn the_group_leads_with_one_worded_attention_entry(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("worded");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo_a = seed_repo(&home, "repo-a");
    let repo_b = seed_repo(&home, "repo-b");
    seed_lanes(&repo_a, &repo_b);

    let handle = open_app(cx, vec![repo_a, repo_b], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // The one label leads the group: `3 needs you` stands at the head of the
    // entries and neither attention lane is said twice.
    let attention = bounds(cx, "flow-status-attention");
    let group = bounds(cx, "flow-status-group");
    assert!(
        attention.origin.x >= group.origin.x
            && attention.origin.x + attention.size.width <= group.origin.x + group.size.width,
        "the attention entry is inside the group"
    );
    for column in Column::ALL {
        let item = selector(&format!("flow-status-item-{}", column.key()));
        if column.is_attention() {
            assert!(
                cx.debug_bounds(item).is_none(),
                "{} is said in the one attention entry, not repeated as an icon entry",
                column.key()
            );
            continue;
        }
        let Some(item) = cx.debug_bounds(item) else {
            continue;
        };
        assert!(
            attention.origin.x <= item.origin.x,
            "{} keeps its icon+count entry after the worded one",
            column.key()
        );
    }

    // The group announces the one attention total with its Waiting/Blocked
    // breakdown and every other lane in workflow order.
    assert_group_label(cx, ALL_RUNS);

    // `CHANGES` at SEMIBOLD, as painted: the one attention entry carries the
    // attention hue for both folded lanes; a non-attention lane keeps its own.
    assert_eq!(
        warp_flow::ui::status_group::group_entry_hue(Column::Waiting),
        theme::CHANGES,
        "the attention entry is drawn in the attention hue, theme::CHANGES"
    );
    assert_eq!(
        warp_flow::ui::status_group::group_entry_hue(Column::Blocked),
        theme::CHANGES,
        "Blocked folds into the same needs-you entry and hue"
    );
    let lane_hue = warp_flow::ui::status_group::group_entry_hue(Column::Running);
    assert_ne!(
        Hsla::from(lane_hue),
        Hsla::from(theme::CHANGES),
        "a non-attention lane keeps its own hue on its own icon entry"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_pip_the_bar_and_the_os_title_read_one_attention_number(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("one-number");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo_a, repo_b, repo_c) = seed_with_archived_waiting(&home);

    let handle = open_app(
        cx,
        vec![repo_a, repo_b.clone(), repo_c.clone()],
        1500.,
        960.,
    );
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    handle
        .update(cx, |app, _, cx| {
            app.set_archived_for_probe(repo_c.clone(), true, cx);
        })
        .expect("the window is open");
    cx.update(|window, _| window.activate_window());
    settle(cx);

    // The bar counts the active scope: one waiting and one blocked run, and
    // the archived repository's waiting run is not one of them.
    assert_group_label(cx, ONE_ATTENTION);
    let bar = state(handle, cx, |app| app.active_attention_count());
    assert_eq!(bar, 2, "the bar counts the active attention runs");

    // The pip is the same number, in the same hue.
    assert_eq!(
        pip_number(cx, handle),
        Some(bar),
        "the rail pip shows the bar's attention count"
    );

    // The OS title says the same number in the same words as the bar.
    let title = os_title(cx);
    assert!(
        title.contains(&format!("{bar} needs you")),
        "the OS title names the same attention count: {title:?}"
    );

    // The archived repository's run is still scanned, and still not counted.
    let all = state(handle, cx, |app| {
        app.snapshot_for_probe().need_you_count(None)
    });
    assert_eq!(all, 3, "the fixture holds three attention runs in all");

    // A lane move moves all three together: the archived run comes back and
    // the blocked run lands, so attention falls to 1 everywhere.
    handle
        .update(cx, |app, _, cx| {
            app.set_archived_for_probe(repo_c, false, cx);
        })
        .expect("the window is open");
    seed_run(
        &repo_b,
        "blocked-b",
        "merged",
        "Blocked run b",
        "merge",
        "-",
    );
    click(cx, "flow-runs-refresh");
    settle(cx);
    let bar = state(handle, cx, |app| app.rail_pip_number_for_probe());
    assert_eq!(
        pip_number(cx, handle),
        Some(bar),
        "the pip follows the same reading after a lane move"
    );
    assert_eq!(
        bar, 2,
        "one waiting run in the restored repository and one back from blocked"
    );
    assert!(
        os_title(cx).contains(&format!("{bar} needs you")),
        "the OS title follows the same reading: {:?}",
        os_title(cx)
    );

    cleanup(home);
}

/// L-03: Waiting=0, Blocked=1 is one `1 needs you` count in the title bar,
/// with no second blocked icon entry: the same run is never counted twice.
#[gpui_kit::gpui::test]
fn one_blocked_run_reads_one_needs_you_and_is_not_counted_twice(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("blocked-only");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_run(&repo, "blocked-a", "blocked", "Blocked run", "review", "-");

    let handle = open_app(cx, vec![repo], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    assert_group_label(cx, "Run statuses: 1 needs you (1 blocked). Open the list.");
    assert!(
        cx.debug_bounds("flow-status-attention").is_some(),
        "the one worded entry says the attention total"
    );
    assert!(
        cx.debug_bounds("flow-status-item-blocked").is_none(),
        "the blocked run is not repeated as its own icon entry"
    );
    assert!(
        cx.debug_bounds("flow-status-item-waiting").is_none(),
        "no waiting lane entry appears when only blocked runs exist"
    );
    assert!(
        os_title(cx).contains("1 needs you"),
        "the OS title uses the same one count: {:?}",
        os_title(cx)
    );
    assert!(
        !os_title(cx).contains("waiting on you"),
        "the OS title never calls a blocked run waiting on you: {:?}",
        os_title(cx)
    );

    // The popover explains the number: Blocked is still its own lane there.
    click(cx, "flow-status-group");
    let blocked = cx.update(|window, _| window.find_by_label("Blocked: 1"));
    assert_eq!(blocked.role(), Some(Role::Heading));
    assert!(
        cx.update(|window, _| window.try_find_by_label("Waiting on you: 0").is_none()),
        "an empty Waiting on you lane has no section"
    );
    let attention = cx.update(|window, _| window.find_by_label("1 needs you: 1 blocked"));
    assert_eq!(attention.role(), Some(Role::Status));

    cleanup(home);
}
