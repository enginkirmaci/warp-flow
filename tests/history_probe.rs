//! Headless probe for the Back stack and title-bar Back shell: opening,
//! closing, tabs, sections and a scope change push the view being left; Back
//! and `Alt+←` pop exactly one entry and restore section, run, tab, scope,
//! filter, query, list visibility, per-run selections and scroll; typing,
//! filtering and scrolling never push.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use gpui::{
    Bounds, Modifiers, Pixels, Point, Role, ScrollDelta, ScrollEvent, ScrollSource, TestAppContext,
    TouchPhase, VisualTestContext, WindowHandle, px, size,
};
use gpui_kit::test::TestQueryExt as _;
use warp_flow::app::Launch;
use warp_flow::host::Host;
use warp_flow::store::RunFilter;
use warp_flow::theme;
use warp_flow::ui::screens::Screen;
use warp_flow::ui::view_state::{RailView, RunTab, ViewState};
use warp_flow::ui::window::{FlowApp, Section};

/// `HOME` is process-global and the settings document resolves from it, so a
/// scenario holds the lock for its whole run.
static HOME_LOCK: Mutex<()> = Mutex::new(());

fn hold_home() -> MutexGuard<'static, ()> {
    HOME_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn scratch_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!(
        "warpflow-history-probe-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: the probe holds HOME_LOCK for its whole scenario.
    unsafe { std::env::set_var("HOME", &home) };
    home
}

fn seed_repo(home: &Path, name: &str) -> PathBuf {
    let repo = home.join(name);
    std::fs::create_dir_all(repo.join(".scratch")).expect("repository folder");
    repo
}

/// Write one real repository flow through the engine's path rule.
fn seed_flow(repo: &Path, flow: &warp_flow_core::flows::FlowRef, name: &str, step: &str) {
    let path = warp_flow_core::flows::flow_path(repo, flow);
    std::fs::create_dir_all(path.parent().expect("flow folder")).expect("flow folder");
    std::fs::write(
        &path,
        format!(
            "schema = 3\nname = \"{name}\"\nrevision = 1\n\n[[step]]\nid = \"{step}\"\n\
             kind = \"harness\"\nskill = \"code\"\n"
        ),
    )
    .expect("flow file");
}

/// One scanned run under `repo`: a real spec and run record, a one-step pinned
/// workflow, and a card in the run column.
fn seed_run(repo: &Path, id: &str, status: &str, step: &str) {
    let dir = repo.join(".scratch").join(id);
    std::fs::create_dir_all(&dir).expect("issue folder");
    std::fs::write(
        dir.join("spec.md"),
        format!("---\nstatus: ready-for-agent\n---\n\n# Run {id}\n\nBody.\n"),
    )
    .expect("spec.md");
    std::fs::write(
        warp_flow_core::layout::pinned_workflow(&dir),
        format!(
            "schema = 3\nname = \"implement\"\nrevision = 1\n\n[[step]]\nid = \"{step}\"\n\
             kind = \"harness\"\nskill = \"code\"\nper_task = false\n"
        ),
    )
    .expect("workflow.toml");
    std::fs::write(
        dir.join("run.md"),
        format!(
            "---\nissue: {id}\nworkflow: implement\nrevision: 1\nstep: {step}\n\
             status: {status}\nstarted: 2026-11-21 11:00\nupdated: 2026-11-21 12:00\n---\n\
             # Run: implement\n\n**Issue:** `{id}`\n\n**Workflow:** `implement` revision 1\n\n\
             ## Log\n\n| Step | Task | Attempt | Outcome | At |\n\
             | --- | --- | --- | --- | --- |\n| {step} | - | 1 | {status} | 2026-11-21 12:00 |\n"
        ),
    )
    .expect("run.md");
}

/// A run whose Run screen is taller than the window: `steps` workflow rows and
/// log rows, so its own scroller has somewhere to go.
fn seed_tall_run(repo: &Path, id: &str, steps: usize) {
    let dir = repo.join(".scratch").join(id);
    std::fs::create_dir_all(&dir).expect("issue folder");
    std::fs::write(
        dir.join("spec.md"),
        format!("---\nstatus: ready-for-agent\n---\n\n# Run {id}\n\nBody.\n"),
    )
    .expect("spec.md");
    let mut workflow = String::from("schema = 3\nname = \"implement\"\nrevision = 1\n\n");
    let mut rows =
        String::from("| Step | Task | Attempt | Outcome | At |\n| --- | --- | --- | --- | --- |\n");
    for index in 1..=steps {
        let step = format!("step-{index:02}");
        workflow.push_str(&format!(
            "[[step]]\nid = \"{step}\"\nkind = \"harness\"\nskill = \"code\"\n\n"
        ));
        rows.push_str(&format!("| {step} | - | 1 | done | 2026-11-21 12:00 |\n"));
    }
    // The Run tab now shows only the selected step's record, so give the last
    // step enough real log rows for its record to overflow the viewport.
    let last = format!("step-{steps:02}");
    for _ in 0..60 {
        rows.push_str(&format!("| {last} | - | 1 | done | 2026-11-21 12:00 |\n"));
    }
    std::fs::write(warp_flow_core::layout::pinned_workflow(&dir), workflow).expect("workflow.toml");
    std::fs::write(
        dir.join("run.md"),
        format!(
            "---\nissue: {id}\nworkflow: implement\nrevision: 1\nstep: step-01\n\
             status: running\nstarted: 2026-11-21 11:00\nupdated: 2026-11-21 12:00\n---\n\
             # Run: implement\n\n**Issue:** `{id}`\n\n**Workflow:** `implement` revision 1\n\n\
             ## Log\n\n{rows}"
        ),
    )
    .expect("run.md");
}

