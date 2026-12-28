//! Headless probe: a repository added from the list pane's Add popover reaches
//! the rail and the board without a relaunch, and one removed takes its run
//! away. The list pane is the one place repositories are managed now that the
//! Gates tab is gone (ADR-0015).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use gpui::{
    Modifiers, MouseButton, Point, TestAppContext, VisualTestContext, WindowHandle, px, size,
};
use gpui_kit::test::TestQueryExt as _;
use warp_flow::app::Launch;
use warp_flow::host::Host;
use warp_flow::store;
use warp_flow::theme;
use warp_flow::ui::window::FlowApp;

/// `HOME` is process-global and the settings file lives under it.
static HOME_LOCK: Mutex<()> = Mutex::new(());

fn hold_home() -> MutexGuard<'static, ()> {
    HOME_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn scratch_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!(
        "warpflow-repo-refresh-probe-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: the probe holds HOME_LOCK for its whole scenario.
    unsafe { std::env::set_var("HOME", &home) };
    home
}

/// A committed repository with one issue folder, under `name`.
fn seed_repo(home: &Path, name: &str, run: &str) -> PathBuf {
    let repo = home.join(name);
    let issue = repo.join(".scratch").join(run);
    std::fs::create_dir_all(issue.join("issues")).expect("issue folder");
    std::fs::write(
        issue.join("spec.md"),
        format!("---\nstatus: ready-for-agent\n---\n\n# The {run} run\n\nBody.\n"),
    )
    .expect("spec.md");
    std::fs::write(
        warp_flow_core::layout::pinned_workflow(&issue),
        "schema = 3\nname = \"implement\"\nrevision = 1\n\n[[step]]\nid = \"code\"\n\
         kind = \"harness\"\nskill = \"code\"\nper_task = true\n",
    )
    .expect("workflow.toml");
    std::fs::write(
        issue.join("issues/01-task.md"),
        "# 01: The one task\n\n**What to build:** a thing.\n**Blocked by:** None\n\
         **Status:** ready-for-agent\n**Category:** feature\n",
    )
    .expect("task file");
    for args in [
        vec!["init", "--initial-branch=main", "--quiet"],
        vec!["config", "user.email", "probe@example.com"],
        vec!["config", "user.name", "Probe"],
        vec!["config", "commit.gpgsign", "false"],
        vec!["add", "-A"],
        vec!["commit", "--quiet", "-m", "issue"],
    ] {
        let status = std::process::Command::new("git")
            .args(&args)
            .current_dir(&repo)
            .env("GIT_TERMINAL_PROMPT", "0")
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?} failed");
    }
    repo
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
            page.set_filter_for_probe(store::RunFilter::All, cx);
        });
    });
    handle
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..6 {
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));
    }
}

fn selector(name: &str) -> &'static str {
    Box::leak(name.to_string().into_boxed_str())
}

fn repo_count(handle: &WindowHandle<FlowApp>, cx: &mut VisualTestContext) -> usize {
    handle
        .read_with(cx, |app, _| app.settings_for_probe().repos.len())
        .expect("the window is open")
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
fn bounds(cx: &mut VisualTestContext, name: &str) -> gpui::Bounds<gpui::Pixels> {
    cx.debug_bounds(selector(name))
        .unwrap_or_else(|| panic!("{name} is missing from the frame"))
}

fn center(cx: &mut VisualTestContext, name: &str) -> Point<gpui::Pixels> {
    let bounds = bounds(cx, name);
    Point {
        x: bounds.origin.x + bounds.size.width / 2.,
        y: bounds.origin.y + bounds.size.height / 2.,
    }
}

fn has_label(cx: &mut VisualTestContext, label: &str) -> bool {
    cx.update(|window, _| window.try_find_by_label(label).is_some())
}

/// Every accessible label on screen, for a failure message that says what the
/// frame actually carried.
fn labels(cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|window, _| {
        window
            .elements()
            .iter()
            .filter_map(|element| element.label().map(str::to_owned))
            .collect()
    })
}

fn right_click(cx: &mut VisualTestContext, name: &str) {
    let at = center(cx, name);
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    settle(cx);
}

fn git(repo: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(args)
        .current_dir(repo)
        .env("GIT_TERMINAL_PROMPT", "0")
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?} failed");
}

fn commit_all(repo: &Path, message: &str) {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "--quiet", "-m", message]);
}

fn mark_waiting(repo: &Path, run: &str) {
    let issue = repo.join(".scratch").join(run);
    std::fs::write(
        issue.join("run.md"),
        format!(
            "---\nissue: {run}\nworkflow: implement\nrevision: 1\nstep: approve-result\n\
             status: waiting\n---\n\n# Run: implement\n"
        ),
    )
    .expect("run.md");
    commit_all(repo, "waiting run");
}

