//! Headless probes for the shell's Wave 1 navigation work:
//!
//! - 1.7 Attention First is the board's default lens at 940 px and 1500 px,
//!   shows Waiting on you + Blocked first, and `All runs` restores the full
//!   seven-lane workflow order; no attention is an honest empty state with one
//!   step back to All runs; the lane index is a roving keyboard control.
//! - 1.6 `Ctrl+P` opens one grouped command palette (runs, repositories,
//!   flows, sections, actions); typing/arrows/Enter and mouse rows share one
//!   activation path; `Ctrl+Shift+A` opens the eligibility-aware action panel;
//!   destructive verbs open a confirmation instead of dispatching; `Ctrl+K`
//!   stays the section-local title-bar filter.
//! - Last view: section, scope, run+tab and lens persist in settings and are
//!   validated on restore, falling back when a run or repository disappeared.
//! - 1.5 keyboard-complete shell and lists: rail items, Back (aria-disabled
//!   when inert), list toggle, status popover trigger/rows/close with focus
//!   return, board filter trigger/row/Escape, Settings group rows, Documents
//!   list rows (roving), and the section-switch keys.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use gpui::{Modifiers, Point, Role, TestAppContext, VisualTestContext, WindowHandle, px, size};
use gpui_kit::test::TestQueryExt as _;
use warp_flow::app::Launch;
use warp_flow::store::{self, LastRunView, LastView, RunFilter};
use warp_flow::theme;
use warp_flow::ui::screens::{Screen, SettingsGroup};
use warp_flow::ui::window::{FlowApp, Section};

static HOME_LOCK: Mutex<()> = Mutex::new(());