fn open_app(
    cx: &mut TestAppContext,
    repos: Vec<PathBuf>,
    width: f32,
    height: f32,
) -> WindowHandle<FlowApp> {
    let host = Arc::new(Host::new());
    let mut page = None;
    let handle = cx.open_window(size(px(width), px(height)), |window, cx| {
        let app = FlowApp::with_host(Launch { repos }, host, window, cx);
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
    for _ in 0..4 {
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

fn click(cx: &mut VisualTestContext, name: &str) {
    let bounds = bounds(cx, name);
    let center = Point {
        x: bounds.origin.x + bounds.size.width / 2.,
        y: bounds.origin.y + bounds.size.height / 2.,
    };
    cx.simulate_click(center, Modifiers::default());
    settle(cx);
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

fn back_enabled(handle: WindowHandle<FlowApp>, cx: &mut VisualTestContext) -> bool {
    state(handle, cx, |app| app.back_enabled_for_probe())
}

fn wait_for_selector(cx: &mut VisualTestContext, name: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while cx.debug_bounds(selector(name)).is_none() {
        settle(cx);
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {name}"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// A wheel notch at `at`: the pointer moves first so the scroll hitbox is the
/// one under the point, the way a person's wheel finds it.
fn wheel(cx: &mut VisualTestContext, at: Point<Pixels>, delta_y: f32) {
    cx.simulate_mouse_move(at, None, Modifiers::default());
    settle(cx);
    cx.simulate_event(ScrollEvent {
        position: at,
        delta: ScrollDelta::Pixels(Point {
            x: px(0.),
            y: px(delta_y),
        }),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    });
    settle(cx);
}

#[gpui_kit::gpui::test]
fn the_back_button_is_disabled_fresh_and_alt_left_pops_one_view(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("basics");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);
    let repo = seed_repo(&home, "repo-a");
    seed_run(&repo, "run-a", "running", "code");
    seed_run(&repo, "run-b", "running", "code");

    let handle = open_app(cx, vec![repo], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    // A fresh board has a Back control, named for the screen reader, and it is
    // disabled because there is nothing to return to.
    assert!(
        cx.debug_bounds("flow-back").is_some(),
        "the title bar carries a Back button"
    );
    assert!(
        !back_enabled(handle, cx),
        "Back is disabled on a fresh board"
    );
    assert_eq!(history_len(handle, cx), 0);
    cx.update(|window, _| {
        let back = window.find_by_label("Back");
        assert_eq!(back.role(), Some(Role::Button), "Back is a real button");
    });
    click(cx, "flow-back");
    assert!(
        cx.debug_bounds("flow-board").is_some() && cx.debug_bounds("flow-detail").is_none(),
        "a disabled Back press changes nothing"
    );
    assert_eq!(history_len(handle, cx), 0);

    // Opening a run pushes the board view being left.
    click(cx, "flow-card-repo-a-run-a");
    assert!(cx.debug_bounds("flow-run").is_some());
    assert_eq!(history_len(handle, cx), 1);
    assert!(back_enabled(handle, cx));
    // Re-opening the same view is not a navigable change and adds no entry.
    // The board is replaced by the open run, so the same navigation is
    // re-issued through the window's open seam.
    let open_key = state(handle, cx, |app| {
        app.selected_run_for_probe()
            .cloned()
            .expect("the run is open")
    });
    handle
        .update(cx, |app, window, cx| {
            app.open_run_for_probe(open_key, window, cx);
        })
        .expect("the window is open");
    settle(cx);
    assert_eq!(
        history_len(handle, cx),
        1,
        "reopening the same run is the same view"
    );

    // Switching Run tabs pushes the view being left, one entry each.
    click(cx, "flow-nav-changes");
    assert!(
        cx.debug_bounds("flow-diff-empty-tasks").is_some(),
        "the Changes tab renders the review desk"
    );
    assert_eq!(
        state(handle, cx, |app| app.view_state_for_probe().selected_tab()),
        RunTab::Changes,
        "the pure three-tab state follows the strip"
    );
    assert_eq!(history_len(handle, cx), 2);
    click(cx, "flow-nav-changes");
    assert_eq!(
        history_len(handle, cx),
        2,
        "pressing the same tab is the same view"
    );
    click(cx, "flow-nav-run");
    assert!(cx.debug_bounds("flow-run").is_some());
    assert_eq!(history_len(handle, cx), 3);

    // Alt+← performs the same single pop as Back: Changes, then Run, then
    // the board, after which Back is disabled again.
    cx.simulate_keystrokes("alt-left");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-diff-empty-tasks").is_some(),
        "Alt+← restores the Changes tab"
    );
    assert_eq!(
        state(handle, cx, |app| app.view_state_for_probe().selected_tab()),
        RunTab::Changes,
        "Back restores the new tab key"
    );
    assert_eq!(history_len(handle, cx), 2);
    cx.simulate_keystrokes("alt-left");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-run").is_some(),
        "a second Alt+← restores the Run tab"
    );
    assert_eq!(
        state(handle, cx, |app| app.view_state_for_probe().selected_tab()),
        RunTab::Run,
        "Back restores Run"
    );
    assert_eq!(history_len(handle, cx), 1);
    cx.simulate_keystrokes("alt-left");
    settle(cx);
    assert!(cx.debug_bounds("flow-board").is_some());
    assert!(cx.debug_bounds("flow-detail").is_none());
    assert_eq!(history_len(handle, cx), 0);
    assert!(!back_enabled(handle, cx), "an empty stack disables Back");

    // The title-bar button pops the same one entry.
    click(cx, "flow-card-repo-a-run-a");
    assert_eq!(history_len(handle, cx), 1);
    click(cx, "flow-back");
    assert!(
        cx.debug_bounds("flow-board").is_some() && cx.debug_bounds("flow-detail").is_none(),
        "the title-bar Back returns to the board"
    );
    assert_eq!(history_len(handle, cx), 0);
    assert!(!back_enabled(handle, cx));

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn closing_a_run_pushes_and_back_reopens_the_exact_tab(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("close");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);
    let repo = seed_repo(&home, "repo-a");
    seed_run(&repo, "run-a", "running", "code");

    let handle = open_app(cx, vec![repo], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    click(cx, "flow-card-repo-a-run-a");
    click(cx, "flow-nav-documents");
    assert!(cx.debug_bounds("flow-screen-documents").is_some());
    assert_eq!(history_len(handle, cx), 2);

    // Closing the open run pushes the run view it leaves.
    click(cx, "flow-run-back");
    assert!(
        cx.debug_bounds("flow-detail").is_none(),
        "the run pane closed"
    );
    assert!(cx.debug_bounds("flow-board").is_some());
    assert_eq!(history_len(handle, cx), 3);

    // Back reopens the run on the tab it was closed on.
    click(cx, "flow-back");
    assert!(
        cx.debug_bounds("flow-screen-documents").is_some(),
        "Back reopens the run on its Documents tab"
    );
    assert_eq!(
        state(handle, cx, |app| app.view_state_for_probe().selected_tab()),
        RunTab::Documents,
        "the snapshot stores the new Documents tab key"
    );
    assert_eq!(
        state(handle, cx, |app| app
            .selected_run_for_probe()
            .map(|key| key.id.clone())),
        Some("run-a".to_owned())
    );
    assert_eq!(history_len(handle, cx), 2);

    // One more Back restores the earlier Run tab, then the board.
    click(cx, "flow-back");
    assert!(cx.debug_bounds("flow-run").is_some());
    assert_eq!(history_len(handle, cx), 1);
    click(cx, "flow-back");
    assert!(cx.debug_bounds("flow-detail").is_none());
    assert_eq!(history_len(handle, cx), 0);

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn section_scope_filter_query_list_and_selection_restore(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("state");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);
    let repo_a = seed_repo(&home, "repo-a");
    seed_run(&repo_a, "demo", "running", "code");
    let repo_b = seed_repo(&home, "repo-b");
    seed_run(&repo_b, "other", "running", "code");

    let handle = open_app(cx, vec![repo_a.clone(), repo_b.clone()], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    // Query and filter changes are view-state, not history steps.
    handle
        .update(cx, |app, _, cx| app.set_query_for_probe("demo", cx))
        .expect("the window is open");
    settle(cx);
    assert_eq!(history_len(handle, cx), 0, "typing in search does not push");
    handle
        .update(cx, |app, _, cx| {
            app.set_filter_for_probe(RunFilter::Running, cx);
        })
        .expect("the window is open");
    settle(cx);
    assert_eq!(history_len(handle, cx), 0, "a filter change does not push");
    assert_eq!(
        state(handle, cx, |app| app.filter_for_probe()),
        RunFilter::Running
    );

    // Open the run: the board view it leaves carries the query and filter.
    click(cx, "flow-card-repo-a-demo");
    assert!(cx.debug_bounds("flow-run").is_some());
    assert_eq!(history_len(handle, cx), 1);
    let key = state(handle, cx, |app| {
        app.selected_run_for_probe()
            .cloned()
            .expect("a run is open")
    });

    // Seed every per-run selection and the rail state the pure model holds.
    let expected = handle
        .update(cx, |app, _, _| {
            let view = app.view_state_mut_for_probe();
            view.select_step(&key, "review");
            view.select_task(&key, 2);
            view.select_task_for_step(&key, "review", 3);
            view.select_file(&key, "src/lib.rs");
            view.select_document(&key, "spec.md");
            view.set_rail_view(&key, RailView::Workflow);
            view.set_group_expanded(&key, "Build", true);
            view.set_file_expanded(&key, "src/lib.rs", true);
            view.set_artifact_expanded(&key, "sessions/analyze.md", true);
            view.set_rail_ratio(0.55);
            view.set_rail_collapsed(true);
            app.view_state_for_probe().clone()
        })
        .expect("the window is open");
    assert_eq!(
        history_len(handle, cx),
        1,
        "selections are not history steps"
    );

    // Changing the filter while the run is open is another view state change;
    // the run view pushed at the scope change captures it.
    handle
        .update(cx, |app, _, cx| {
            app.set_filter_for_probe(RunFilter::All, cx);
        })
        .expect("the window is open");
    settle(cx);
    assert_eq!(history_len(handle, cx), 1);
    assert_eq!(
        state(handle, cx, |app| app.filter_for_probe()),
        RunFilter::All
    );

    // A scope change while a run is open pushes the run view, then narrows to
    // the other repository and closes the run out of scope.
    click(cx, "flow-runs-repo-repo-b");
    assert!(
        cx.debug_bounds("flow-detail").is_none(),
        "the out-of-scope run closed"
    );
    assert_eq!(
        state(handle, cx, |app| app
            .selected_repo_for_probe()
            .map(Path::to_path_buf)),
        Some(repo_b.clone())
    );
    assert_eq!(history_len(handle, cx), 2, "the scope change pushed once");

    // Hide the list: list visibility is a view state, not a history step.
    cx.simulate_keystrokes("ctrl-\\");
    settle(cx);
    assert!(cx.debug_bounds("flow-list").is_none());
    assert_eq!(history_len(handle, cx), 2);

    // Move the pure view state away from the pushed snapshot.
    handle
        .update(cx, |app, _, _| {
            let view = app.view_state_mut_for_probe();
            view.reset_run(&key);
            view.set_rail_ratio(0.30);
            view.set_rail_collapsed(false);
            view.select_step(&key, "elsewhere");
        })
        .expect("the window is open");

    // Back restores the run view exactly: section, run, Run tab, scope,
    // filter, query, list visibility and every per-run selection.
    click(cx, "flow-back");
    assert!(cx.debug_bounds("flow-run").is_some());
    assert!(
        cx.debug_bounds("flow-list").is_some(),
        "the list is visible"
    );
    assert_eq!(
        state(handle, cx, |app| app.section_for_probe()),
        Section::Runs
    );
    assert_eq!(
        state(handle, cx, |app| app
            .selected_run_for_probe()
            .map(|key| key.id.clone())),
        Some("demo".to_owned())
    );
    assert_eq!(
        state(handle, cx, |app| app
            .selected_repo_for_probe()
            .map(Path::to_path_buf)),
        None,
        "the earlier All repos scope is restored"
    );
    assert_eq!(
        state(handle, cx, |app| app.filter_for_probe()),
        RunFilter::All
    );
    assert_eq!(
        state(handle, cx, |app| app.query_for_probe().to_owned()),
        "demo"
    );
    assert_eq!(
        state(handle, cx, |app| app.view_state_for_probe().clone()),
        expected,
        "the per-run selection and rail state came back"
    );
    assert_eq!(history_len(handle, cx), 1);

    // Back again restores the board view from the open: Running filter,
    // clean view state, query kept.
    cx.simulate_keystrokes("alt-left");
    settle(cx);
    assert!(cx.debug_bounds("flow-board").is_some());
    assert!(cx.debug_bounds("flow-detail").is_none());
    assert_eq!(
        state(handle, cx, |app| app.filter_for_probe()),
        RunFilter::Running
    );
    assert_eq!(
        state(handle, cx, |app| app.query_for_probe().to_owned()),
        "demo"
    );
    assert_eq!(
        state(handle, cx, |app| app.view_state_for_probe().clone()),
        ViewState::new(),
        "the closed run's earlier view state is restored"
    );
    assert_eq!(history_len(handle, cx), 0);
    assert!(!back_enabled(handle, cx));

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn section_switches_push_one_entry_each_and_the_stack_caps_at_forty(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("sections");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);
    let repo = seed_repo(&home, "repo-a");
    seed_run(&repo, "run-a", "running", "code");

    let handle = open_app(cx, vec![repo], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // Each section change pushes the section being left.
    click(cx, "flow-rail-repos");
    assert!(cx.debug_bounds("flow-repo-detail").is_some());
    assert_eq!(history_len(handle, cx), 1);
    click(cx, "flow-rail-settings");
    assert!(cx.debug_bounds("flow-screen-settings").is_some());
    assert_eq!(history_len(handle, cx), 2);
    click(cx, "flow-rail-runs");
    assert!(cx.debug_bounds("flow-board").is_some());
    assert_eq!(history_len(handle, cx), 3);

    // Back restores each section in order.
    click(cx, "flow-back");
    assert!(cx.debug_bounds("flow-screen-settings").is_some());
    assert_eq!(history_len(handle, cx), 2);
    click(cx, "flow-back");
    assert!(cx.debug_bounds("flow-repo-detail").is_some());
    assert_eq!(history_len(handle, cx), 1);
    click(cx, "flow-back");
    assert!(cx.debug_bounds("flow-board").is_some());
    assert_eq!(history_len(handle, cx), 0);
    assert!(!back_enabled(handle, cx));

    // More section changes than the stack holds drop the oldest entries.
    for index in 0..45 {
        if index % 2 == 0 {
            click(cx, "flow-rail-repos");
        } else {
            click(cx, "flow-rail-runs");
        }
    }
    assert_eq!(
        history_len(handle, cx),
        40,
        "the stack keeps the newest forty views"
    );
    click(cx, "flow-back");
    assert!(cx.debug_bounds("flow-board").is_some());
    assert_eq!(
        history_len(handle, cx),
        39,
        "Back pops exactly one entry at the cap"
    );

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn board_scroll_restores_with_the_view_and_creates_no_entry(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("board-scroll");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);
    let repo = seed_repo(&home, "repo-a");
    for index in 1..=16 {
        seed_run(&repo, &format!("run-{index:02}"), "running", "code");
    }

    let handle = open_app(cx, vec![repo], 1400., 700.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let (origin, viewport) = state(handle, cx, |app| app.board_scroll_for_probe());
    assert_eq!(origin, Point::default(), "the column starts at its origin");
    assert!(viewport.size.height > px(0.));

    // End walks the board cursor to the last card and scrolls it into view.
    handle
        .update(cx, |app, window, cx| {
            app.press_for_probe("end", window, cx);
        })
        .expect("the window is open");
    settle(cx);
    let (a, _) = state(handle, cx, |app| app.board_scroll_for_probe());
    assert!(a.y < px(0.), "the board scrolled: {a:?}");
    assert_eq!(
        history_len(handle, cx),
        0,
        "scrolling the board creates no history entry"
    );
    let key = state(handle, cx, |app| {
        app.cursor_for_probe().cloned().expect("a cursor")
    });

    // Open the run under the cursor: the board view pushed carries offset A.
    handle
        .update(cx, |app, window, cx| {
            app.open_run_for_probe(key, window, cx);
        })
        .expect("the window is open");
    settle(cx);
    assert!(cx.debug_bounds("flow-run").is_some());
    assert_eq!(history_len(handle, cx), 1);

    // Home moves the cursor while the run stays open; the board follows it
    // and no history entry is created.
    handle
        .update(cx, |app, window, cx| {
            app.press_for_probe("home", window, cx);
        })
        .expect("the window is open");
    settle(cx);
    let (b, _) = state(handle, cx, |app| app.board_scroll_for_probe());
    assert!(
        b.y > a.y,
        "the cursor's Home scrolled the board up: {b:?} vs {a:?}"
    );
    assert_eq!(
        history_len(handle, cx),
        1,
        "a cursor move and its reveal create no entry"
    );

    // Switching the tab pushes the run view with board offset B.
    click(cx, "flow-nav-documents");
    assert_eq!(history_len(handle, cx), 2);
    click(cx, "flow-back");
    assert!(cx.debug_bounds("flow-run").is_some());
    assert_eq!(history_len(handle, cx), 1);
    let (run_view_offset, _) = state(handle, cx, |app| app.board_scroll_for_probe());
    assert!(
        (run_view_offset.y - b.y).abs() <= px(1.),
        "the run view carries B: {run_view_offset:?} vs {b:?}"
    );

    // Back to the board restores offset A, not wherever the list was left.
    click(cx, "flow-back");
    assert!(cx.debug_bounds("flow-board").is_some());
    assert!(cx.debug_bounds("flow-detail").is_none());
    assert_eq!(history_len(handle, cx), 0);
    let (restored, _) = state(handle, cx, |app| app.board_scroll_for_probe());
    assert!(
        (restored.y - a.y).abs() <= px(1.),
        "the board scroll offset came back: {restored:?} vs {a:?}"
    );

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn run_scroll_restores_with_the_run_view_and_creates_no_entry(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("run-scroll");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);
    let repo = seed_repo(&home, "repo-a");
    seed_tall_run(&repo, "tall-run", 40);

    let handle = open_app(cx, vec![repo], 1500., 800.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    click(cx, "flow-card-repo-a-tall-run");
    assert!(cx.debug_bounds("flow-run-scroll").is_some());
    assert_eq!(history_len(handle, cx), 1);
    // Open the step carrying the 60 log rows on its History tab so the center
    // scroller has real overflow to wheel through.
    handle
        .update(cx, |app, _, cx| {
            if let Some(key) = app.selected_run_for_probe().cloned() {
                app.view_state_mut_for_probe()
                    .select_step(&key, "step-40".to_owned());
                cx.notify();
            }
        })
        .expect("window open");
    settle(cx);
    for _ in 0..20 {
        settle(cx);
        if cx.debug_bounds("flow-record-tab-history").is_some() {
            break;
        }
    }
    click(cx, "flow-record-tab-history");
    settle(cx);

    // Wheel the Run screen down; the scroll itself is not a history step.
    let scroll = bounds(cx, "flow-run-scroll");
    let at = Point {
        x: scroll.origin.x + px(12.),
        y: scroll.origin.y + scroll.size.height / 2.,
    };
    wheel(cx, at, -400.);
    let (first, _) = state(handle, cx, |app| app.run_scroll_for_probe());
    assert!(first.y < px(0.), "the run screen scrolled: {first:?}");
    assert_eq!(
        history_len(handle, cx),
        1,
        "scrolling the run creates no history entry"
    );
    let expected = first;

    // Documents tab: the run view pushed carries the run scroll offset.
    click(cx, "flow-nav-documents");
    assert!(cx.debug_bounds("flow-screen-documents").is_some());
    assert_eq!(history_len(handle, cx), 2);

    // Run tab: the Documents view is pushed and the Run screen is back.
    click(cx, "flow-nav-run");
    assert!(cx.debug_bounds("flow-run").is_some());
    assert_eq!(history_len(handle, cx), 3);

    // Scroll further away from the captured offset.
    let scroll = bounds(cx, "flow-run-scroll");
    let at = Point {
        x: scroll.origin.x + px(12.),
        y: scroll.origin.y + scroll.size.height / 2.,
    };
    wheel(cx, at, -300.);
    let (further, _) = state(handle, cx, |app| app.run_scroll_for_probe());
    assert!(
        further.y < expected.y,
        "the run screen scrolled further: {further:?} vs {expected:?}"
    );
    assert_eq!(history_len(handle, cx), 3);

    // Back restores the Documents view, which captured the earlier offset.
    click(cx, "flow-back");
    assert!(cx.debug_bounds("flow-screen-documents").is_some());
    assert_eq!(history_len(handle, cx), 2);
    let (document_view_offset, _) = state(handle, cx, |app| app.run_scroll_for_probe());
    assert!(
        (document_view_offset.y - expected.y).abs() <= px(1.),
        "the Documents view's snapshot carries the earlier offset: \
         {document_view_offset:?} vs {expected:?}"
    );

    // Back restores the Run tab with the same offset.
    click(cx, "flow-back");
    assert!(cx.debug_bounds("flow-run").is_some());
    assert_eq!(history_len(handle, cx), 1);
    let (run_view_offset, _) = state(handle, cx, |app| app.run_scroll_for_probe());
    assert!(
        (run_view_offset.y - expected.y).abs() <= px(1.),
        "the Run tab came back at the earlier offset: {run_view_offset:?} vs {expected:?}"
    );

    // Back closes the run on the board.
    click(cx, "flow-back");
    assert!(cx.debug_bounds("flow-board").is_some());
    assert!(cx.debug_bounds("flow-detail").is_none());
    assert_eq!(history_len(handle, cx), 0);

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn add_page_and_the_flow_editor_restore_through_history(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("repos-routes");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);
    let repo = seed_repo(&home, "repo-a");
    seed_flow(
        &repo,
        &warp_flow_core::flows::FlowRef::Legacy,
        "implement",
        "legacy-step",
    );
    seed_flow(
        &repo,
        &warp_flow_core::flows::FlowRef::Named("delivery".to_owned()),
        "delivery",
        "deliver",
    );
    let delivery = warp_flow_core::flows::flow_path(
        &repo,
        &warp_flow_core::flows::FlowRef::Named("delivery".to_owned()),
    );

    let handle = open_app(cx, vec![repo.clone()], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);
    click(cx, "flow-rail-repos");
    wait_for_selector(cx, "flow-repo-flows");
    click(cx, "flow-repo-repo-a");
    assert_eq!(
        state(handle, cx, |app| app
            .selected_repo_for_probe()
            .map(Path::to_path_buf)),
        Some(repo.clone())
    );
    assert_eq!(history_len(handle, cx), 1);

    // Repository flow view → the flow-scoped editor directly from a card.
    click(cx, "flow-repo-card-delivery");
    assert!(cx.debug_bounds("flow-workflow-column").is_some());
    assert!(cx.debug_bounds("flow-repo-back").is_some());
    assert_eq!(
        state(handle, cx, |app| app.screen_for_probe()),
        Some(Screen::Workflow)
    );
    assert_eq!(
        state(handle, cx, |app| app.flow_route_for_probe()),
        Some((
            repo.clone(),
            Some(warp_flow_core::flows::FlowRef::Named("delivery".to_owned())),
            delivery.clone()
        ))
    );
    assert_eq!(history_len(handle, cx), 2);

    // The Add page opened over the editor pushes that route; Cancel restores
    // the exact flow-scoped editor and its flow identity.
    click(cx, "flow-list-add");
    assert!(cx.debug_bounds("flow-add-repo-page").is_some());
    assert_eq!(history_len(handle, cx), 3);
    click(cx, "flow-add-repo-cancel");
    assert!(cx.debug_bounds("flow-add-repo-page").is_none());
    assert!(cx.debug_bounds("flow-workflow-column").is_some());
    assert_eq!(
        state(handle, cx, |app| app.screen_for_probe()),
        Some(Screen::Workflow)
    );
    assert_eq!(
        state(handle, cx, |app| app.flow_route_for_probe()),
        Some((
            repo.clone(),
            Some(warp_flow_core::flows::FlowRef::Named("delivery".to_owned())),
            delivery.clone()
        ))
    );
    assert_eq!(history_len(handle, cx), 2);

    // Title-bar Back from the editor restores the repository flow view and the
    // selected repository; the editor's own Back to flows consumes that same
    // pushed entry.
    click(cx, "flow-back");
    assert!(cx.debug_bounds("flow-repo-flows").is_some());
    assert_eq!(
        state(handle, cx, |app| app.screen_for_probe()),
        Some(Screen::RepoFlows)
    );
    assert_eq!(state(handle, cx, |app| app.flow_route_for_probe()), None);
    assert_eq!(history_len(handle, cx), 1);

    click(cx, "flow-repo-card-delivery");
    assert!(cx.debug_bounds("flow-workflow-column").is_some());
    assert_eq!(history_len(handle, cx), 2);
    click(cx, "flow-repo-back");
    assert!(cx.debug_bounds("flow-repo-flows").is_some());
    assert!(cx.debug_bounds("flow-workflow-column").is_none());
    assert_eq!(
        state(handle, cx, |app| app.screen_for_probe()),
        Some(Screen::RepoFlows)
    );
    assert_eq!(history_len(handle, cx), 1);

    // Add page from the flow view: Cancel and Alt+Left both restore the view.
    click(cx, "flow-list-add");
    assert!(cx.debug_bounds("flow-add-repo-page").is_some());
    assert_eq!(history_len(handle, cx), 2);
    click(cx, "flow-add-repo-cancel");
    assert!(cx.debug_bounds("flow-add-repo-page").is_none());
    assert!(cx.debug_bounds("flow-repo-flows").is_some());
    assert_eq!(history_len(handle, cx), 1);

    click(cx, "flow-list-add");
    cx.simulate_keystrokes("alt-left");
    settle(cx);
    assert!(cx.debug_bounds("flow-add-repo-page").is_none());
    assert!(cx.debug_bounds("flow-repo-flows").is_some());
    assert_eq!(
        state(handle, cx, |app| app.screen_for_probe()),
        Some(Screen::RepoFlows)
    );
    assert_eq!(history_len(handle, cx), 1);

    // Leaving the Add page through the rail discards the page and pushes the
    // view behind it; Back returns to that repository view, never the form.
    click(cx, "flow-list-add");
    assert_eq!(history_len(handle, cx), 2);
    click(cx, "flow-rail-runs");
    assert_eq!(
        state(handle, cx, |app| app.section_for_probe()),
        Section::Runs
    );
    assert_eq!(history_len(handle, cx), 2);
    click(cx, "flow-back");
    assert!(cx.debug_bounds("flow-add-repo-page").is_none());
    assert!(cx.debug_bounds("flow-repo-flows").is_some());
    assert_eq!(
        state(handle, cx, |app| app.section_for_probe()),
        Section::Repos
    );
    assert_eq!(
        state(handle, cx, |app| app
            .selected_repo_for_probe()
            .map(Path::to_path_buf)),
        Some(repo)
    );
    assert_eq!(history_len(handle, cx), 1);

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn a_runs_scope_change_is_one_history_step_and_back_returns_to_all_repos(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("scope-step");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);
    let repo_a = seed_repo(&home, "repo-a");
    seed_run(&repo_a, "demo", "running", "code");
    let repo_b = seed_repo(&home, "repo-b");
    seed_run(&repo_b, "other", "running", "code");

    let handle = open_app(cx, vec![repo_a.clone(), repo_b.clone()], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);
    assert_eq!(history_len(handle, cx), 0, "the first board is not a step");
    assert!(cx.debug_bounds("flow-card-repo-a-demo").is_some());
    assert!(cx.debug_bounds("flow-card-repo-b-other").is_some());

    // Selecting a repository from the Runs list is one history step, so the
    // title-bar Back has somewhere to return.
    click(cx, "flow-runs-repo-repo-a");
    assert_eq!(
        state(handle, cx, |app| app
            .selected_repo_for_probe()
            .map(Path::to_path_buf)),
        Some(repo_a.clone())
    );
    assert_eq!(history_len(handle, cx), 1, "All Repos → repo-a pushes once");
    assert!(cx.debug_bounds("flow-card-repo-a-demo").is_some());
    assert!(cx.debug_bounds("flow-card-repo-b-other").is_none());
    assert!(
        back_enabled(handle, cx),
        "Back is available after the scope step"
    );

    // Reselecting the same scope is not navigation.
    click(cx, "flow-runs-repo-repo-a");
    assert_eq!(history_len(handle, cx), 1, "the same scope pushes nothing");

    // One press returns to the All Repos board: scope and board together.
    click(cx, "flow-back");
    assert_eq!(
        state(handle, cx, |app| app
            .selected_repo_for_probe()
            .map(Path::to_path_buf)),
        None,
        "Back restores the All Repos scope"
    );
    assert_eq!(
        history_len(handle, cx),
        0,
        "Back consumes exactly one entry"
    );
    assert!(!back_enabled(handle, cx));
    assert!(cx.debug_bounds("flow-board").is_some());
    assert!(cx.debug_bounds("flow-card-repo-a-demo").is_some());
    assert!(cx.debug_bounds("flow-card-repo-b-other").is_some());
    cx.update(|window, _| {
        assert_eq!(
            window.find_by_label("All Repos").role(),
            Some(Role::Heading),
            "the board header follows the restored scope"
        );
    });

    // From the restored All Repos board, scope to repo-a and open its run;
    // Back pops the repo-a board (the view the run opened over), and the next
    // Back the All Repos scope, one press each.
    click(cx, "flow-runs-repo-repo-a");
    click(cx, "flow-card-repo-a-demo");
    assert!(cx.debug_bounds("flow-run").is_some());
    assert_eq!(history_len(handle, cx), 2, "opening the run pushes once");
    click(cx, "flow-back");
    assert!(cx.debug_bounds("flow-board").is_some());
    assert_eq!(
        state(handle, cx, |app| app
            .selected_repo_for_probe()
            .map(Path::to_path_buf)),
        Some(repo_a.clone()),
        "Back from the run returns to the repo-a board"
    );
    assert_eq!(history_len(handle, cx), 1);
    cx.simulate_keystrokes("alt-left");
    settle(cx);
    assert_eq!(
        state(handle, cx, |app| app
            .selected_repo_for_probe()
            .map(Path::to_path_buf)),
        None,
        "Alt+← restores the All Repos scope"
    );
    assert!(cx.debug_bounds("flow-board").is_some());
    assert!(cx.debug_bounds("flow-card-repo-b-other").is_some());
    assert_eq!(history_len(handle, cx), 0);

    // A scope change while a run is open pushes that run view exactly once,
    // never twice, and Back returns to the run.
    click(cx, "flow-runs-repo-repo-a");
    click(cx, "flow-card-repo-a-demo");
    assert_eq!(history_len(handle, cx), 2);
    click(cx, "flow-runs-repo-repo-b");
    assert_eq!(
        history_len(handle, cx),
        3,
        "the scope change while a run is open pushes once, not twice"
    );
    assert!(
        cx.debug_bounds("flow-detail").is_none(),
        "the out-of-scope run closed"
    );
    click(cx, "flow-back");
    assert!(cx.debug_bounds("flow-run").is_some());
    assert_eq!(
        state(handle, cx, |app| app
            .selected_run_for_probe()
            .map(|key| key.id.clone())),
        Some("demo".to_owned())
    );
    assert_eq!(
        state(handle, cx, |app| app
            .selected_repo_for_probe()
            .map(Path::to_path_buf)),
        Some(repo_a.clone())
    );
    assert_eq!(history_len(handle, cx), 2);

    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn the_shortcut_sheet_lists_alt_left_and_keeps_the_existing_keys() {
    let rows = warp_flow::ui::shortcuts::shortcut_rows_for_probe();
    let keys: Vec<&str> = rows.iter().map(|(keys, _)| keys.as_str()).collect();
    for key in ["Alt+←", "Ctrl+\\", "Ctrl+/", "Esc"] {
        assert!(keys.contains(&key), "the sheet lists {key}: {keys:?}");
    }
}
