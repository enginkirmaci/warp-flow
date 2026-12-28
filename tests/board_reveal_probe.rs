//! Headless probe for the board cursor's scroll reveal: arrow and End keys walk
//! the repository-row board, the board scrolls the cursor's card into view on
//! both axes, the sticky repository column stays pinned, and opening a run at
//! this narrow width (the Runs list auto-folds below 1180 px) still opens the
//! run and Back restores the board with its scroll offset.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use gpui::{Bounds, Pixels, Point, TestAppContext, VisualTestContext, WindowHandle, px, size};
use warp_flow::app::Launch;
use warp_flow::host::Host;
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
        "warpflow-board-reveal-probe-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: the probe holds HOME_LOCK for its whole scenario.
    unsafe { std::env::set_var("HOME", &home) };
    home
}

/// Write one run folder into `repo`; `status` decides its lane.
fn write_run(repo: &Path, id: &str, title: &str, status: &str) {
    let issue = repo.join(".scratch").join(id);
    std::fs::create_dir_all(issue.join("issues")).expect("issue folder");
    std::fs::write(
        issue.join("spec.md"),
        format!("---\nstatus: {status}\n---\n\n# {title}\n\nBody.\n"),
    )
    .expect("spec.md");
    std::fs::write(
        warp_flow_core::layout::pinned_workflow(&issue),
        "schema = 3\nname = \"implement\"\nrevision = 1\n\n[[step]]\nid = \"code\"\n\
         kind = \"harness\"\nskill = \"code\"\nper_task = true\n",
    )
    .expect("workflow.toml");
}

/// A committed repository with `count` triage runs in one lane, so the board is
/// taller than any window.
fn seed_repo(home: &Path, name: &str, count: usize) -> PathBuf {
    let repo = home.join(name);
    std::fs::create_dir_all(&repo).expect("repository");
    for index in 1..=count {
        write_run(
            &repo,
            &format!("{index:03}-triage"),
            &format!("A triage run number {index} whose title is long enough to wrap"),
            "needs-triage",
        );
    }
    commit(&repo);
    repo
}

/// A committed repository with one Landed run in the far-right lane.
fn seed_landed_repo(home: &Path, name: &str) -> PathBuf {
    let repo = home.join(name);
    std::fs::create_dir_all(&repo).expect("repository");
    write_run(&repo, "001-landed", "A landed run", "done");
    commit(&repo);
    repo
}

fn commit(repo: &Path) {
    for args in [
        vec!["init", "--initial-branch=main", "--quiet"],
        vec!["config", "user.email", "probe@example.com"],
        vec!["config", "user.name", "Probe"],
        vec!["config", "commit.gpgsign", "false"],
        vec!["add", "-A"],
        vec!["commit", "--quiet", "-m", "runs"],
    ] {
        let status = std::process::Command::new("git")
            .args(&args)
            .current_dir(repo)
            .env("GIT_TERMINAL_PROMPT", "0")
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?} failed");
    }
}

/// A window deliberately smaller than the board, so both axes can scroll.
fn open_app(cx: &mut TestAppContext, repos: Vec<PathBuf>) -> WindowHandle<FlowApp> {
    let host = Arc::new(Host::new());
    let mut page = None;
    let handle = cx.open_window(size(px(900.), px(700.)), |window, cx| {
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

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..6 {
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));
    }
}

/// A card is visible when it sits in the board viewport to the right of the
/// sticky repository column.
fn inside(card: Bounds<Pixels>, viewport: Bounds<Pixels>) -> bool {
    card.left() >= viewport.left() + px(160.) - px(1.)
        && card.right() <= viewport.right() + px(1.)
        && card.top() >= viewport.top() - px(1.)
        && card.bottom() <= viewport.bottom() + px(1.)
}