fn hold_home() -> MutexGuard<'static, ()> {
    HOME_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn scratch_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!(
        "warpflow-shell-nav-probe-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: every probe holds HOME_LOCK for its whole scenario.
    unsafe { std::env::set_var("HOME", &home) };
    home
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

fn seed_repo(home: &Path, name: &str) -> PathBuf {
    let repo = home.join(name);
    std::fs::create_dir_all(repo.join(".scratch")).expect("repository folder");
    git(&repo, &["init", "--initial-branch=main", "--quiet"]);
    repo
}

fn seed_flow(repo: &Path, name: &str) {
    let path = warp_flow_core::flows::flow_path(
        repo,
        &warp_flow_core::flows::FlowRef::Named(name.to_owned()),
    );
    std::fs::create_dir_all(path.parent().expect("flow folder")).expect("flow folder");
    std::fs::write(
        &path,
        format!(
            "schema = 3\nname = \"{name}\"\nrevision = 1\n\n[[step]]\nid = \"code\"\n\
             kind = \"harness\"\nskill = \"code\"\n"
        ),
    )
    .expect("flow file");
}

fn seed_run(repo: &Path, id: &str, status: &str, step: &str, title: &str) {
    let dir = repo.join(".scratch").join(id);
    std::fs::create_dir_all(&dir).expect("issue folder");
    std::fs::write(
        dir.join("spec.md"),
        format!("---\nstatus: ready-for-agent\n---\n\n# {title}\n\nBody.\n"),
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

fn seed_every_lane(home: &Path, name: &str) -> PathBuf {
    let repo = seed_repo(home, name);
    seed_run(&repo, "wait", "waiting", "review", "Wait for me");
    seed_run(&repo, "block", "blocked", "test", "Blocked run");
    seed_run(&repo, "move", "running", "code", "Moving run");
    seed_run(&repo, "land", "done", "merge", "Landed run");
    repo
}

fn open_raw(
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

fn has_label(cx: &mut VisualTestContext, label: &str) -> bool {
    cx.update(|window, _| window.try_find_by_label(label).is_some())
}

fn focus(cx: &mut VisualTestContext, handle: &gpui::FocusHandle) {
    cx.update(|window, cx| window.focus(handle, cx));
    settle(cx);
}

fn focused(cx: &mut VisualTestContext) -> Option<gpui::FocusHandle> {
    cx.update(|window, cx| window.focused(cx))
}

#[gpui_kit::gpui::test]
fn attention_first_is_default_and_all_runs_restores_seven_lanes_at_1500(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("attention-1500");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_every_lane(&home, "repo-a");

    let (handle, page) = open_raw(cx, vec![repo], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    assert!(
        page.read_with(cx, |page, _| page.attention_first_for_probe()),
        "the board opens on Attention First"
    );
    assert!(
        has_label(cx, "Filter the runs: Show: Attention First"),
        "the filter trigger names Attention First"
    );

    // The menu labels both lenses clearly.
    click(cx, "flow-runs-filter");
    assert!(cx.debug_bounds("flow-filter-menu").is_some());
    assert!(cx.debug_bounds("flow-filter-attention-first").is_some());
    assert!(cx.debug_bounds("flow-filter-all").is_some());
    assert!(has_label(cx, "Attention First"));
    assert!(has_label(cx, "All runs"));
    click(cx, "flow-runs-filter");

    // Attention runs are first paint, in the two attention lanes only.
    for card in ["flow-card-repo-a-wait", "flow-card-repo-a-block"] {
        assert!(cx.debug_bounds(card).is_some(), "{card} is on first paint");
    }
    for card in ["flow-card-repo-a-move", "flow-card-repo-a-land"] {
        assert!(cx.debug_bounds(card).is_none(), "{card} is not in the lens");
    }
    assert!(cx.debug_bounds("flow-column-waiting").is_some());
    assert!(cx.debug_bounds("flow-column-blocked").is_some());
    assert!(
        cx.debug_bounds("flow-column-triage").is_none(),
        "Attention First does not spend width on empty earlier lanes"
    );

    // Both attention lanes fit inside the board's viewport at 1500 px.
    let (_, viewport) = page.read_with(cx, |page, _| page.board_scroll_for_probe());
    for card in ["flow-card-repo-a-wait", "flow-card-repo-a-block"] {
        let bounds = cx.debug_bounds(card).unwrap();
        assert!(
            bounds.left() >= viewport.left() - px(1.)
                && bounds.right() <= viewport.right() + px(1.),
            "{card} is inside the board viewport at 1500: {bounds:?} vs {viewport:?}"
        );
    }

    // All runs is one step back to the full seven-lane workflow order.
    click(cx, "flow-runs-filter");
    click(cx, "flow-filter-all");
    assert!(
        !page.read_with(cx, |page, _| page.attention_first_for_probe()),
        "All runs leaves the Attention First lens"
    );
    assert!(has_label(cx, "Filter the runs: Show: All runs"));
    let mut previous_x = -f32::MAX;
    for column in [
        "triage", "ready", "running", "waiting", "blocked", "paused", "merged",
    ] {
        let bounds = cx
            .debug_bounds(selector(&format!("flow-column-{column}")))
            .unwrap_or_else(|| panic!("the {column} lane is drawn in All runs"));
        let x = f32::from(bounds.origin.x);
        assert!(
            x > previous_x,
            "the seven lanes keep workflow order with {column} at {x}"
        );
        previous_x = x;
    }
    for card in ["flow-card-repo-a-move", "flow-card-repo-a-land"] {
        assert!(
            cx.debug_bounds(card).is_some(),
            "{card} returns in All runs"
        );
    }

    // Attention First comes back from the same menu.
    click(cx, "flow-runs-filter");
    click(cx, "flow-filter-attention-first");
    assert!(page.read_with(cx, |page, _| page.attention_first_for_probe()));
    assert!(has_label(cx, "Filter the runs: Show: Attention First"));

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn attention_first_fits_first_paint_at_940_and_opens_the_waiting_run(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("attention-940");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_every_lane(&home, "repo-a");

    let (handle, page) = open_raw(cx, vec![repo], 940., 520.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    assert!(has_label(cx, "Filter the runs: Show: Attention First"));
    let (_, viewport) = page.read_with(cx, |page, _| page.board_scroll_for_probe());
    let window_width = 940.;
    for card in ["flow-card-repo-a-wait", "flow-card-repo-a-block"] {
        let bounds = cx
            .debug_bounds(card)
            .unwrap_or_else(|| panic!("{card} is on first paint at 940 px"));
        assert!(
            bounds.left() >= viewport.left() - px(1.)
                && bounds.right() <= viewport.right() + px(1.),
            "{card} is inside the board viewport at 940: {bounds:?} vs {viewport:?}"
        );
        assert!(
            f32::from(bounds.origin.x) >= 0. && f32::from(bounds.right()) <= window_width,
            "{card} is inside the 940 px window: {bounds:?}"
        );
    }
    assert!(
        cx.debug_bounds("flow-column-triage").is_none(),
        "the default lens does not put the empty early lanes on first paint"
    );
    assert!(
        cx.debug_bounds("flow-runs-refresh").is_some()
            && cx.debug_bounds("flow-runs-new").is_some(),
        "the narrow title bar keeps Refresh and New run reachable"
    );

    let board_focus = page.read_with(cx, |page, _| page.board_focus_handle());
    focus(cx, &board_focus);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(
        page.read_with(cx, |page, _| page
            .selected_run_for_probe()
            .map(|key| key.id.clone()))
            == Some("wait".to_owned()),
        "Enter on first paint opens the waiting run, the first attention card"
    );
    assert!(cx.debug_bounds("flow-run").is_some());
    assert_eq!(
        page.read_with(cx, |page, _| page.screen_for_probe()),
        Some(Screen::Run)
    );

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn no_attention_shows_an_honest_empty_state_and_switches_to_all_runs(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("attention-empty");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_run(&repo, "move", "running", "code", "Moving run");
    seed_run(&repo, "land", "done", "merge", "Landed run");

    let (handle, page) = open_raw(cx, vec![repo], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    assert!(has_label(cx, "Nothing needs you right now."));
    assert!(cx.debug_bounds("flow-board-empty").is_some());
    assert!(cx.debug_bounds("flow-card-repo-a-move").is_none());
    assert!(cx.debug_bounds("flow-card-repo-a-land").is_none());

    // The switch is a real keyboard stop and Enter runs the same act a click
    // does.
    let focus_handle = page.read_with(cx, |page, _| page.empty_all_runs_focus_handle());
    focus(cx, &focus_handle);
    cx.simulate_keystrokes("enter");
    settle(cx);

    assert!(
        !page.read_with(cx, |page, _| page.attention_first_for_probe()),
        "Show all runs leaves Attention First"
    );
    assert!(has_label(cx, "Filter the runs: Show: All runs"));
    assert!(cx.debug_bounds("flow-card-repo-a-move").is_some());
    assert!(cx.debug_bounds("flow-card-repo-a-land").is_some());
    assert!(cx.debug_bounds("flow-board-empty").is_none());

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn the_lane_index_is_one_roving_tab_stop_that_reaches_every_lane(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("lane-index");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_every_lane(&home, "repo-a");

    let (handle, page) = open_raw(cx, vec![repo], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    // Start in All runs so the index has all seven lanes, and make a narrow
    // board viewport where the last lanes need revealing.
    page.update(cx, |page, cx| page.set_attention_first_for_probe(false, cx));
    settle(cx);
    assert!(has_label(cx, "Filter the runs: Show: All runs"));
    for column in [
        "triage", "ready", "running", "waiting", "blocked", "paused", "merged",
    ] {
        assert!(
            cx.debug_bounds(selector(&format!("flow-board-lane-index-{column}")))
                .is_some(),
            "the sticky index carries the {column} chip"
        );
    }
    let (_, viewport) = page.read_with(cx, |page, _| page.board_scroll_for_probe());
    let index = cx
        .debug_bounds("flow-board-lane-index")
        .expect("lane index");
    assert!(
        index.origin.y >= viewport.bottom() - px(1.),
        "the lane index stays pinned under the scroller"
    );

    let lane_focus = page.read_with(cx, |page, _| page.lane_index_focus_handle());
    focus(cx, &lane_focus);
    // End walks the roving cursor to the last lane; Enter reveals it.
    cx.simulate_keystrokes("end");
    cx.simulate_keystrokes("enter");
    settle(cx);
    let (offset, _) = page.read_with(cx, |page, _| page.board_scroll_for_probe());
    assert!(
        offset.x < px(0.),
        "revealing the last lane scrolled the board: {offset:?}"
    );
    let merged = cx.debug_bounds("flow-column-merged").expect("merged lane");
    assert!(
        merged.origin.x < viewport.right(),
        "the last lane is inside the viewport after Enter: {merged:?} vs {viewport:?}"
    );
    // Home returns to the first lane and Enter reveals it at the left edge.
    cx.simulate_keystrokes("home");
    cx.simulate_keystrokes("enter");
    settle(cx);
    let (offset, _) = page.read_with(cx, |page, _| page.board_scroll_for_probe());
    assert_eq!(offset.x, px(0.), "Home + Enter reveals the first lane");

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn ctrl_p_palette_groups_every_noun_and_runs_rows_by_keyboard_and_mouse(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("palette");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);
    let repo_a = seed_repo(&home, "repo-a");
    seed_run(&repo_a, "wait", "waiting", "review", "Wait for me");
    seed_run(&repo_a, "land", "done", "merge", "Landed run");
    seed_flow(&repo_a, "implement");
    let repo_b = seed_repo(&home, "repo-b");
    seed_run(&repo_b, "other", "waiting", "review", "Other wait");

    let (handle, page) = open_raw(cx, vec![repo_a.clone(), repo_b.clone()], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    cx.simulate_keystrokes("ctrl-p");
    settle(cx);
    assert!(page.read_with(cx, |page, _| page.palette_open_for_probe()));
    assert!(cx.debug_bounds("flow-palette").is_some());
    let labels = page.read_with(cx, |page, cx| page.palette_items_for_probe(cx));
    for expected in [
        "Wait for me",
        "Landed run",
        "repo-a",
        "repo-b",
        "implement",
        "Runs",
        "Repos",
        "Settings",
        "New run",
        "Add repository",
        "Refresh repositories",
    ] {
        assert!(
            labels.iter().any(|label| label == expected),
            "the palette lists {expected:?}: {labels:?}"
        );
    }

    // Typing filters with the one query; Enter opens the flow row.
    cx.simulate_input("implement");
    settle(cx);
    assert_eq!(
        page.read_with(cx, |page, _| page.palette_query_for_probe().to_owned()),
        "implement"
    );
    let labels = page.read_with(cx, |page, cx| page.palette_items_for_probe(cx));
    assert_eq!(labels, vec!["implement".to_owned()]);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(
        !page.read_with(cx, |page, _| page.palette_open_for_probe()),
        "Enter closes the palette"
    );
    assert_eq!(
        page.read_with(cx, |page, _| page.section_for_probe()),
        Section::Repos
    );
    assert_eq!(
        page.read_with(cx, |page, _| page.screen_for_probe()),
        Some(Screen::Workflow)
    );
    assert!(
        page.read_with(cx, |page, _| page.flow_route_for_probe())
            .is_some(),
        "the flow row opened its flow-scoped editor"
    );

    // Esc closes, and the mouse activates the same row the keyboard would.
    cx.simulate_keystrokes("ctrl-1");
    settle(cx);
    cx.simulate_keystrokes("ctrl-p");
    settle(cx);
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(!page.read_with(cx, |page, _| page.palette_open_for_probe()));

    cx.simulate_keystrokes("ctrl-p");
    settle(cx);
    cx.simulate_input("repo-b");
    settle(cx);
    let labels = page.read_with(cx, |page, cx| page.palette_items_for_probe(cx));
    let repo_row = labels
        .iter()
        .position(|label| label == "repo-b")
        .unwrap_or_else(|| panic!("the palette lists repo-b: {labels:?}"));
    click(cx, &format!("flow-palette-item-{repo_row}"));
    assert_eq!(
        page.read_with(cx, |page, _| page.section_for_probe()),
        Section::Repos
    );
    assert_eq!(
        page.read_with(cx, |page, _| page
            .selected_repo_for_probe()
            .map(Path::to_path_buf)),
        Some(repo_b.clone()),
        "the mouse row opened repo-b like the keyboard would"
    );

    // Keyboard parity: the same query and Enter opens the same repo.
    page.update(cx, |page, cx| {
        page.set_scope_for_probe(None, cx);
    });
    cx.simulate_keystrokes("ctrl-p");
    settle(cx);
    cx.simulate_input("repo-b");
    settle(cx);
    for _ in 0..repo_row {
        cx.simulate_keystrokes("down");
    }
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert_eq!(
        page.read_with(cx, |page, _| page
            .selected_repo_for_probe()
            .map(Path::to_path_buf)),
        Some(repo_b.clone()),
        "keyboard Enter and the mouse row land on the same repository"
    );

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn ctrl_k_stays_the_title_bar_filter_and_shortcuts_sheet_lists_new_keys(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("ctrl-k");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);
    let repo = seed_every_lane(&home, "repo-a");

    let (handle, page) = open_raw(cx, vec![repo], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    // Ctrl+K focuses and selects the title-bar search and filters the section.
    cx.simulate_keystrokes("ctrl-k");
    settle(cx);
    assert!(!page.read_with(cx, |page, _| page.palette_open_for_probe()));
    let search_focus = page.read_with(cx, |page, _| page.search_focus_handle_for_probe());
    assert_eq!(
        focused(cx),
        Some(search_focus),
        "Ctrl+K still focuses the title-bar search, not the palette"
    );
    cx.simulate_input("Wait");
    settle(cx);
    assert_eq!(
        page.read_with(cx, |page, _| page.query_for_probe().to_owned()),
        "Wait"
    );
    assert!(
        cx.debug_bounds("flow-card-repo-a-wait").is_some()
            && cx.debug_bounds("flow-card-repo-a-block").is_none(),
        "typing in the section filter narrows the board as before"
    );

    // The shortcut sheet lists Ctrl+K unchanged plus the new navigation keys.
    let rows = warp_flow::ui::shortcuts::shortcut_rows_for_probe();
    assert!(
        rows.iter()
            .any(|(keys, description)| keys == "Ctrl+K"
                && description == "Focus the title-bar search"),
        "Ctrl+K keeps its existing row and label: {rows:?}"
    );
    for (keys, expected) in [
        ("Ctrl+P", "Open the command palette"),
        (
            "Ctrl+Shift+A",
            "Open the action panel for the selected item",
        ),
        ("Ctrl+1", "Open the Runs section"),
        ("Ctrl+2", "Open the Repos section"),
        ("Ctrl+3", "Open the Settings section"),
    ] {
        assert!(
            rows.iter()
                .any(|(row_keys, description)| row_keys == keys && description == expected),
            "the sheet lists {keys}: {rows:?}"
        );
    }

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn contextual_action_panel_follows_the_eligibility_plan_and_confirms_destructive_verbs(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("actions");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);
    let repo = seed_repo(&home, "repo-a");
    seed_run(&repo, "wait", "waiting", "review", "Wait for me");
    seed_run(&repo, "land", "done", "merge", "Landed run");

    let (handle, page) = open_raw(cx, vec![repo.clone()], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    // Open the waiting run through the palette so the selected run is real.
    cx.simulate_keystrokes("ctrl-p");
    settle(cx);
    cx.simulate_input("Wait for me");
    settle(cx);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(cx.debug_bounds("flow-run").is_some());

    cx.simulate_keystrokes("ctrl-shift-a");
    settle(cx);
    assert!(
        page.read_with(cx, |page, _| page.palette_open_for_probe())
            && page.read_with(cx, |page, _| page.palette_actions_mode_for_probe()),
        "Ctrl+Shift+A opens the contextual action panel"
    );
    let labels = page.read_with(cx, |page, cx| page.palette_items_for_probe(cx));
    let destructive = page.read_with(cx, |page, cx| page.palette_destructive_for_probe(cx));
    assert_eq!(
        labels.first().map(String::as_str),
        Some("Continue the run"),
        "the eligibility primary is first: {labels:?}"
    );
    let abandon = labels
        .iter()
        .position(|label| label == "Abandon the run")
        .expect("the run plan offers Abandon");
    assert!(destructive[abandon], "Abandon is marked destructive");
    assert!(
        labels.iter().any(|label| label == "Open the run folder")
            && labels.iter().any(|label| label == "Copy run id"),
        "the panel lists the safe run verbs: {labels:?}"
    );

    // Activating Abandon opens a confirmation instead of dispatching it.
    let record = repo.join(".scratch/wait/run.md");
    let before = std::fs::read_to_string(&record).expect("run.md before");
    cx.simulate_input("Abandon");
    settle(cx);
    let labels = page.read_with(cx, |page, cx| page.palette_items_for_probe(cx));
    assert_eq!(labels, vec!["Abandon the run".to_owned()]);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(
        page.read_with(cx, |page, _| page.palette_confirm_for_probe()),
        "the destructive row opens its confirmation"
    );
    assert_eq!(
        std::fs::read_to_string(&record).expect("run.md before confirm"),
        before,
        "the record is untouched until a person confirms"
    );
    assert_eq!(
        focused(cx),
        Some(page.read_with(cx, |page, _| page.palette_confirm_cancel_focus_handle())),
        "the safe Cancel is the default focus"
    );
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(!page.read_with(cx, |page, _| page.palette_confirm_for_probe()));
    assert_eq!(
        std::fs::read_to_string(&record).expect("run.md after cancel"),
        before
    );

    // A finished run offers no Start/Resume/Abandon verb, only its real ones.
    cx.simulate_keystrokes("ctrl-p");
    settle(cx);
    cx.simulate_input("Landed run");
    settle(cx);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(cx.debug_bounds("flow-run").is_some());
    cx.simulate_keystrokes("ctrl-shift-a");
    settle(cx);
    let labels = page.read_with(cx, |page, cx| page.palette_items_for_probe(cx));
    for absent in [
        "Start the run",
        "Continue the run",
        "Retry the failed gate",
        "Abandon the run",
    ] {
        assert!(
            !labels.iter().any(|label| label == absent),
            "a landed run never offers {absent:?}: {labels:?}"
        );
    }
    assert!(
        labels.iter().any(|label| label == "Archive the run"),
        "the panel still offers the real terminal verb: {labels:?}"
    );
    let destructive = page.read_with(cx, |page, cx| page.palette_destructive_for_probe(cx));
    assert!(
        !destructive.iter().any(|flag| *flag),
        "a landed run has no destructive verb"
    );

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn last_view_restores_run_tab_and_filter_and_falls_back_when_the_run_disappears(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("last-view");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);
    let repo_a = seed_repo(&home, "repo-a");
    seed_run(&repo_a, "wait", "waiting", "review", "Wait for me");
    seed_run(&repo_a, "move", "running", "code", "Moving run");
    let repo_b = seed_repo(&home, "repo-b");
    seed_run(&repo_b, "other", "waiting", "review", "Other wait");

    let (first_handle, first) = open_raw(cx, vec![repo_a.clone(), repo_b.clone()], 1500., 960.);
    let mut vcx = VisualTestContext::from_window(first_handle.into(), cx);
    vcx.update(|window, _| window.activate_window());
    settle(&mut vcx);

    // Filter to Running, open the moving run, switch to Changes.
    click(&mut vcx, "flow-runs-filter");
    click(&mut vcx, "flow-filter-running");
    click(&mut vcx, "flow-card-repo-a-move");
    click(&mut vcx, "flow-nav-changes");
    settle(&mut vcx);
    assert_eq!(
        first.read_with(&vcx, |app, _| app
            .selected_run_for_probe()
            .map(|key| key.id.clone())),
        Some("move".to_owned())
    );
    let saved = store::Settings::load().last_view.expect("last view saved");
    assert_eq!(saved.section, "runs");
    assert_eq!(saved.filter, "running");
    assert_eq!(saved.run.as_ref().map(|run| run.id.as_str()), Some("move"));
    assert_eq!(
        saved.run.as_ref().map(|run| run.tab.as_str()),
        Some("changes")
    );

    // A second window on the same home opens where the first left off.
    let (second_handle, second) = open_raw(cx, vec![repo_a.clone(), repo_b.clone()], 1500., 960.);
    let mut vcx2 = VisualTestContext::from_window(second_handle.into(), cx);
    settle(&mut vcx2);
    assert_eq!(
        second.read_with(&vcx2, |app, _| app.section_for_probe()),
        Section::Runs
    );
    assert_eq!(
        second.read_with(&vcx2, |app, _| app.screen_for_probe()),
        Some(Screen::Changes),
        "the saved tab restores"
    );
    assert_eq!(
        second.read_with(&vcx2, |app, _| app
            .selected_run_for_probe()
            .map(|key| key.id.clone())),
        Some("move".to_owned())
    );
    assert_eq!(
        second.read_with(&vcx2, |app, _| app.filter_for_probe()),
        RunFilter::Running
    );
    assert!(!second.read_with(&vcx2, |app, _| app.attention_first_for_probe()));

    // Remove the run and open a third window: the missing run falls back to
    // the board instead of opening an empty run pane.
    std::fs::remove_dir_all(repo_a.join(".scratch/move")).expect("remove the run");
    let (third_handle, third) = open_raw(cx, vec![repo_a.clone(), repo_b.clone()], 1500., 960.);
    let mut vcx3 = VisualTestContext::from_window(third_handle.into(), cx);
    settle(&mut vcx3);
    assert_eq!(
        third.read_with(&vcx3, |app, _| app.selected_run_for_probe().cloned()),
        None,
        "the disappeared run is not restored"
    );
    assert_eq!(
        third.read_with(&vcx3, |app, _| app.screen_for_probe()),
        None,
        "the board is the fallback"
    );
    assert_eq!(
        third.read_with(&vcx3, |app, _| app.section_for_probe()),
        Section::Runs
    );
    assert!(vcx3.debug_bounds("flow-board").is_some());

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn last_view_falls_back_when_the_repository_or_keys_are_invalid(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("last-view-fallback");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_run(&repo, "wait", "waiting", "review", "Wait for me");

    store::Settings::update(|saved| {
        saved.repos = vec![repo.clone()];
        saved.last_view = Some(LastView {
            section: "repos".to_owned(),
            repo: Some(home.join("gone-repo")),
            run: None,
            filter: "attention-first".to_owned(),
        });
    });
    let (first_handle, first) = open_raw(cx, vec![repo.clone()], 1500., 960.);
    let mut vcx = VisualTestContext::from_window(first_handle.into(), cx);
    settle(&mut vcx);
    assert_eq!(
        first.read_with(&vcx, |app, _| app.section_for_probe()),
        Section::Repos
    );
    assert_eq!(
        first.read_with(&vcx, |app, _| app
            .selected_repo_for_probe()
            .map(Path::to_path_buf)),
        None,
        "a repository that no longer exists falls back to All Repos"
    );
    assert_eq!(
        first.read_with(&vcx, |app, _| app.screen_for_probe()),
        Some(Screen::RepoFlows)
    );

    // Unknown section, filter and tab keys read as the default Attention First
    // Runs board with no open run.
    store::Settings::update(|saved| {
        saved.last_view = Some(LastView {
            section: "bogus".to_owned(),
            repo: Some(home.join("also-gone")),
            run: Some(LastRunView {
                repo: home.join("also-gone"),
                id: "nope".to_owned(),
                tab: "bogus".to_owned(),
            }),
            filter: "bogus".to_owned(),
        });
    });
    let (second_handle, second) = open_raw(cx, vec![repo.clone()], 1500., 960.);
    let mut vcx2 = VisualTestContext::from_window(second_handle.into(), cx);
    settle(&mut vcx2);
    assert_eq!(
        second.read_with(&vcx2, |app, _| app.section_for_probe()),
        Section::Runs
    );
    assert!(second.read_with(&vcx2, |app, _| app.attention_first_for_probe()));
    assert_eq!(
        second.read_with(&vcx2, |app, _| app.selected_run_for_probe().cloned()),
        None
    );
    assert_eq!(
        second.read_with(&vcx2, |app, _| app.filter_for_probe()),
        RunFilter::All
    );
    assert!(second.read_with(&vcx2, |app, _| app.selected_repo_for_probe().is_none()));

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn the_shell_and_lists_are_keyboard_complete_with_focus_return(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("keyboard");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);
    let repo = seed_repo(&home, "repo-a");
    seed_run(&repo, "wait", "waiting", "review", "Wait for me");
    seed_run(&repo, "land", "done", "merge", "Landed run");

    let (handle, page) = open_raw(cx, vec![repo.clone()], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    // Disabled Back is exposed as a disabled button; the enabled one works.
    cx.update(|window, _| {
        let back = window.find_by_label("Back");
        assert_eq!(back.role(), Some(Role::Button));
        assert_eq!(
            back.disabled(),
            Some(true),
            "an inert Back is announced disabled"
        );
    });

    // Rail items are real focus stops: Enter/Space switch sections.
    let repos_rail = page.read_with(cx, |page, _| page.rail_focus_handle(Section::Repos));
    focus(cx, &repos_rail);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert_eq!(
        page.read_with(cx, |page, _| page.section_for_probe()),
        Section::Repos
    );
    let settings_rail = page.read_with(cx, |page, _| page.rail_focus_handle(Section::Settings));
    focus(cx, &settings_rail);
    cx.simulate_keystrokes("space");
    settle(cx);
    assert_eq!(
        page.read_with(cx, |page, _| page.section_for_probe()),
        Section::Settings
    );

    // Back is enabled now and Enter pops one entry.
    cx.update(|window, _| {
        assert_ne!(
            window.find_by_label("Back").disabled(),
            Some(true),
            "an enabled Back is not announced disabled"
        );
    });
    let back_focus = page.read_with(cx, |page, _| page.back_focus_handle());
    focus(cx, &back_focus);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert_eq!(
        page.read_with(cx, |page, _| page.section_for_probe()),
        Section::Repos
    );

    // Section switch keys work and are independent of the rail.
    cx.simulate_keystrokes("ctrl-3");
    settle(cx);
    assert_eq!(
        page.read_with(cx, |page, _| page.section_for_probe()),
        Section::Settings
    );
    cx.simulate_keystrokes("ctrl-1");
    settle(cx);
    assert_eq!(
        page.read_with(cx, |page, _| page.section_for_probe()),
        Section::Runs
    );

    // Settings group rows are real focus stops with Enter/Space.
    cx.simulate_keystrokes("ctrl-3");
    settle(cx);
    let notifications = page.read_with(cx, |page, _| {
        page.settings_group_focus_handle(SettingsGroup::Notifications)
    });
    focus(cx, &notifications);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(cx.debug_bounds("settings-row-notify-waiting").is_some());
    assert!(cx.debug_bounds("settings-row-text-size").is_none());
    let files = page.read_with(cx, |page, _| {
        page.settings_group_focus_handle(SettingsGroup::Files)
    });
    focus(cx, &files);
    cx.simulate_keystrokes("space");
    settle(cx);
    assert!(cx.debug_bounds("settings-row-folder").is_some());
    cx.simulate_keystrokes("ctrl-1");
    settle(cx);

    // The list toggle is a keyboard stop in both directions.
    let toggle = page.read_with(cx, |page, _| page.list_toggle_focus_handle());
    focus(cx, &toggle);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-list").is_none(),
        "Enter on the toggle folds the list away"
    );
    focus(cx, &toggle);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-list").is_some(),
        "Enter on the toggle brings the list back"
    );

    // The board filter trigger opens by keyboard; its All runs row runs by
    // keyboard and returns focus to the trigger; Escape returns focus too.
    let filter_focus = page.read_with(cx, |page, _| page.filter_focus_handle());
    focus(cx, &filter_focus);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(cx.debug_bounds("flow-filter-menu").is_some());
    let all_runs = page.read_with(cx, |page, _| page.filter_all_focus_handle());
    focus(cx, &all_runs);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(!page.read_with(cx, |page, _| page.attention_first_for_probe()));
    assert_eq!(focused(cx), Some(filter_focus.clone()));
    focus(cx, &filter_focus);
    cx.simulate_keystrokes("enter");
    settle(cx);
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(cx.debug_bounds("flow-filter-menu").is_none());
    assert_eq!(
        focused(cx),
        Some(filter_focus),
        "Escape on the menu returns focus to its trigger"
    );

    // Go back to Attention First so the status popover is exercised on the
    // waiting run: trigger -> Escape closes and returns focus.
    cx.simulate_keystrokes("ctrl-shift-a");
    settle(cx);
    cx.simulate_keystrokes("escape");
    settle(cx);
    let status_focus = page.read_with(cx, |page, _| page.status_focus_handle());
    focus(cx, &status_focus);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(cx.debug_bounds("flow-status-popover").is_some());
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(cx.debug_bounds("flow-status-popover").is_none());
    assert_eq!(
        focused(cx),
        Some(status_focus.clone()),
        "Escape closes the popover and returns focus to the trigger"
    );

    // Reopen on the list, focus the close button (like the roving list focus
    // below) and press Enter on it: closes and returns focus to the trigger.
    focus(cx, &status_focus);
    cx.simulate_keystrokes("enter");
    settle(cx);
    let close_focus = page.read_with(cx, |page, _| page.status_close_focus_for_probe());
    focus(cx, &close_focus);
    settle(cx);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-status-popover").is_none(),
        "Enter on the close button closes the popover"
    );
    assert_eq!(focused(cx), Some(status_focus.clone()));

    // The popover's rows are one roving list: Escape from it returns focus,
    // arrows walk the rows and Enter opens the cursor's run.
    focus(cx, &status_focus);
    cx.simulate_keystrokes("enter");
    settle(cx);
    let list_focus = page.read_with(cx, |page, _| page.status_list_focus_handle());
    focus(cx, &list_focus);
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(cx.debug_bounds("flow-status-popover").is_none());
    assert_eq!(focused(cx), Some(status_focus.clone()));

    focus(cx, &status_focus);
    cx.simulate_keystrokes("enter");
    settle(cx);
    focus(cx, &list_focus);
    cx.simulate_keystrokes("down");
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-run").is_some(),
        "Enter on the roving list opens the cursor's run row"
    );
    assert_eq!(
        page.read_with(cx, |page, _| page
            .selected_run_for_probe()
            .map(|key| key.id.clone())),
        Some("land".to_owned()),
        "Down moved to the second run row (the landed run)"
    );
    assert!(!page.read_with(cx, |page, _| page.palette_open_for_probe()));

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn documents_rows_are_a_roving_keyboard_list(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("documents");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);
    let repo = seed_repo(&home, "repo-a");
    seed_run(&repo, "wait", "waiting", "review", "Wait for me");
    std::fs::write(repo.join(".scratch/wait/notes.md"), "# Notes\n\nExtra.\n").expect("notes");
    std::fs::write(repo.join(".scratch/wait/plan.md"), "# Plan\n\nSteps.\n").expect("plan");

    let (handle, page) = open_raw(cx, vec![repo], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);
    click(cx, "flow-card-repo-a-wait");
    click(cx, "flow-nav-documents");
    for _ in 0..5 {
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));
    }
    assert!(cx.debug_bounds("flow-screen-documents").is_some());
    let rows_focus = page.read_with(cx, |page, cx| {
        page.screens_for_probe()
            .documents_for_probe()
            .read(cx)
            .rows_focus_handle()
    });
    focus(cx, &rows_focus);
    let initial = page.read_with(cx, |page, cx| {
        let screen = page.screens_for_probe().documents_for_probe();
        let screen = screen.read(cx);
        (
            screen.active_document_for_probe(),
            screen.cursor_document_for_probe(),
        )
    });
    assert_eq!(
        initial.0, initial.1,
        "the roving cursor starts on the open document"
    );

    // Down moves the cursor; Enter opens the document under it.
    cx.simulate_keystrokes("down");
    settle(cx);
    let cursor = page.read_with(cx, |page, cx| {
        page.screens_for_probe()
            .documents_for_probe()
            .read(cx)
            .cursor_document_for_probe()
    });
    assert!(cursor.is_some());
    assert_ne!(
        cursor, initial.0,
        "Down moved the cursor to another document"
    );
    cx.simulate_keystrokes("enter");
    settle(cx);
    let active = page.read_with(cx, |page, cx| {
        page.screens_for_probe()
            .documents_for_probe()
            .read(cx)
            .active_document_for_probe()
    });
    assert_eq!(active, cursor, "Enter opened the cursor's document");

    // Space works the same way on the next row.
    cx.simulate_keystrokes("down");
    settle(cx);
    let cursor2 = page.read_with(cx, |page, cx| {
        page.screens_for_probe()
            .documents_for_probe()
            .read(cx)
            .cursor_document_for_probe()
    });
    assert_ne!(cursor2, cursor);
    cx.simulate_keystrokes("space");
    settle(cx);
    let active2 = page.read_with(cx, |page, cx| {
        page.screens_for_probe()
            .documents_for_probe()
            .read(cx)
            .active_document_for_probe()
    });
    assert_eq!(active2, cursor2, "Space opened the cursor's document");

    let _ = std::fs::remove_dir_all(&home);
}
