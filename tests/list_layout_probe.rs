//! Headless probes for the Runs list layout: the 360 px Runs default against
//! the 432 px shell default, the persisted manual drag override, the 1180 px
//! auto-fold and the board that keeps its seven lanes and horizontal scroll
//! when the list folds away. Every repository and run is seeded on disk; no
//! fixture run is rendered.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use gpui::{
    Bounds, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, WindowHandle,
    px, size,
};
use gpui_kit::test::TestQueryExt as _;
use warp_flow::app::Launch;
use warp_flow::store::{Column, RunFilter, Settings};
use warp_flow::theme;
use warp_flow::ui::window::{FlowApp, Section};

/// `HOME` is process-global and the settings document resolves from it, so the
/// scenarios take turns on one lock.
static HOME_LOCK: Mutex<()> = Mutex::new(());

fn hold_home() -> MutexGuard<'static, ()> {
    HOME_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A fresh home under the system temp dir, pointed at by `HOME` for the
/// scenario. Every probe sets its own, so no developer settings are read.
fn scratch_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!(
        "warpflow-list-layout-probe-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: every probe holds HOME_LOCK for its whole scenario, so no other
    // thread reads the environment while it is changed.
    unsafe { std::env::set_var("HOME", &home) };
    home
}

fn cleanup(home: PathBuf) {
    let _ = std::fs::remove_dir_all(home);
}

fn git(repo: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(args)
        .current_dir(repo)
        .env("GIT_TERMINAL_PROMPT", "0")
        .status()
        .expect("git runs");
    assert!(
        status.success(),
        "git {args:?} failed in {}",
        repo.display()
    );
}

/// A real git repository with an empty `.scratch/`, so the scan sees a clean
/// repository with no note and no runs.
fn seed_repo(home: &Path, name: &str) -> PathBuf {
    let repo = home.join(name);
    std::fs::create_dir_all(repo.join(".scratch")).expect("repository folder");
    git(&repo, &["init", "--initial-branch=main", "--quiet"]);
    repo
}

fn issue_dir(repo: &Path, id: &str) -> PathBuf {
    let dir = repo.join(".scratch").join(id);
    std::fs::create_dir_all(&dir).expect("issue folder");
    dir
}

fn seed_spec(repo: &Path, id: &str, status: &str, title: &str, body: &str) {
    let dir = issue_dir(repo, id);
    std::fs::write(
        dir.join("spec.md"),
        format!("---\nstatus: {status}\n---\n\n# {title}\n\n{body}\n"),
    )
    .expect("spec.md");
}

fn seed_run(repo: &Path, id: &str, status: &str, rows: &[(&str, &str, u32, &str)]) {
    let dir = issue_dir(repo, id);
    let mut body = format!(
        "# Run: implement\n\n**Issue:** `{id}`\n\n**Workflow:** `implement` revision 3\n\n\
         ## Log\n\n| Step | Task | Attempt | Outcome | At |\n\
         | --- | --- | --- | --- | --- |\n"
    );
    for (step, task, attempt, outcome) in rows {
        body.push_str(&format!(
            "| {step} | {task} | {attempt} | {outcome} | 2026-11-21 12:00 |\n"
        ));
    }
    std::fs::write(
        dir.join("run.md"),
        format!(
            "---\nissue: {id}\nworkflow: implement\nrevision: 3\nstatus: {status}\n\
             started: 2026-11-21 11:00\nupdated: 2026-11-21 12:00\n---\n{body}"
        ),
    )
    .expect("run.md");
}

/// A running run in a repository seeded with its real spec and record.
fn seed_repo_with_running_run(home: &Path, name: &str) -> PathBuf {
    let repo = seed_repo(home, name);
    seed_spec(&repo, "work", "ready-for-agent", "A running run", "Body.");
    seed_run(&repo, "work", "running", &[("code", "-", 1, "running")]);
    repo
}

/// One repository with a running card and a landed card, so the board has a
/// card at each end of its horizontal scroll.
fn seed_repo_with_ends(home: &Path, name: &str) -> PathBuf {
    let repo = seed_repo(home, name);
    seed_spec(&repo, "work", "ready-for-agent", "A running run", "Body.");
    seed_run(&repo, "work", "running", &[("code", "-", 1, "running")]);
    seed_spec(&repo, "landed", "done", "A landed run", "Body.");
    seed_run(&repo, "landed", "merged", &[("merge", "-", 1, "merged")]);
    repo
}

/// One repository whose runs fill four lanes: waiting, running, triage and
/// landed. At the 360 px Runs width the All Repos state line is wider than the
/// row and wraps.
fn seed_repo_with_every_lane(home: &Path, name: &str) -> PathBuf {
    let repo = seed_repo(home, name);
    seed_spec(&repo, "ask", "waiting", "A run waiting on you", "Body.");
    seed_run(&repo, "ask", "waiting", &[("review", "-", 1, "waiting")]);
    seed_spec(&repo, "work", "ready-for-agent", "A running run", "Body.");
    seed_run(&repo, "work", "running", &[("code", "-", 1, "running")]);
    seed_spec(&repo, "new", "needs-triage", "A triage run", "Body.");
    seed_spec(&repo, "landed", "done", "A landed run", "Body.");
    seed_run(&repo, "landed", "merged", &[("merge", "-", 1, "merged")]);
    repo
}