#[gpui_kit::gpui::test]
fn the_board_reveals_the_card_under_the_cursor_on_both_axes(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("reveal");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);
    // Many stacked cards make one repository row taller than the window; the
    // second repository sits in the far-right Landed lane so the cursor's End
    // also has to scroll horizontally.
    let first = seed_repo(&home, "repo-a", 12);
    let second = seed_landed_repo(&home, "repo-b");

    let handle = open_app(cx, vec![first, second]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    let (offset, viewport, max) = handle
        .read_with(cx, |app, _| {
            let (offset, viewport) = app.board_scroll_for_probe();
            (offset, viewport, app.board_max_offset_for_probe())
        })
        .expect("the window is open");
    assert_eq!(offset, Point::default(), "the board starts at its origin");
    assert!(max.x > px(0.), "the seven lanes scroll sideways: {max:?}");
    assert!(max.y > px(0.), "the stacked cards scroll down: {max:?}");
    assert!(viewport.size.width > px(0.) && viewport.size.height > px(0.));

    // The cursor starts on the first card and walks down the stacked lane:
    // every step keeps the cursor's card in view.
    for _ in 0..12 {
        handle
            .update(cx, |app, window, cx| {
                app.press_for_probe("down", window, cx);
            })
            .expect("the window is open");
        settle(cx);
        let (cursor, card, viewport) = handle
            .read_with(cx, |app, _| {
                let cursor = app.cursor_for_probe().cloned();
                let card = cursor
                    .as_ref()
                    .and_then(|key| app.card_bounds_for_probe(key));
                (cursor, card, app.board_scroll_for_probe().1)
            })
            .expect("the window is open");
        let Some(card) = card else {
            panic!("the cursor's card {cursor:?} was not painted");
        };
        assert!(
            inside(card, viewport),
            "the cursor's card {card:?} left the viewport {viewport:?}"
        );
    }
    let (after_down, _) = handle
        .read_with(cx, |app, _| app.board_scroll_for_probe())
        .expect("the window is open");
    assert!(
        after_down.y < px(0.),
        "walking down the stacked lane scrolled the board: {after_down:?}"
    );

    // Home goes back to the first card and the board scrolls back up.
    handle
        .update(cx, |app, window, cx| {
            app.press_for_probe("home", window, cx);
        })
        .expect("the window is open");
    settle(cx);
    let (card, viewport) = handle
        .read_with(cx, |app, _| {
            let card = app
                .cursor_for_probe()
                .and_then(|key| app.card_bounds_for_probe(key));
            (card, app.board_scroll_for_probe().1)
        })
        .expect("the window is open");
    assert!(inside(card.expect("the first card is painted"), viewport));
    let (after_home, _) = handle
        .read_with(cx, |app, _| app.board_scroll_for_probe())
        .expect("the window is open");
    assert!(
        after_home.y > after_down.y,
        "Home scrolled the board back up: {after_home:?} vs {after_down:?}"
    );

    // End walks to the board's last card — across rows and into the Landed
    // lane — and the board scrolls it into view on both axes.
    handle
        .update(cx, |app, window, cx| {
            app.press_for_probe("end", window, cx);
        })
        .expect("the window is open");
    settle(cx);
    let (cursor, card, viewport, offset) = handle
        .read_with(cx, |app, _| {
            let cursor = app.cursor_for_probe().cloned();
            let card = cursor
                .as_ref()
                .and_then(|key| app.card_bounds_for_probe(key));
            (
                cursor,
                card,
                app.board_scroll_for_probe().1,
                app.board_scroll_for_probe().0,
            )
        })
        .expect("the window is open");
    assert_eq!(
        cursor.as_ref().map(|key| key.id.as_str()),
        Some("001-landed"),
        "End lands on the last card in the board's row-major order"
    );
    let card = card.expect("the last card is painted");
    assert!(
        inside(card, viewport),
        "the last card {card:?} left the viewport {viewport:?}"
    );
    assert!(
        offset.x < px(0.),
        "reaching Landed scrolled the board horizontally: {offset:?}"
    );

    // The repository column stays pinned at the viewport's left edge while
    // the Landed lane is in view.
    let repo_cell = cx
        .debug_bounds("flow-board-repo-cell-repo-b")
        .expect("the pinned repository cell");
    assert!(
        repo_cell.left() >= viewport.left() - px(1.)
            && repo_cell.right() <= viewport.left() + px(160.) + px(1.),
        "the repository cell stays pinned: cell {repo_cell:?} viewport {viewport:?}"
    );
    assert!(
        cx.debug_bounds("flow-card-repo-b-001-landed").is_some(),
        "the Landed card is on the board"
    );

    // Opening the run under the cursor opens it; the Runs scope list is
    // effectively hidden because this 900 px window is below the 1180 px
    // auto-fold, and Back returns to the board at the scroll offset it left.
    let saved = offset;
    handle
        .update(cx, |app, window, cx| {
            let key = app.cursor_for_probe().cloned().expect("a cursor");
            app.open_run_for_probe(key, window, cx);
        })
        .expect("the window is open");
    settle(cx);
    settle(cx);
    assert!(cx.debug_bounds("flow-detail").is_some(), "the run is open");
    assert!(cx.debug_bounds("flow-run").is_some());
    assert!(
        cx.debug_bounds("flow-runs-all").is_none(),
        "the Runs scope list auto-folds in this narrow window"
    );
    assert!(
        cx.debug_bounds("flow-board").is_none(),
        "the board is replaced by the open run"
    );

    // The Alt+← binding pops the one history entry the open pushed.
    cx.simulate_keystrokes("alt-left");
    settle(cx);
    let (restored, card, viewport) = handle
        .read_with(cx, |app, _| {
            let (offset, viewport) = app.board_scroll_for_probe();
            let card = app
                .cursor_for_probe()
                .and_then(|key| app.card_bounds_for_probe(key));
            (offset, card, viewport)
        })
        .expect("the window is open");
    assert!(
        cx.debug_bounds("flow-board").is_some(),
        "Back shows the board"
    );
    assert!(cx.debug_bounds("flow-detail").is_none());
    assert!(
        (restored.x - saved.x).abs() <= px(1.) && (restored.y - saved.y).abs() <= px(1.),
        "the board scroll offset came back: {restored:?} vs {saved:?}"
    );
    assert!(inside(
        card.expect("the cursor's card is painted"),
        viewport
    ));

    let _ = std::fs::remove_dir_all(&home);
}