fn open_repos(cx: &mut VisualTestContext) {
    click(cx, "flow-rail-repos");
    assert!(cx.debug_bounds("flow-list").is_some());
}

fn save_settings(favorites: Vec<PathBuf>, archived: Vec<PathBuf>) {
    let settings = store::Settings {
        favorites,
        archived,
        ..store::Settings::default()
    };
    settings.save();
}

#[gpui_kit::gpui::test]
fn a_repository_added_in_the_screen_reaches_the_board_at_once(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("add");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let first = seed_repo(&home, "repo-a", "alpha-run");
    let second = seed_repo(&home, "repo-b", "beta-run");

    let handle = open_app(cx, vec![first.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // only the first repository's run is on the board
    assert!(cx.debug_bounds("flow-card-repo-a-alpha-run").is_some());
    assert!(
        cx.debug_bounds("flow-card-repo-b-beta-run").is_none(),
        "the second repository is not known yet"
    );

    // select the first run, then open the repository section from the rail:
    // Repos opens the repository flow view
    click(cx, "flow-card-repo-a-alpha-run");
    click(cx, "flow-rail-repos");
    assert!(
        cx.debug_bounds("flow-repo-flows").is_some(),
        "the repository flow view is showing"
    );
    handle
        .update(cx, |app, _window, cx| {
            app.add_repository_for_probe(second.clone(), cx)
        })
        .expect("the window is open")
        .expect("the repository is added");
    settle(cx);

    // the add also moved the window's selection, the way clicking the row
    // would: the list's row, the detail's head and the board's filter are one
    // value, and the board now shows the repository just added
    let selected = handle
        .read_with(cx, |app, _| {
            app.selected_repo_for_probe().map(Path::to_path_buf)
        })
        .expect("the window is open");
    assert_eq!(
        selected.as_deref(),
        Some(second.as_path()),
        "the window selected the repository the screen added"
    );

    // a row clicked in the same list moves the workflow editor with the head:
    // the two views read one selection
    click(cx, "flow-repo-repo-a");
    let selected = handle
        .read_with(cx, |app, _| {
            app.selected_repo_for_probe().map(Path::to_path_buf)
        })
        .expect("the window is open");
    assert_eq!(selected.as_deref(), Some(first.as_path()));
    click(cx, "flow-repo-repo-b");

    click(cx, "flow-rail-runs");
    // The board fills the detail pane, so the run opened before the trip
    // through Repos is closed before reading the board it covers.
    if cx.debug_bounds("flow-run-back").is_some() {
        click(cx, "flow-run-back");
    }
    assert!(
        cx.debug_bounds("flow-card-repo-b-beta-run").is_some(),
        "the added repository's run is on the board"
    );
    assert!(
        cx.debug_bounds("flow-card-repo-a-alpha-run").is_none(),
        "the board is filtered to the repository the add selected"
    );
    let scanned = handle
        .read_with(cx, |app, _| app.settings_for_probe().repos.len())
        .expect("the window is open");
    assert_eq!(scanned, 2, "the window's settings name both repositories");

    // and the same file the next launch reads
    let on_disk = store::Settings::load();
    assert_eq!(on_disk.repos.len(), 2);

    // removing it takes its run off the board and closes its screen
    click(cx, "flow-card-repo-b-beta-run");
    click(cx, "flow-rail-repos");
    handle
        .update(cx, |app, _window, cx| {
            app.remove_repository_for_probe(&second, cx)
        })
        .expect("the window is open")
        .expect("the repository is forgotten");
    settle(cx);

    let (screen, selected) = handle
        .read_with(cx, |app, _| {
            (
                app.screen_for_probe(),
                app.selected_run_for_probe().map(|key| key.id.clone()),
            )
        })
        .expect("the window is open");
    assert_eq!(
        screen,
        Some(warp_flow::ui::screens::Screen::RepoFlows),
        "the Repos route stays on its flow view when the removed run leaves the scan"
    );
    assert_eq!(selected, None, "and nothing keeps it selected");
    // the run column is the Runs section's, so walk back to it before reading
    // which rows the scan holds
    click(cx, "flow-rail-runs");
    assert!(
        cx.debug_bounds("flow-card-repo-b-beta-run").is_none(),
        "the removed repository's card is gone"
    );
    assert!(
        cx.debug_bounds("flow-card-repo-a-alpha-run").is_some(),
        "the other repository is untouched"
    );
    assert_eq!(store::Settings::load().repos.len(), 1);

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn forgetting_a_repository_takes_a_second_click(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("forget");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let first = seed_repo(&home, "repo-a", "alpha-run");
    let second = seed_repo(&home, "repo-b", "beta-run");

    let handle = open_app(cx, vec![first, second]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    // the repositories are the Repos section's list: Runs has the runs
    click(cx, "flow-rail-repos");

    // both rows sit in the configured order, and neither is armed
    assert!(cx.debug_bounds("flow-repo-repo-a").is_some());
    assert!(cx.debug_bounds("flow-repo-repo-b").is_some());
    assert!(cx.debug_bounds("flow-list-forget-0").is_some());
    assert!(
        cx.debug_bounds("flow-list-forget-armed-0").is_none(),
        "no row starts armed"
    );

    // the first press only arms the row: it is the second that forgets
    click(cx, "flow-list-forget-0");
    assert!(
        cx.debug_bounds("flow-list-forget-armed-0").is_some(),
        "the press armed the row instead of acting"
    );
    assert!(
        cx.debug_bounds("flow-repo-repo-a").is_some(),
        "an armed row is still in the list"
    );
    assert_eq!(
        repo_count(&handle, cx),
        2,
        "the arming press leaves the window's settings alone"
    );
    assert_eq!(
        store::Settings::load().repos.len(),
        2,
        "and the arming press writes nothing to disk"
    );
    let selected = handle
        .read_with(cx, |app, _| {
            app.selected_repo_for_probe().map(Path::to_path_buf)
        })
        .expect("the window is open");
    assert_eq!(
        selected, None,
        "the arming press is the affordance's own: it does not also select the row"
    );

    // the second press goes through the window's one remove path
    click(cx, "flow-list-forget-armed-0");
    assert_eq!(
        repo_count(&handle, cx),
        1,
        "the confirmed press forgot the repository"
    );
    assert_eq!(
        store::Settings::load().repos.len(),
        1,
        "the settings file the next launch reads names one repository"
    );
    assert!(
        cx.debug_bounds("flow-repo-repo-a").is_none(),
        "the forgotten repository's row is gone from the list"
    );
    assert!(
        cx.debug_bounds("flow-repo-repo-b").is_some(),
        "the other repository's row is untouched"
    );
    assert!(
        cx.debug_bounds("flow-list-forget-armed-0").is_none(),
        "nothing stays armed after the forget"
    );

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn a_press_anywhere_else_disarms_a_forget(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("disarm");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let first = seed_repo(&home, "repo-a", "alpha-run");
    let second = seed_repo(&home, "repo-b", "beta-run");

    let handle = open_app(cx, vec![first, second]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-rail-repos");

    click(cx, "flow-list-forget-0");
    assert!(
        cx.debug_bounds("flow-list-forget-armed-0").is_some(),
        "the first press armed the row"
    );

    // a press elsewhere in the repository view takes the arm back without
    // removing anything or navigating away
    click(cx, "flow-repo-flows-facts");
    assert!(
        cx.debug_bounds("flow-list-forget-armed-0").is_none(),
        "the press elsewhere disarmed the row"
    );
    assert!(
        cx.debug_bounds("flow-list-forget-0").is_some(),
        "the affordance is quiet again"
    );
    assert_eq!(repo_count(&handle, cx), 2, "nothing was forgotten");
    assert_eq!(store::Settings::load().repos.len(), 2);
    assert!(cx.debug_bounds("flow-repo-repo-a").is_some());

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn the_repository_list_filters_by_attention_favorites_and_archive(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("triage-filters");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let waiting = seed_repo(&home, "repo-waiting", "waiting-run");
    mark_waiting(&waiting, "waiting-run");
    let clean = seed_repo(&home, "repo-clean", "clean-run");
    let archived = seed_repo(&home, "repo-archived", "archived-run");
    let dirty = seed_repo(&home, "repo-dirty", "dirty-run");
    std::fs::write(dirty.join("dirty.txt"), "not committed").expect("dirty file");
    save_settings(vec![clean.clone()], vec![archived.clone()]);

    let handle = open_app(
        cx,
        vec![
            waiting.clone(),
            clean.clone(),
            archived.clone(),
            dirty.clone(),
        ],
    );
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_repos(cx);

    assert!(
        !has_label(cx, "2 of 3 needs you · 1 dirty · 0 flows"),
        "the Repos list no longer repeats aggregates in a summary line"
    );
    for label in ["All, 3", "Repos with work, 2", "Favorites, 1", "Archive, 1"] {
        assert!(has_label(cx, label), "the chip {label:?} is on screen");
    }
    assert!(has_label(cx, "Sort repositories: Attention first"));
    assert!(cx.debug_bounds("flow-repo-repo-waiting").is_some());
    assert!(cx.debug_bounds("flow-repo-repo-clean").is_some());
    assert!(cx.debug_bounds("flow-repo-repo-dirty").is_some());
    assert!(
        cx.debug_bounds("flow-repo-repo-archived").is_none(),
        "archived rows stay out of All"
    );

    click(cx, "flow-list-filter-attention");
    assert!(cx.debug_bounds("flow-repo-repo-waiting").is_some());
    assert!(cx.debug_bounds("flow-repo-repo-dirty").is_some());
    assert!(cx.debug_bounds("flow-repo-repo-clean").is_none());
    assert!(cx.debug_bounds("flow-repo-repo-archived").is_none());

    click(cx, "flow-list-filter-archive");
    assert!(cx.debug_bounds("flow-repo-repo-archived").is_some());
    assert!(cx.debug_bounds("flow-repo-repo-waiting").is_none());

    click(cx, "flow-list-filter-favorites");
    assert!(cx.debug_bounds("flow-repo-repo-clean").is_some());
    assert!(cx.debug_bounds("flow-repo-repo-waiting").is_none());

    // Warp Station's segmented scope is single-select: pressing the active
    // Favorites segment leaves it for All.
    click(cx, "flow-list-filter-favorites");
    assert!(cx.debug_bounds("flow-repo-repo-waiting").is_some());
    assert!(cx.debug_bounds("flow-repo-repo-dirty").is_some());
    assert!(cx.debug_bounds("flow-repo-repo-clean").is_some());
    assert!(
        cx.debug_bounds("flow-repo-repo-archived").is_none(),
        "leaving Favorites for All keeps archived rows out"
    );

    click(cx, "flow-list-filter-all");
    assert!(cx.debug_bounds("flow-repo-repo-waiting").is_some());
    assert!(cx.debug_bounds("flow-repo-repo-archived").is_none());
}

#[gpui_kit::gpui::test]
fn the_repository_list_sorts_attention_first_and_by_name(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("triage-sort");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let clean = seed_repo(&home, "aaa-clean", "clean-run");
    let waiting = seed_repo(&home, "bbb-waiting", "waiting-run");
    mark_waiting(&waiting, "waiting-run");

    let handle = open_app(cx, vec![clean.clone(), waiting.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_repos(cx);

    assert!(
        bounds(cx, "flow-repo-bbb-waiting").origin.y < bounds(cx, "flow-repo-aaa-clean").origin.y,
        "attention first puts the waiting repo above the clean one"
    );

    click(cx, "flow-list-sort-trigger");
    assert!(cx.debug_bounds("flow-list-sort-menu").is_some());
    assert!(has_label(cx, "Sort repositories: Attention first"));
    click(cx, "flow-list-sort-name");
    assert!(cx.debug_bounds("flow-list-sort-menu").is_none());
    assert!(has_label(cx, "Sort repositories: Name"));
    assert!(
        bounds(cx, "flow-repo-aaa-clean").origin.y < bounds(cx, "flow-repo-bbb-waiting").origin.y,
        "name order puts the clean repo above the waiting one"
    );

    // The chosen sort is remembered in settings.json beside favorites and
    // archive, and a fresh app opens on it.
    let on_disk: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(home.join(".warp/flow/settings.json")).expect("settings.json"),
    )
    .expect("settings.json is JSON");
    assert_eq!(
        on_disk["repo_sort"], "name",
        "the chosen sort is written to settings.json"
    );
    assert_eq!(store::Settings::load().repo_sort, store::RepoSort::Name);
    // Close this window and reopen from a fresh context: the second app reads
    // the settings file the first one wrote.
    let mut outer = cx.cx.clone();
    let _ = handle;

    let reopened = open_app(&mut outer, vec![clean.clone(), waiting.clone()]);
    let cx = VisualTestContext::from_window(reopened.into(), &outer).into_mut();
    settle(cx);
    open_repos(cx);
    assert!(
        has_label(cx, "Sort repositories: Name"),
        "a restarted app opens on the remembered sort: {:?}",
        labels(cx)
    );
    assert!(
        bounds(cx, "flow-repo-aaa-clean").origin.y < bounds(cx, "flow-repo-bbb-waiting").origin.y,
        "the remembered sort orders the list on launch"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// An older settings document that predates the sort key still loads, and
/// reads the default Attention first.
#[gpui_kit::gpui::test]
fn an_older_settings_document_without_repo_sort_reads_attention_first(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("triage-sort-old");
    let settings_path = home.join(".warp/flow/settings.json");
    std::fs::create_dir_all(settings_path.parent().expect("settings dir")).expect("settings dir");
    std::fs::write(
        &settings_path,
        r#"{"schema_version":1,"repos":[],"reduce_motion":false,"favorites":[],"archived":[]}"#,
    )
    .expect("old settings.json");

    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    assert_eq!(
        store::Settings::load().repo_sort,
        store::RepoSort::AttentionFirst,
        "a document without the sort key reads the default"
    );

    let clean = seed_repo(&home, "aaa-clean", "clean-run");
    let waiting = seed_repo(&home, "bbb-waiting", "waiting-run");
    mark_waiting(&waiting, "waiting-run");
    let handle = open_app(cx, vec![clean.clone(), waiting.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_repos(cx);
    assert!(has_label(cx, "Sort repositories: Attention first"));
    assert!(
        bounds(cx, "flow-repo-bbb-waiting").origin.y < bounds(cx, "flow-repo-aaa-clean").origin.y,
        "attention first is the sort an older document opens on"
    );

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn a_repository_row_menu_archives_copies_and_opens_flows(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("triage-menu");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let first = seed_repo(&home, "repo-a", "alpha-run");
    let second = seed_repo(&home, "repo-b", "beta-run");

    let handle = open_app(cx, vec![first.clone(), second.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_repos(cx);

    right_click(cx, "flow-repo-repo-a");
    assert!(cx.debug_bounds("flow-repo-menu").is_some());
    for selector in [
        "flow-repo-menu-open-station",
        "flow-repo-menu-open-flows",
        "flow-repo-menu-copy-path",
        "flow-repo-menu-archive",
        "flow-repo-menu-remove",
    ] {
        assert!(
            cx.debug_bounds(selector).is_some(),
            "the row menu offers {selector}"
        );
    }
    // The row's Open in verb carries the one name the repository page's
    // Open in card uses.
    assert!(
        cx.debug_bounds("flow-repo-menu-open-station").is_some(),
        "the row menu's Open in Station row is present"
    );

    click(cx, "flow-repo-menu-copy-path");
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(
        copied.as_deref(),
        Some(first.to_string_lossy().as_ref()),
        "Copy folder path writes the repository folder"
    );

    right_click(cx, "flow-repo-repo-a");
    click(cx, "flow-repo-menu-archive");
    let archived = handle
        .read_with(cx, |app, _| app.settings_for_probe().archived.clone())
        .expect("window open");
    assert_eq!(archived, vec![first.clone()]);
    assert_eq!(
        store::Settings::load().archived,
        vec![first.clone()],
        "Archive is persisted in settings"
    );
    assert!(
        cx.debug_bounds("flow-repo-repo-a").is_none(),
        "an archived row leaves All"
    );
    assert!(has_label(cx, "Archive, 1"));

    click(cx, "flow-list-filter-archive");
    assert!(cx.debug_bounds("flow-repo-repo-a").is_some());
    right_click(cx, "flow-repo-repo-a");
    assert!(cx.debug_bounds("flow-repo-menu-archive").is_some());
    click(cx, "flow-repo-menu-archive");
    assert!(
        handle
            .read_with(cx, |app, _| app.settings_for_probe().archived.is_empty())
            .expect("window open"),
        "Restore removes the archive marker"
    );
    assert!(store::Settings::load().archived.is_empty());
    assert!(cx.debug_bounds("flow-repo-repo-a").is_none());

    click(cx, "flow-list-filter-all");
    assert!(cx.debug_bounds("flow-repo-repo-a").is_some());
    right_click(cx, "flow-repo-repo-a");
    click(cx, "flow-repo-menu-open-flows");
    assert!(
        cx.debug_bounds("flow-repo-flows").is_some(),
        "Open flows lands on the repository flow view"
    );
}

#[gpui_kit::gpui::test]
fn removing_a_repository_from_the_row_menu_takes_two_presses(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("triage-remove");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let first = seed_repo(&home, "repo-a", "alpha-run");
    let second = seed_repo(&home, "repo-b", "beta-run");

    let handle = open_app(cx, vec![first.clone(), second.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_repos(cx);

    right_click(cx, "flow-repo-repo-b");
    click(cx, "flow-repo-menu-remove");
    assert!(cx.debug_bounds("flow-repo-menu").is_some());
    assert_eq!(
        handle
            .read_with(cx, |app, _| app.settings_for_probe().repos.clone())
            .expect("window open")
            .len(),
        2,
        "the first press only arms the removal"
    );
    click(cx, "flow-repo-menu-remove");
    assert!(cx.debug_bounds("flow-repo-menu").is_none());
    let repos = handle
        .read_with(cx, |app, _| app.settings_for_probe().repos.clone())
        .expect("window open");
    assert_eq!(repos, vec![first]);
    assert!(cx.debug_bounds("flow-repo-repo-b").is_none());
}

#[gpui_kit::gpui::test]
fn the_repository_list_takes_keys_and_opens_the_row_menu(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("triage-keys");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let waiting = seed_repo(&home, "repo-b", "waiting-run");
    mark_waiting(&waiting, "waiting-run");
    let clean = seed_repo(&home, "repo-a", "clean-run");

    let handle = open_app(cx, vec![clean.clone(), waiting.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_repos(cx);

    let focus = handle
        .read_with(cx, |app, _| app.runs_list_focus_handle())
        .expect("window open");
    cx.update(|window, cx| window.focus(&focus, cx));
    settle(cx);
    cx.simulate_keystrokes("down");
    settle(cx);
    cx.simulate_keystrokes("menu");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-repo-menu").is_some(),
        "the Menu key opens the cursor row's context menu"
    );
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(cx.debug_bounds("flow-repo-menu").is_none());

    cx.update(|window, cx| window.focus(&focus, cx));
    settle(cx);
    cx.simulate_keystrokes("home");
    settle(cx);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-repo-flows").is_some(),
        "Enter opens the cursor repository's flows"
    );
    assert_eq!(
        handle
            .read_with(cx, |app, _| app
                .selected_repo_for_probe()
                .map(Path::to_path_buf))
            .expect("window open"),
        Some(waiting),
        "the cursor row was the waiting repository sorted first"
    );
}

#[gpui_kit::gpui::test]
fn the_repository_list_is_reachable_from_the_detail_pane(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("triage-pane-nav");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a", "alpha-run");
    let handle = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_repos(cx);

    let focus = handle
        .read_with(cx, |app, _| app.board_focus_handle())
        .expect("window open");
    cx.update(|window, cx| window.focus(&focus, cx));
    settle(cx);
    cx.simulate_keystrokes("left");
    settle(cx);
    cx.simulate_keystrokes("down");
    settle(cx);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-repo-flows").is_some(),
        "Left reaches the list, Down picks its first row, Enter opens its flows"
    );
    assert_eq!(
        handle
            .read_with(cx, |app, _| app
                .selected_repo_for_probe()
                .map(Path::to_path_buf))
            .expect("window open"),
        Some(repo)
    );
}

#[gpui_kit::gpui::test]
fn the_runs_sidebar_shows_active_summary_filters_and_shared_state(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("runs-triage");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let waiting = seed_repo(&home, "repo-waiting", "waiting-run");
    mark_waiting(&waiting, "waiting-run");
    let clean = seed_repo(&home, "repo-clean", "clean-run");
    let archived = seed_repo(&home, "repo-archived", "archived-run");
    let dirty = seed_repo(&home, "repo-dirty", "dirty-run");
    std::fs::write(dirty.join("dirty.txt"), "not committed").expect("dirty file");
    save_settings(vec![clean.clone()], vec![archived.clone()]);

    let handle = open_app(
        cx,
        vec![
            waiting.clone(),
            clean.clone(),
            archived.clone(),
            dirty.clone(),
        ],
    );
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    assert!(
        has_label(cx, "1 of 3 needs you · 3 runs · 1 dirty"),
        "the Runs summary counts active repos, attention, runs and dirty"
    );
    // The Runs scope row is Warp Station's: All, Repos with work, Favorites,
    // Archive in one row, no caption, each count as its own badge. The chips
    // still scope the repository list and never narrow the board's cards.
    for label in ["All, 3", "Repos with work, 2", "Favorites, 1", "Archive, 1"] {
        assert!(has_label(cx, label), "the Runs chip {label:?} is on screen");
    }
    for absent in [
        "Repositories:",
        "All repositories, 3",
        "Repos with work 2",
        "Repos with work repositories",
    ] {
        assert!(
            !has_label(cx, absent),
            "the Runs scope control no longer spells {absent:?}"
        );
    }
    assert!(
        cx.debug_bounds("flow-runs-filter-attention").is_some(),
        "the Runs list carries the Repos with work chip"
    );
    assert!(
        has_label(cx, "All Repos, 3 runs, 1 waiting on you, 2 ready"),
        "All Repos counts only active runs"
    );
    assert!(
        has_label(
            cx,
            "Run statuses: 1 needs you (1 waiting on you), 2 ready. Open the list."
        ),
        "the titlebar status excludes the archived repository"
    );
    assert!(
        cx.debug_bounds("flow-card-repo-waiting-waiting-run")
            .is_some()
    );
    assert!(
        cx.debug_bounds("flow-card-repo-archived-archived-run")
            .is_none(),
        "an archived repository contributes no card to All Repos"
    );
    assert!(cx.debug_bounds("flow-runs-repo-repo-archived").is_none());
    assert!(cx.debug_bounds("flow-runs-repo-dirty-repo-dirty").is_some());
    assert!(
        cx.debug_bounds("flow-runs-repo-dirty-repo-clean").is_none(),
        "the dirty marker appears only on an uncommitted tree"
    );
    assert!(
        has_label(
            cx,
            "repo-dirty, 1 run, 1 ready, uncommitted, not a favorite"
        ),
        "the dirty row names its reason"
    );

    // A Runs chip narrows the repository rows and never the board's cards: a
    // repository it hides leaves the list but keeps its card in its row.
    assert!(
        cx.debug_bounds("flow-card-repo-clean-clean-run").is_some(),
        "the clean repository's card is on the board before a chip"
    );
    click(cx, "flow-runs-filter-archive");
    assert!(cx.debug_bounds("flow-runs-repo-repo-archived").is_some());
    assert!(cx.debug_bounds("flow-runs-repo-repo-waiting").is_none());
    click(cx, "flow-runs-filter-favorites");
    assert!(cx.debug_bounds("flow-runs-repo-repo-clean").is_some());
    assert!(cx.debug_bounds("flow-runs-repo-repo-dirty").is_none());
    assert!(cx.debug_bounds("flow-runs-repo-repo-waiting").is_none());
    click(cx, "flow-runs-filter-attention");
    assert!(cx.debug_bounds("flow-runs-repo-repo-waiting").is_some());
    assert!(cx.debug_bounds("flow-runs-repo-repo-dirty").is_some());
    assert!(cx.debug_bounds("flow-runs-repo-repo-clean").is_none());
    assert!(
        cx.debug_bounds("flow-card-repo-dirty-dirty-run").is_some(),
        "the scope chip leaves the board's cards alone"
    );
    assert!(
        cx.debug_bounds("flow-card-repo-waiting-waiting-run")
            .is_some(),
        "a repository the list hides keeps its run on the board"
    );

    click(cx, "flow-runs-sort-trigger");
    assert!(cx.debug_bounds("flow-runs-sort-menu").is_some());
    assert!(has_label(cx, "Sort: Attention first"));
    click(cx, "flow-runs-sort-name");
    assert!(has_label(cx, "Sort: Name"));
    assert!(
        !has_label(cx, "Sort repositories:"),
        "the Runs trigger names its own sort without a separate caption: {:?}",
        labels(cx)
    );

    // The filter and sort are shared with Repositories.
    open_repos(cx);
    assert!(cx.debug_bounds("flow-repo-repo-waiting").is_some());
    assert!(cx.debug_bounds("flow-repo-repo-dirty").is_some());
    assert!(cx.debug_bounds("flow-repo-repo-clean").is_none());
    assert!(has_label(cx, "Sort repositories: Name"));
    click(cx, "flow-list-filter-all");
    click(cx, "flow-rail-runs");
    assert!(cx.debug_bounds("flow-runs-repo-repo-waiting").is_some());
    assert!(cx.debug_bounds("flow-runs-repo-repo-archived").is_none());
    assert!(
        cx.debug_bounds("flow-card-repo-dirty-dirty-run").is_some(),
        "returning to All leaves every card where it was"
    );
}

#[gpui_kit::gpui::test]
fn the_runs_sidebar_sorts_attention_first_and_by_name(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("runs-triage-sort");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let clean = seed_repo(&home, "aaa-clean", "clean-run");
    let waiting = seed_repo(&home, "bbb-waiting", "waiting-run");
    mark_waiting(&waiting, "waiting-run");

    let handle = open_app(cx, vec![clean.clone(), waiting.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    assert!(
        bounds(cx, "flow-runs-repo-bbb-waiting").origin.y
            < bounds(cx, "flow-runs-repo-aaa-clean").origin.y,
        "attention first puts the waiting repo above the clean one"
    );
    click(cx, "flow-runs-sort-trigger");
    click(cx, "flow-runs-sort-name");
    assert!(
        bounds(cx, "flow-runs-repo-aaa-clean").origin.y
            < bounds(cx, "flow-runs-repo-bbb-waiting").origin.y,
        "name order puts the clean repo above the waiting one"
    );
}

#[gpui_kit::gpui::test]
fn a_runs_row_menu_archives_globally_and_opens_flows(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("runs-triage-menu");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let waiting = seed_repo(&home, "repo-a", "waiting-run");
    mark_waiting(&waiting, "waiting-run");
    let clean = seed_repo(&home, "repo-b", "beta-run");

    let handle = open_app(cx, vec![waiting.clone(), clean.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    assert!(has_label(
        cx,
        "Run statuses: 1 needs you (1 waiting on you), 1 ready. Open the list."
    ));
    assert!(cx.debug_bounds("flow-card-repo-a-waiting-run").is_some());
    assert!(cx.debug_bounds("flow-card-repo-b-beta-run").is_some());

    right_click(cx, "flow-runs-repo-repo-a");
    assert!(cx.debug_bounds("flow-repo-menu").is_some());
    for selector in [
        "flow-repo-menu-open-station",
        "flow-repo-menu-open-flows",
        "flow-repo-menu-copy-path",
        "flow-repo-menu-archive",
        "flow-repo-menu-remove",
    ] {
        assert!(
            cx.debug_bounds(selector).is_some(),
            "the Runs row menu offers {selector}"
        );
    }
    assert!(
        cx.debug_bounds("flow-repo-menu-open-station").is_some(),
        "the Runs row menu's Open in Station row is present"
    );
    click(cx, "flow-repo-menu-archive");
    assert_eq!(
        store::Settings::load().archived,
        vec![waiting.clone()],
        "the Runs row menu writes the same persisted archive"
    );
    assert!(
        cx.debug_bounds("flow-runs-repo-repo-a").is_none(),
        "the archived row leaves All"
    );
    assert!(
        cx.debug_bounds("flow-card-repo-a-waiting-run").is_none(),
        "the archived repository leaves the All Repos board"
    );
    assert!(cx.debug_bounds("flow-card-repo-b-beta-run").is_some());
    assert!(has_label(cx, "All Repos, 1 run, 1 ready"));
    assert!(has_label(cx, "Run statuses: 1 ready. Open the list."));

    click(cx, "flow-runs-filter-archive");
    assert!(cx.debug_bounds("flow-runs-repo-repo-a").is_some());
    click(cx, "flow-runs-repo-repo-a");
    assert!(
        cx.debug_bounds("flow-card-repo-a-waiting-run").is_some(),
        "selecting an archived repository from Archive still scopes the board to its runs"
    );
    right_click(cx, "flow-runs-repo-repo-a");
    click(cx, "flow-repo-menu-archive");
    assert!(
        store::Settings::load().archived.is_empty(),
        "Restore removes the archive marker"
    );
    assert!(
        cx.debug_bounds("flow-runs-repo-repo-a").is_none(),
        "the restored row leaves the Archive filter"
    );
    click(cx, "flow-runs-filter-all");
    assert!(cx.debug_bounds("flow-runs-repo-repo-a").is_some());
    assert!(cx.debug_bounds("flow-card-repo-a-waiting-run").is_some());
    assert!(has_label(
        cx,
        "Run statuses: 1 needs you (1 waiting on you), 1 ready. Open the list."
    ));

    right_click(cx, "flow-runs-repo-repo-a");
    click(cx, "flow-repo-menu-open-flows");
    assert!(
        cx.debug_bounds("flow-repo-flows").is_some(),
        "Open flows from the Runs row lands on the repository flow view"
    );
    assert_eq!(
        handle
            .read_with(cx, |app, _| app
                .selected_repo_for_probe()
                .map(Path::to_path_buf))
            .expect("window open"),
        Some(waiting),
        "Open flows selects the row's repository"
    );
}

#[gpui_kit::gpui::test]
fn the_runs_sidebar_takes_the_menu_key_and_escape(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("runs-triage-keys");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let waiting = seed_repo(&home, "repo-a", "waiting-run");
    mark_waiting(&waiting, "waiting-run");
    let clean = seed_repo(&home, "repo-b", "beta-run");

    let handle = open_app(cx, vec![waiting.clone(), clean.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let focus = handle
        .read_with(cx, |app, _| app.runs_list_focus_handle())
        .expect("window open");
    cx.update(|window, cx| window.focus(&focus, cx));
    settle(cx);
    cx.simulate_keystrokes("down");
    settle(cx);
    cx.simulate_keystrokes("menu");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-repo-menu").is_some(),
        "the Menu key opens the Runs row's context menu"
    );
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(cx.debug_bounds("flow-repo-menu").is_none());

    cx.update(|window, cx| window.focus(&focus, cx));
    settle(cx);
    cx.simulate_keystrokes("home");
    settle(cx);
    cx.simulate_keystrokes("down");
    settle(cx);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert_eq!(
        handle
            .read_with(cx, |app, _| app
                .selected_repo_for_probe()
                .map(Path::to_path_buf))
            .expect("window open"),
        Some(waiting),
        "Enter selects the waiting repository sorted first"
    );
}