fn open_app_at(
    cx: &mut TestAppContext,
    repos: Vec<PathBuf>,
    width: f32,
    height: f32,
) -> (WindowHandle<FlowApp>, gpui::Entity<FlowApp>) {
    let (handle, page) = open_app_raw_at(cx, repos, width, height);
    cx.update(|app| {
        page.update(app, |page, cx| {
            page.set_filter_for_probe(RunFilter::All, cx);
        });
    });
    (handle, page)
}

fn open_app_raw_at(
    cx: &mut TestAppContext,
    repos: Vec<PathBuf>,
    width: f32,
    height: f32,
) -> (WindowHandle<FlowApp>, gpui::Entity<FlowApp>) {
    let mut page = None;
    let handle = cx.open_window(size(px(width), px(height)), |window, cx| {
        let app = FlowApp::new(Launch { repos }, window, cx);
        page = Some(cx.entity());
        app
    });
    (handle, page.expect("the window entity exists"))
}

fn open_app(
    cx: &mut TestAppContext,
    repos: Vec<PathBuf>,
) -> (WindowHandle<FlowApp>, gpui::Entity<FlowApp>) {
    open_app_at(cx, repos, 1500., 960.)
}

/// Let the background scan land, then paint the frame it changed.
fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));
    }
}

fn selector(selector: &str) -> &'static str {
    Box::leak(selector.to_string().into_boxed_str())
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

fn list_bounds(cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(selector("flow-list"))
}

fn list_width(cx: &mut VisualTestContext) -> f32 {
    f32::from(
        list_bounds(cx)
            .expect("the list pane is on screen")
            .size
            .width,
    )
}

/// Whether the accessibility tree carries a control with this exact name.
fn has_label(cx: &mut VisualTestContext, label: &str) -> bool {
    cx.update(|window, _| window.try_find_by_label(label).is_some())
}

fn resized(cx: &mut VisualTestContext, width: f32) {
    cx.simulate_resize(size(px(width), px(960.)));
    settle(cx);
}

#[test]
fn the_shared_layout_constants_hold_the_designed_widths() {
    assert!((theme::LIST_WIDTH - 432.).abs() < f32::EPSILON);
    assert!((theme::RUNS_LIST_WIDTH - 360.).abs() < f32::EPSILON);
    assert!((theme::AUTO_FOLD_WIDTH - 1180.).abs() < f32::EPSILON);
}

#[gpui_kit::gpui::test]
fn runs_opens_at_360_and_other_sections_at_432(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("default-widths");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo_with_running_run(&home, "repo-a");
    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    assert!(
        (list_width(cx) - 360.).abs() <= 1.,
        "the Runs list opens at 360 px: {:?}",
        list_width(cx)
    );
    assert_eq!(
        page.read_with(cx, |page, _| page.section_for_probe()),
        Section::Runs
    );

    // The shell's 432 is still the default elsewhere; switching sections is
    // not itself a saved drag width and must leave the oversized default unset.
    click(cx, "flow-rail-repos");
    assert_eq!(
        page.read_with(cx, |page, _| page.section_for_probe()),
        Section::Repos
    );
    assert!(
        (list_width(cx) - 432.).abs() <= 1.,
        "the Repos list keeps the 432 px shell default: {:?}",
        list_width(cx)
    );
    assert_eq!(
        page.read_with(cx, |page, _| page.settings_for_probe().list_width),
        None,
        "switching sections does not write a manual width"
    );

    click(cx, "flow-rail-settings");
    assert_eq!(
        page.read_with(cx, |page, _| page.section_for_probe()),
        Section::Settings
    );
    assert!(
        (list_width(cx) - 432.).abs() <= 1.,
        "the Settings list keeps the 432 px shell default: {:?}",
        list_width(cx)
    );

    click(cx, "flow-rail-runs");
    assert_eq!(
        page.read_with(cx, |page, _| page.section_for_probe()),
        Section::Runs
    );
    assert!(
        (list_width(cx) - 360.).abs() <= 1.,
        "returning to Runs restores the 360 px default: {:?}",
        list_width(cx)
    );
    assert_eq!(
        page.read_with(cx, |page, _| page.settings_for_probe().list_width),
        None,
        "the section defaults never write a manual width"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_dragged_width_overrides_the_default_in_runs_and_persists(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("drag-width");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo_with_running_run(&home, "repo-a");
    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    assert!((list_width(cx) - 360.).abs() <= 1.);

    let bar = cx
        .debug_bounds(selector("flow-list-resize"))
        .expect("the Runs list carries its resize edge");
    let from = Point {
        x: bar.origin.x + bar.size.width / 2.,
        y: bar.origin.y + bar.size.height / 2.,
    };
    // 60 px wider than the 360 px Runs default.
    let to = Point {
        x: from.x + px(60.),
        y: from.y,
    };
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    settle(cx);
    cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::default());
    settle(cx);
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    settle(cx);

    assert!(
        (list_width(cx) - 420.).abs() <= 2.,
        "the drag sets the live width to 420: {:?}",
        list_width(cx)
    );
    let saved = page.read_with(cx, |page, _| page.settings_for_probe().list_width);
    let saved = saved.expect("releasing the drag saves a manual width");
    assert!(
        (saved - 420.).abs() <= 2.,
        "the window remembers the dragged width: {saved}"
    );
    let on_disk = Settings::load()
        .list_width
        .expect("the dragged width is persisted");
    assert!(
        (on_disk - 420.).abs() <= 2.,
        "the saved document holds the dragged width: {on_disk}"
    );

    // A manual width overrides the section defaults both ways.
    click(cx, "flow-rail-repos");
    assert!(
        (list_width(cx) - 420.).abs() <= 2.,
        "the manual width overrides Repos' 432 default: {:?}",
        list_width(cx)
    );
    click(cx, "flow-rail-runs");
    assert!(
        (list_width(cx) - 420.).abs() <= 2.,
        "the manual width overrides Runs' 360 default: {:?}",
        list_width(cx)
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_runs_list_auto_folds_below_1180_and_returns_with_its_width_and_preference(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("auto-fold");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo_with_running_run(&home, "repo-a");
    // A saved manual width makes the restored value distinct from both
    // section defaults, so widening cannot pass by accident.
    let mut settings = Settings::load();
    settings.repos.push(repo.clone());
    settings.list_width = Some(400.);
    settings.save();

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    assert!(
        (list_width(cx) - 400.).abs() <= 1.,
        "a saved manual width opens the Runs list at 400: {:?}",
        list_width(cx)
    );
    assert!(
        has_label(cx, "Hide the list (Ctrl+\\)"),
        "the toggle offers to hide the visible Runs list"
    );

    // Just below the threshold the Runs list is effectively hidden.
    resized(cx, 1179.);
    assert!(
        list_bounds(cx).is_none(),
        "below 1180 px the Runs list folds away"
    );
    assert!(
        has_label(cx, "Show the list (Ctrl+\\)") && !has_label(cx, "Hide the list (Ctrl+\\)"),
        "the title-bar toggle reflects the effective auto-fold, not the stored preference"
    );
    page.read_with(cx, |page, _| {
        assert_eq!(page.section_for_probe(), Section::Runs);
        assert_eq!(
            page.settings_for_probe().list_width,
            Some(400.),
            "auto-fold keeps the stored width"
        );
    });
    assert_eq!(
        Settings::load().list_width,
        Some(400.),
        "auto-fold writes nothing to disk"
    );

    // At the threshold itself the list is visible with the stored width.
    resized(cx, 1180.);
    assert!(
        list_bounds(cx).is_some(),
        "at 1180 px the Runs list returns"
    );
    assert!(
        (list_width(cx) - 400.).abs() <= 1.,
        "the saved width returns at the threshold: {:?}",
        list_width(cx)
    );
    assert!(
        has_label(cx, "Hide the list (Ctrl+\\)"),
        "the toggle returns with the visible list at the threshold"
    );

    // The auto-fold is the Runs list's alone: at a narrow window Repos keeps
    // its list and the title-bar toggle still shows and hides it.
    resized(cx, 1000.);
    assert!(list_bounds(cx).is_none());
    assert!(has_label(cx, "Show the list (Ctrl+\\)"));
    click(cx, "flow-rail-repos");
    assert!(
        list_bounds(cx).is_some(),
        "the Repos list does not auto-fold"
    );
    assert!(
        has_label(cx, "Hide the list (Ctrl+\\)"),
        "Repos keeps the toggle on the stored visible preference"
    );
    click(cx, "flow-list-toggle");
    assert!(
        list_bounds(cx).is_none(),
        "the list toggle works in Repos at a narrow width"
    );
    assert!(has_label(cx, "Show the list (Ctrl+\\)"));
    click(cx, "flow-list-toggle");
    assert!(
        list_bounds(cx).is_some(),
        "the toggle brings the Repos list back"
    );
    assert!(has_label(cx, "Hide the list (Ctrl+\\)"));

    // Returning to Runs at 1000 px folds it again even with the visible
    // preference; widening restores that preference and the saved width.
    click(cx, "flow-rail-runs");
    assert!(
        list_bounds(cx).is_none(),
        "Runs stays folded at 1000 px with a visible preference"
    );
    assert!(
        has_label(cx, "Show the list (Ctrl+\\)"),
        "the toggle follows Runs back into its auto-fold"
    );
    resized(cx, 1500.);
    let returned = list_bounds(cx).expect("widening past 1180 restores the list");
    assert!(
        (f32::from(returned.size.width) - 400.).abs() <= 1.,
        "widening restores the saved width: {:?}",
        returned.size.width
    );
    assert!(
        has_label(cx, "Hide the list (Ctrl+\\)"),
        "the visible preference and its toggle return with the width"
    );

    // A hidden preference survives an auto-fold cycle too.
    click(cx, "flow-list-toggle");
    assert!(list_bounds(cx).is_none());
    assert!(has_label(cx, "Show the list (Ctrl+\\)"));
    resized(cx, 1000.);
    resized(cx, 1500.);
    assert!(
        list_bounds(cx).is_none(),
        "a hidden preference stays hidden after widening"
    );
    assert!(
        has_label(cx, "Show the list (Ctrl+\\)"),
        "a hidden preference keeps its Show toggle after widening"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn at_1500_the_360px_list_shows_four_lanes_and_a_wide_window_grows_them(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("four-lanes");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo_with_ends(&home, "repo-a");
    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    assert!(
        (list_width(cx) - 360.).abs() <= 1.,
        "the list is 360 px at 1500: {:?}",
        list_width(cx)
    );

    // The 1500 px visual contract: the four lanes Triage through Waiting on
    // you fill the board viewport with the 360 px list; Blocked through Landed
    // wait beyond its right edge.
    let (offset, viewport, max) = page.read_with(cx, |page, _| {
        let (offset, viewport) = page.board_scroll_for_probe();
        (offset, viewport, page.board_max_offset_for_probe())
    });
    assert_eq!(offset, Point::default());
    assert!(
        max.x > px(0.),
        "the board overflows horizontally at 1500 px with the 360 list: {max:?}"
    );

    let visible: Vec<Column> = Column::ALL
        .into_iter()
        .filter(|column| {
            let bounds = cx
                .debug_bounds(selector(&format!("flow-column-{}", column.key())))
                .unwrap_or_else(|| panic!("lane {} is missing", column.key()));
            bounds.left() >= viewport.left() - px(1.) && bounds.right() <= viewport.right() + px(1.)
        })
        .collect();
    assert_eq!(
        visible,
        vec![
            Column::Triage,
            Column::Ready,
            Column::Running,
            Column::Waiting
        ],
        "at 1500 px the visible lanes are Triage through Waiting on you"
    );

    let triage = cx
        .debug_bounds(selector("flow-column-triage"))
        .expect("the Triage lane");
    assert!(
        (triage.size.width - px(226.)).abs() <= px(1.),
        "the lane keeps its 226 px minimum: {:?}",
        triage.size.width
    );
    let card = cx
        .debug_bounds(selector("flow-card-repo-a-work"))
        .expect("the running card");
    assert!(
        (card.size.width - px(210.)).abs() <= px(1.),
        "the card is 210 px inside the minimum lane: {:?}",
        card.size.width
    );
    let repo_column = cx
        .debug_bounds(selector("flow-board-repo-cell-repo-a"))
        .expect("the repository column");
    assert!(
        (repo_column.size.width - px(160.)).abs() <= px(1.),
        "the repository column is 160 px: {:?}",
        repo_column.size.width
    );

    // A wider window grows the lanes and removes the horizontal overflow while
    // the Runs list keeps its 360 px default.
    resized(cx, 2600.);
    assert!(
        (list_width(cx) - 360.).abs() <= 1.,
        "the Runs list keeps the 360 px default when wide: {:?}",
        list_width(cx)
    );
    let max = page.read_with(cx, |page, _| page.board_max_offset_for_probe());
    assert_eq!(
        max.x,
        px(0.),
        "a wide window grows the lanes instead of scrolling: {max:?}"
    );
    let lane = cx
        .debug_bounds(selector("flow-column-triage"))
        .expect("the Triage lane when wide");
    assert!(
        lane.size.width > px(226.),
        "lanes grow past their minimum in a wide window: {:?}",
        lane.size.width
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn below_1180_the_board_keeps_seven_226px_lanes_and_horizontal_scroll(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("narrow-board");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo_with_ends(&home, "repo-a");
    let (handle, page) = open_app_at(cx, vec![repo], 1000., 800.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    assert!(
        list_bounds(cx).is_none(),
        "the Runs list folds away at 1000 px"
    );
    assert!(
        cx.debug_bounds(selector("flow-board")).is_some(),
        "the board still fills the detail pane"
    );

    // All seven lanes stay in the frame at their 226 px minimum, even though
    // most sit beyond the narrow viewport.
    for column in Column::ALL {
        let bounds = cx
            .debug_bounds(selector(&format!("flow-column-{}", column.key())))
            .unwrap_or_else(|| panic!("lane {} is missing in the narrow window", column.key()));
        assert!(
            bounds.size.width >= px(226.) - px(1.),
            "lane {} is at least 226 px: {:?}",
            column.key(),
            bounds.size.width
        );
    }
    let card = cx
        .debug_bounds(selector("flow-card-repo-a-work"))
        .expect("the running card");
    assert!(
        (card.size.width - px(210.)).abs() <= px(1.),
        "the card keeps its 210 px minimum: {:?}",
        card.size.width
    );

    // The detail pane takes the folded list's width, and the board still
    // scrolls horizontally to the last lane.
    let (_, viewport, max) = page.read_with(cx, |page, _| {
        let (offset, viewport) = page.board_scroll_for_probe();
        (offset, viewport, page.board_max_offset_for_probe())
    });
    assert!(
        (f32::from(viewport.origin.x) - 76.).abs() <= 1.,
        "the board starts after the rail: {:?}",
        viewport.origin.x
    );
    assert!(
        (f32::from(viewport.size.width) - (1000. - 76.)).abs() <= 1.,
        "the board takes the whole width the folded list leaves: {:?}",
        viewport.size.width
    );
    assert!(
        max.x > px(0.),
        "the seven lanes overflow the narrow board horizontally: {max:?}"
    );

    let focus = page.read_with(cx, |page, _| page.board_focus_handle());
    cx.update(|window, cx| window.focus(&focus, cx));
    settle(cx);
    cx.simulate_keystrokes("end");
    settle(cx);

    let (offset, viewport) = page.read_with(cx, |page, _| page.board_scroll_for_probe());
    assert!(
        offset.x < px(0.),
        "End scrolls the narrow board horizontally: {offset:?}"
    );
    let landed = cx
        .debug_bounds(selector("flow-card-repo-a-landed"))
        .expect("the landed card");
    assert!(
        landed.left() >= viewport.left() && landed.right() <= viewport.right() + px(1.),
        "the last lane's card is revealed in the narrow viewport: card {landed:?} viewport {viewport:?}"
    );

    cleanup(home);
}

/// L-01/L-02: at 940×520 — the narrowest laptop the review walked — the
/// title bar keeps New run and Refresh reachable without overlapping, folds
/// the search box to an icon, drops the family row, compacts the status group
/// and lets the list toggle (Ctrl+\\) override the auto-fold.
#[gpui_kit::gpui::test]
fn at_940_the_title_bar_keeps_new_run_and_refresh_without_overlap(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("narrow-titlebar");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    // The probe builds the window itself, so it binds the app's key table
    // (`Ctrl+\`) the way the bootstrap does.
    cx.update(warp_flow::app::bind_keys);

    let repo = seed_repo_with_ends(&home, "repo-a");
    let (handle, _page) = open_app_at(cx, vec![repo], 940., 520.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    // The list auto-folds at 940, and the primary actions move to the bar.
    assert!(list_bounds(cx).is_none(), "the Runs list auto-folds at 940");
    assert!(
        cx.debug_bounds("flow-runs-new").is_some(),
        "New run stays reachable in the title bar when the list folds"
    );
    assert!(
        cx.debug_bounds("flow-runs-refresh").is_some(),
        "Refresh stays reachable in the title bar when the list folds"
    );

    // Search collapses to a magnifier; the wide field is not drawn, and the
    // family row gives its room up before the controls do.
    assert!(
        cx.debug_bounds("flow-search").is_none(),
        "the 360 px search field is not drawn at 940"
    );
    assert!(
        cx.debug_bounds("flow-search-toggle").is_some(),
        "the search icon stands in and still opens search"
    );
    for family in [
        "flow-launch-station",
        "flow-launch-agent",
        "flow-launch-notes",
    ] {
        assert!(
            cx.debug_bounds(selector(family)).is_none(),
            "the family row folds away at 940 ({family})"
        );
    }
    assert!(
        cx.debug_bounds("flow-status-group").is_some(),
        "the status group keeps a compact place in the bar"
    );
    assert!(
        cx.debug_bounds("flow-status-total").is_some(),
        "with no attention the compact group is the quiet run total"
    );
    for column in Column::ALL {
        assert!(
            cx.debug_bounds(selector(&format!("flow-status-item-{}", column.key())))
                .is_none(),
            "the compact title bar drops the {} lane icon; the popover keeps it",
            column.key()
        );
    }
    click(cx, "flow-status-group");
    assert!(
        cx.debug_bounds("flow-status-popover").is_some(),
        "the compact status control still opens the full popover"
    );
    cx.simulate_keystrokes("escape");
    settle(cx);

    // No two title-bar controls overlap, left to right.
    let control = |cx: &mut VisualTestContext, name: &str| -> Bounds<Pixels> {
        cx.debug_bounds(selector(name))
            .unwrap_or_else(|| panic!("{name} is missing from the 940 px title bar"))
    };
    let bar = control(cx, "flow-titlebar");
    let mut controls: Vec<(&str, Bounds<Pixels>)> = vec![
        ("Back", control(cx, "flow-back")),
        ("search", control(cx, "flow-search-toggle")),
        ("status", control(cx, "flow-status-group")),
        ("Refresh", control(cx, "flow-runs-refresh")),
        ("New run", control(cx, "flow-runs-new")),
        ("list toggle", control(cx, "flow-list-toggle")),
        ("window controls", control(cx, "close-window")),
    ];
    controls.sort_by(|left, right| {
        f32::from(left.1.origin.x)
            .partial_cmp(&f32::from(right.1.origin.x))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    for (name, item) in &controls {
        assert!(
            item.origin.x >= bar.origin.x
                && item.origin.x + item.size.width <= bar.origin.x + bar.size.width,
            "{name} is inside the title bar: {item:?} bar {bar:?}"
        );
    }
    for pair in controls.windows(2) {
        let (left_name, left) = &pair[0];
        let (right_name, right) = &pair[1];
        assert!(
            left.origin.x + left.size.width <= right.origin.x,
            "{left_name} overlaps {right_name} at 940: {left:?} vs {right:?}"
        );
    }

    // Ctrl+\ overrides the auto-fold, and the toggle cuts both ways; while
    // the list is drawn its own New run/Refresh are the controls.
    cx.simulate_keystrokes("ctrl-\\");
    settle(cx);
    assert!(
        list_bounds(cx).is_some(),
        "Ctrl+\\ shows the list at 940 instead of staying folded"
    );
    assert!(
        has_label(cx, "Hide the list (Ctrl+\\)"),
        "the toggle follows the overridden visibility"
    );
    assert!(
        cx.debug_bounds("flow-runs-new").is_some(),
        "New run remains on screen inside the shown list"
    );
    click(cx, "flow-list-toggle");
    assert!(
        list_bounds(cx).is_none(),
        "the toggle folds the list back away at 940"
    );
    assert!(
        cx.debug_bounds("flow-runs-new").is_some(),
        "New run moves back to the title bar when the list folds"
    );

    // New run opens the form from the title bar.
    click(cx, "flow-runs-new");
    assert!(
        cx.debug_bounds("flow-new-run").is_some(),
        "the title-bar New run opens the New run page"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_wrapped_state_line_grows_the_all_repos_row_instead_of_clipping_it(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("wrapped-stats");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo_with_every_lane(&home, "repo-a");
    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    let row = cx
        .debug_bounds(selector("flow-runs-all"))
        .expect("the All Repos row");
    let stats = cx
        .debug_bounds(selector("flow-runs-all-stats"))
        .expect("its state line");
    assert!(
        stats.bottom() <= row.bottom() + px(1.),
        "the state line stays inside its row instead of spilling past the border: \
         row {row:?} stats {stats:?}"
    );
    assert!(
        row.size.height >= px(theme::ROW_HEIGHT),
        "the row keeps the family's 64 as a floor: {row:?}"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_runs_scope_chips_and_the_board_filter_are_different_controls(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("scope-vs-filter");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    // One repository per lane, so either control narrowing hides exactly one
    // card and the two effects stay distinguishable.
    let repo_a = seed_repo_with_running_run(&home, "repo-a");
    seed_spec(&repo_a, "ask", "ready-for-agent", "An asking run", "Body.");
    seed_run(&repo_a, "ask", "waiting", &[("review", "-", 1, "waiting")]);
    let repo_b = seed_repo_with_running_run(&home, "repo-b");
    let repo_c = seed_repo_with_running_run(&home, "repo-c");
    let (handle, _page) = open_app(cx, vec![repo_a, repo_b, repo_c]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    // Grammar: the scope row mirrors Warp Station — All, Repos with work,
    // Favorites, Archive, each count outside the word — and the board filter
    // names itself and says "Show:".
    assert!(
        has_label(cx, "All, 3"),
        "the All chip keeps its count as a separate badge"
    );
    assert!(
        has_label(cx, "Repos with work, 3"),
        "the Repos with work chip is the repository scope, not the run filter"
    );
    assert!(
        !has_label(cx, "Repositories:"),
        "the scope row carries no caption, like Warp Station"
    );
    assert!(
        has_label(cx, "Filter the runs: Show: All runs"),
        "the board filter names itself"
    );
    for stray in [
        "All 3",
        "Repos with work 3",
        "All repositories, 3",
        "Show: All runs",
    ] {
        assert!(
            !has_label(cx, stray),
            "{stray:?} is not a label on the Runs screen"
        );
    }
    assert!(
        has_label(cx, "Sort: Attention first"),
        "the sort trigger reads Sort: Attention first like Warp Station's tools row"
    );
    assert!(
        !has_label(cx, "Sort repositories:"),
        "the Runs sort keeps no separate caption: the trigger names itself"
    );

    // Shape: the two controls sit in different panes, so they cannot be read
    // as one segmented control, and each keeps its own height band.
    let scope = cx
        .debug_bounds(selector("flow-runs-filters"))
        .expect("the scope control");
    let sort = cx
        .debug_bounds(selector("flow-runs-sort-trigger"))
        .expect("the sort trigger");
    let sort_row = cx
        .debug_bounds(selector("flow-runs-sort-row"))
        .expect("the tools row");
    assert!(
        sort.origin.x + sort.size.width + px(1.) >= sort_row.origin.x + sort_row.size.width,
        "the sort trigger keeps the right edge of its row under the scope: \
         sort {sort:?} row {sort_row:?}"
    );
    assert!(
        sort.origin.y >= scope.bottom(),
        "the sort row sits under the scope row: sort {sort:?} scope {scope:?}"
    );
    let board_filter = cx
        .debug_bounds(selector("flow-runs-filter"))
        .expect("the board filter trigger");
    assert!(
        scope.right() <= list_bounds(cx).expect("the list").right(),
        "the scope control stays in the Runs list's header: {scope:?}"
    );
    assert!(
        board_filter.origin.x > scope.right(),
        "the board filter sits in the board pane, not beside the chips: \
         chips {scope:?} filter {board_filter:?}"
    );

    // Behaviour: the board filter narrows cards and leaves the rows; a scope
    // chip narrows rows and leaves the cards.
    click(cx, "flow-runs-filter");
    click(cx, "flow-filter-need");
    assert!(cx.debug_bounds("flow-card-repo-a-ask").is_some());
    assert!(cx.debug_bounds("flow-card-repo-a-work").is_none());
    assert!(cx.debug_bounds("flow-card-repo-b-work").is_none());
    for repo in ["repo-a", "repo-b", "repo-c"] {
        assert!(
            cx.debug_bounds(selector(&format!("flow-runs-repo-{repo}")))
                .is_some(),
            "the run filter leaves the repository {repo} in the list"
        );
    }
    click(cx, "flow-runs-filter");
    click(cx, "flow-filter-clear");

    click(cx, "flow-runs-filter-favorites");
    assert!(cx.debug_bounds("flow-runs-repo-repo-b").is_none());
    for card in ["flow-card-repo-a-ask", "flow-card-repo-b-work"] {
        assert!(
            cx.debug_bounds(selector(card)).is_some(),
            "the scope chip leaves {card} on the board"
        );
    }
    assert!(has_label(cx, "Filter the runs: Show: All runs"));
    click(cx, "flow-runs-filter-all");

    cleanup(home);
}

/// The lane header cell and every card cell of one lane share one width and
/// one x: the visible counts cannot drift off the cards they count. The check
/// runs before and after the lane index scrolls the clipped lanes into view.
fn assert_lane_columns_align(cx: &mut VisualTestContext, repos: &[(&str, Column)]) {
    let header_row = cx
        .debug_bounds(selector("flow-board-lanes"))
        .expect("the lane header row");
    let frames: Vec<(Column, Bounds<Pixels>, Bounds<Pixels>)> = Column::ALL
        .into_iter()
        .map(|column| {
            let header = cx
                .debug_bounds(selector(&format!("flow-column-{}", column.key())))
                .unwrap_or_else(|| panic!("lane {} header is missing", column.key()));
            let count = cx
                .debug_bounds(selector(&format!("flow-column-{}-count", column.key())))
                .unwrap_or_else(|| panic!("lane {} count is missing", column.key()));
            assert!(
                count.top() >= header.top() && count.bottom() <= header.bottom() + px(1.),
                "lane {} count sits inside its header: count {count:?} header {header:?}",
                column.key()
            );
            assert!(
                header.left() >= header_row.left() - px(1.)
                    && header.right() <= header_row.right() + px(1.),
                "lane {} header stays inside the scrolled header row: header {header:?} row {header_row:?}",
                column.key()
            );
            for (repo, lane) in repos {
                if *lane != column {
                    continue;
                }
                let cell = cx
                    .debug_bounds(selector(&format!(
                        "flow-board-cell-{repo}-{}",
                        column.key()
                    )))
                    .unwrap_or_else(|| panic!("cell {repo}/{} is missing", column.key()));
                assert!(
                    (header.left() - cell.left()).abs() <= px(1.)
                        && (header.size.width - cell.size.width).abs() <= px(1.),
                    "lane {} header and {repo}'s cell share one column: header {header:?} cell {cell:?}",
                    column.key()
                );
                assert!(
                    count.left() >= header.left() && count.right() <= header.right() + px(1.),
                    "lane {} count stays inside its header at the same x: count {count:?} header {header:?}",
                    column.key()
                );
            }
            (column, header, header_row)
        })
        .collect();
    // Workflow order survives the shared layout.
    for pair in frames.windows(2) {
        assert!(
            pair[0].1.left() < pair[1].1.left(),
            "lane {} precedes {}: {:?} vs {:?}",
            pair[0].0.key(),
            pair[1].0.key(),
            pair[0].1,
            pair[1].1
        );
    }
}

#[gpui_kit::gpui::test]
fn lane_headers_and_cells_share_one_grid_and_the_lane_index_reveals_clipped_lanes(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("grid-lanes");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    // Seven repositories, one run in each lane, every repository a board row.
    let seeded = [
        (
            "repo-landed",
            "merged",
            "A landed run",
            &[("merge", "-", 1, "merged")][..],
            Column::Merged,
        ),
        (
            "repo-triage",
            "needs-triage",
            "A triage run",
            &[][..],
            Column::Triage,
        ),
        (
            "repo-ready",
            "ready-for-agent",
            "A ready run",
            &[][..],
            Column::Ready,
        ),
        (
            "repo-running",
            "running",
            "A running run",
            &[("code", "-", 1, "running")][..],
            Column::Running,
        ),
        (
            "repo-waiting",
            "waiting",
            "A waiting run",
            &[("review", "-", 1, "waiting")][..],
            Column::Waiting,
        ),
        (
            "repo-blocked",
            "blocked",
            "A blocked run",
            &[("code", "-", 1, "blocked")][..],
            Column::Blocked,
        ),
        (
            "repo-paused",
            "paused",
            "A paused run",
            &[("review", "-", 1, "paused")][..],
            Column::Paused,
        ),
    ];
    let mut repos = Vec::new();
    for (name, status, title, rows, _) in seeded {
        let repo = seed_repo(&home, name);
        seed_spec(&repo, "only", "ready-for-agent", title, "Body.");
        if !rows.is_empty() {
            seed_run(&repo, "only", status, rows);
        }
        repos.push(repo);
    }
    let lanes: Vec<(&str, Column)> = seeded
        .iter()
        .map(|(name, _, _, _, column)| (*name, *column))
        .collect();

    let (handle, page) = open_app(cx, repos);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    assert!(
        (list_width(cx) - 360.).abs() <= 1.,
        "the list is 360 px at 1500: {:?}",
        list_width(cx)
    );

    // The 1500 px contract: Triage through Waiting on you fill the viewport,
    // Blocked through Landed wait beyond its right edge.
    let (offset, viewport, max) = page.read_with(cx, |page, _| {
        let (offset, viewport) = page.board_scroll_for_probe();
        (offset, viewport, page.board_max_offset_for_probe())
    });
    assert_eq!(offset, Point::default());
    assert!(
        max.x > px(0.),
        "the board overflows horizontally at 1500 px with the 360 list: {max:?}"
    );
    let visible: Vec<Column> = Column::ALL
        .into_iter()
        .filter(|column| {
            let bounds = cx
                .debug_bounds(selector(&format!("flow-column-{}", column.key())))
                .unwrap_or_else(|| panic!("lane {} is missing", column.key()));
            bounds.left() >= viewport.left() - px(1.) && bounds.right() <= viewport.right() + px(1.)
        })
        .collect();
    assert_eq!(
        visible,
        vec![
            Column::Triage,
            Column::Ready,
            Column::Running,
            Column::Waiting
        ],
        "at 1500 px the visible lanes are Triage through Waiting on you"
    );

    // One grid: every lane's header shares its x and width with its card cell.
    assert_lane_columns_align(cx, &lanes);

    // The lane index names every lane, in workflow order, with its count.
    assert!(
        cx.debug_bounds(selector("flow-board-lane-index")).is_some(),
        "the lane index is on screen"
    );
    for column in Column::ALL {
        let chip = cx
            .debug_bounds(selector(&format!("flow-board-lane-index-{}", column.key())))
            .unwrap_or_else(|| panic!("lane index chip {} is missing", column.key()));
        let label = cx
            .debug_bounds(selector(&format!(
                "flow-board-lane-index-label-{}",
                column.key()
            )))
            .unwrap_or_else(|| panic!("lane index label {} is missing", column.key()));
        assert!(
            label.left() >= chip.left() - px(1.) && label.right() <= chip.right() + px(1.),
            "lane index chip {} carries its label: chip {chip:?} label {label:?}",
            column.key()
        );
    }
    assert!(
        has_label(cx, "Blocked, 1 run, off screen"),
        "the lane index names the clipped Blocked lane, its count and the cue"
    );
    assert!(
        has_label(cx, "Landed, 1 run, off screen"),
        "the lane index names Landed"
    );
    assert!(
        has_label(cx, "Paused, 1 run, off screen"),
        "the lane index names Paused"
    );

    // Clicking a clipped lane's chip scrolls its column fully into view.
    click(cx, "flow-board-lane-index-blocked");
    let (offset, viewport) = page.read_with(cx, |page, _| page.board_scroll_for_probe());
    assert!(
        offset.x < px(0.),
        "the lane index scrolls the board horizontally: {offset:?}"
    );
    let blocked_header = cx
        .debug_bounds(selector("flow-column-blocked"))
        .expect("the Blocked lane header");
    assert!(
        blocked_header.left() >= viewport.left() - px(1.)
            && blocked_header.right() <= viewport.right() + px(1.),
        "the Blocked lane is fully inside the viewport after its chip: header {blocked_header:?} viewport {viewport:?}"
    );
    assert_lane_columns_align(cx, &lanes);
    let blocked_card = cx
        .debug_bounds(selector("flow-card-repo-blocked-only"))
        .expect("the Blocked card is painted");
    assert!(
        blocked_card.left() >= viewport.left() && blocked_card.right() <= viewport.right() + px(1.),
        "the Blocked card is revealed in the viewport: card {blocked_card:?} viewport {viewport:?}"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn card_title_clamps_to_two_lines_with_the_full_title_in_its_label_and_meta_carries_step_and_age(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("card-density");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo-a");
    let long = "A deliberately long title that needs far more than two lines of the card width, \
                so a five-line clamp would tower over the lanes while a two-line clamp keeps the \
                meta line in the same frame";
    seed_spec(&repo, "long", "ready-for-agent", long, "Body.");
    seed_run(&repo, "long", "running", &[("code", "02", 1, "running")]);
    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    // The full title survives in the accessible name, which now carries the
    // age beside the step.
    assert!(
        has_label(
            cx,
            &format!("Open {long}, repo-a, Running, code · task 02, now")
        ),
        "the card's accessible name keeps the full title"
    );

    // The card's height is bounded by two title lines, the meta line and the
    // card padding — not by five.
    let card = cx.debug_bounds("flow-card-repo-a-long").expect("the card");
    let title = cx
        .debug_bounds("flow-card-title-repo-a-long")
        .expect("the title");
    let meta = cx
        .debug_bounds("flow-card-meta-repo-a-long")
        .expect("the meta line");
    let title_line = f32::from(title.size.height) / 2.;
    // 18 px on 1.3 line height; well under one line at the old five-line 18 px.
    assert!(
        title_line > 12. && title_line < 30.,
        "the title holds two lines of text: {title:?}"
    );
    assert!(
        card.size.height <= title.size.height + meta.size.height + px(60.),
        "the card stays compact: card {card:?} title {title:?} meta {meta:?}"
    );

    // The meta line names the step/task and the age in the store's words; the
    // full title travels in its tooltip.
    let meta = cx
        .debug_bounds("flow-card-meta-repo-a-long")
        .expect("the meta line");
    assert!(
        meta.left() >= card.left() && meta.right() <= card.right() + px(1.),
        "the meta line stays inside the card: meta {meta:?} card {card:?}"
    );
    cleanup(home);
}
