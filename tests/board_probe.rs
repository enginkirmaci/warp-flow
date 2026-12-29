//! Headless probes for the Runs section: the real repository scope list, the
//! seven-lane repository-row board, scope/filter/query narrowing, contextual
//! empty states, the board cursor and the actions a card, repository row and
//! star carry. Every run and repository is seeded on disk; no fixture run is
//! rendered.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use gpui::{Modifiers, Point, Role, TestAppContext, VisualTestContext, WindowHandle, px, size};
use gpui_kit::test::TestQueryExt as _;
use gpui_kit::test::TestWindowExt as _;
use warp_flow::app::Launch;
use warp_flow::store::{Column, RunFilter};
use warp_flow::theme;
use warp_flow::ui::screens::Screen;
use warp_flow::ui::window::{FlowApp, Section};

/// `HOME` is process-global and `gpui_kit::init` resolves the shared settings
/// from it, so the scenarios take turns on one lock.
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
        "warpflow-board-probe-{name}-{}",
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

/// A configured folder that is not a git repository: the list shows its note
/// rather than dropping the row.
fn seed_not_a_repo(home: &Path, name: &str) -> PathBuf {
    let repo = home.join(name);
    std::fs::create_dir_all(&repo).expect("plain folder");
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

fn open_app(
    cx: &mut TestAppContext,
    repos: Vec<PathBuf>,
) -> (WindowHandle<FlowApp>, gpui::Entity<FlowApp>) {
    let (handle, page) = open_app_raw(cx, repos);
    cx.update(|app| {
        page.update(app, |page, cx| {
            page.set_filter_for_probe(RunFilter::All, cx);
        });
    });
    (handle, page)
}

/// Open the board on its real default lens (Attention First) without
/// switching to All runs: the default-board probes use this.
fn open_app_raw(
    cx: &mut TestAppContext,
    repos: Vec<PathBuf>,
) -> (WindowHandle<FlowApp>, gpui::Entity<FlowApp>) {
    let mut page = None;
    let handle = cx.open_window(size(px(1500.), px(960.)), |window, cx| {
        let app = FlowApp::new(Launch { repos }, window, cx);
        page = Some(cx.entity());
        app
    });
    (handle, page.expect("the window entity exists"))
}

fn open_app_wide(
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

fn cursor_id(cx: &mut VisualTestContext, page: &gpui::Entity<FlowApp>) -> String {
    page.read_with(cx, |page, _| {
        page.cursor_for_probe()
            .map(|key| key.id.clone())
            .expect("the cursor is on a run")
    })
}

fn assert_card_in_column(cx: &mut VisualTestContext, card: &str, column: Column) {
    let card_bounds = cx
        .debug_bounds(selector(card))
        .unwrap_or_else(|| panic!("{card} is not on the board"));
    let column_selector = format!("flow-column-{}", column.key());
    let column_bounds = cx
        .debug_bounds(selector(&column_selector))
        .unwrap_or_else(|| panic!("lane {} is not on the board", column.key()));
    assert!(
        card_bounds.origin.x >= column_bounds.origin.x
            && card_bounds.origin.x + card_bounds.size.width
                <= column_bounds.origin.x + column_bounds.size.width,
        "{card} is not inside the {} lane",
        column.key()
    );
    assert!(
        card_bounds.origin.y >= column_bounds.origin.y,
        "{card} starts above the {} lane",
        column.key()
    );
}

#[gpui_kit::gpui::test]
fn the_board_draws_seven_ordered_lanes_and_repository_rows_with_cards(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("lanes");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo_a = seed_repo(&home, "repo-a");
    let repo_b = seed_repo(&home, "repo-b");
    let repo_c = seed_repo(&home, "repo-c");
    // Real runs in four lanes; one carries a current step and task.
    seed_spec(
        &repo_a,
        "moving",
        "ready-for-agent",
        "A moving run",
        "Body.",
    );
    seed_run(
        &repo_a,
        "moving",
        "running",
        &[("code", "02", 1, "running")],
    );
    seed_spec(&repo_a, "ready", "ready-for-agent", "A ready run", "Body.");
    seed_spec(
        &repo_a,
        "paused",
        "ready-for-agent",
        "A paused run",
        "Body.",
    );
    seed_run(&repo_a, "paused", "paused", &[("review", "-", 1, "paused")]);
    seed_spec(&repo_b, "landed", "done", "A landed run", "Body.");
    seed_run(&repo_b, "landed", "merged", &[("merge", "-", 1, "merged")]);

    let (handle, page) = open_app(cx, vec![repo_a.clone(), repo_b.clone(), repo_c.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    page.read_with(cx, |page, _| {
        let snapshot = page.snapshot_for_probe();
        assert_eq!(snapshot.repos.len(), 3, "three configured repositories");
        assert_eq!(snapshot.runs().count(), 4, "four real runs");
    });

    // Seven lanes, workflow order, every lane header carrying its visible
    // count even when the count is zero.
    let lanes = [
        (Column::Triage, "Triage: 0 visible"),
        (Column::Ready, "Ready: 1 visible"),
        (Column::Running, "Running: 1 visible"),
        (Column::Waiting, "Waiting on you: 0 visible"),
        (Column::Blocked, "Blocked: 0 visible"),
        (Column::Paused, "Paused: 1 visible"),
        (Column::Merged, "Landed: 1 visible"),
    ];
    let mut last_x = None;
    for (column, label) in lanes {
        let lane_selector = format!("flow-column-{}", column.key());
        let bounds = cx
            .debug_bounds(selector(lane_selector.as_str()))
            .unwrap_or_else(|| panic!("lane {} is missing", column.key()));
        if let Some(previous) = last_x {
            assert!(
                bounds.origin.x > previous,
                "lane {} is out of workflow order",
                column.key()
            );
        }
        last_x = Some(bounds.origin.x);
        let named = cx.update(|window, _| {
            let header = window.find_by_label(label);
            header.role()
        });
        assert_eq!(
            named,
            Some(Role::ColumnHeader),
            "lane {} names its visible count",
            column.key()
        );
    }

    assert_card_in_column(cx, "flow-card-repo-a-moving", Column::Running);
    assert_card_in_column(cx, "flow-card-repo-a-ready", Column::Ready);
    assert_card_in_column(cx, "flow-card-repo-a-paused", Column::Paused);
    assert_card_in_column(cx, "flow-card-repo-b-landed", Column::Merged);

    // The card's accessible name carries its real title, lane, step/task and
    // age.
    cx.update(|window, _| {
        let card = window.find_by_label("Open A moving run, repo-a, Running, code · task 02, now");
        assert_eq!(card.role(), Some(Role::Button));
    });

    // Rows exist only where a repository has visible cards: repo-c is a real
    // no-runs repository in the list, never a fabricated board row.
    assert!(cx.debug_bounds("flow-board-row-repo-a").is_some());
    assert!(cx.debug_bounds("flow-board-row-repo-b").is_some());
    assert!(
        cx.debug_bounds("flow-board-row-repo-c").is_none(),
        "a repository with no runs has no board row"
    );
    assert!(
        cx.debug_bounds("flow-runs-repo-repo-c").is_some(),
        "the no-runs repository still appears in the Runs list"
    );
    assert!(
        cx.debug_bounds("flow-runs-repo-empty-repo-c").is_some(),
        "the no-runs repository reads as having no work yet"
    );
    let rows = [
        cx.debug_bounds("flow-board-row-repo-a")
            .expect("repo-a row"),
        cx.debug_bounds("flow-board-row-repo-b")
            .expect("repo-b row"),
    ];
    assert!(
        rows[0].origin.y < rows[1].origin.y,
        "board rows keep the snapshot's repository order"
    );

    // Header text comes from the real scan and the board model.
    cx.update(|window, _| {
        assert_eq!(
            window.find_by_label("All Repos").role(),
            Some(Role::Heading)
        );
        assert_eq!(
            window
                .find_by_label("0 of 4 needs you · 4 runs · 2 dirty")
                .role(),
            Some(Role::Status)
        );
        assert_eq!(
            window.find_by_label("4 runs visible").role(),
            Some(Role::Status)
        );
        assert_eq!(
            window
                .find_by_label("1 running · 1 paused · 1 ready · 1 landed")
                .role(),
            Some(Role::Status)
        );
    });

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn selecting_a_repository_narrows_the_board_and_names_it(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("scope");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo_a = seed_repo(&home, "repo-a");
    let repo_b = seed_repo(&home, "repo-b");
    seed_spec(&repo_a, "run-a", "ready-for-agent", "Run A", "Body.");
    seed_run(&repo_a, "run-a", "running", &[("code", "-", 1, "running")]);
    seed_spec(&repo_b, "run-b", "ready-for-agent", "Run B", "Body.");
    seed_run(&repo_b, "run-b", "running", &[("code", "-", 1, "running")]);

    let (handle, page) = open_app(cx, vec![repo_a.clone(), repo_b.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    assert!(cx.debug_bounds("flow-card-repo-a-run-a").is_some());
    assert!(cx.debug_bounds("flow-card-repo-b-run-b").is_some());
    assert!(cx.debug_bounds("flow-board-row-repo-a").is_some());
    assert!(cx.debug_bounds("flow-board-row-repo-b").is_some());
    // Both repositories are real rows in the Runs list beside the board.
    assert!(cx.debug_bounds("flow-runs-all").is_some());
    assert!(cx.debug_bounds("flow-runs-repo-repo-a").is_some());
    assert!(cx.debug_bounds("flow-runs-repo-repo-b").is_some());

    // Clicking a repository narrows the board to its row and titles it.
    click(cx, "flow-runs-repo-repo-a");
    page.read_with(cx, |page, _| {
        assert_eq!(
            page.selected_repo_for_probe(),
            Some(repo_a.as_path()),
            "the Runs list row is the scope"
        );
    });
    assert!(cx.debug_bounds("flow-card-repo-a-run-a").is_some());
    assert!(
        cx.debug_bounds("flow-card-repo-b-run-b").is_none(),
        "the other repository's cards leave the board"
    );
    assert!(
        cx.debug_bounds("flow-board-row-repo-b").is_none(),
        "the other repository's row leaves the board"
    );
    assert!(
        cx.debug_bounds("flow-runs-repo-repo-b").is_some(),
        "the Runs list keeps every repository under a scope"
    );
    cx.update(|window, _| {
        assert_eq!(
            window.find_by_label("repo-a").role(),
            Some(Role::Heading),
            "the board header names the narrowed repository"
        );
    });
    assert!(cx.debug_bounds("flow-board-row-repo-a").is_some());

    // All Repos clears the scope and brings the other row back.
    click(cx, "flow-runs-all");
    page.read_with(cx, |page, _| {
        assert_eq!(page.selected_repo_for_probe(), None);
    });
    assert!(cx.debug_bounds("flow-card-repo-a-run-a").is_some());
    assert!(cx.debug_bounds("flow-card-repo-b-run-b").is_some());
    cx.update(|window, _| {
        assert_eq!(
            window.find_by_label("All Repos").role(),
            Some(Role::Heading)
        );
    });

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_runs_list_shows_real_repositories_favorites_ages_states_and_notes(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("list");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo_a = seed_repo(&home, "repo-a");
    let repo_b = seed_repo(&home, "repo-b");
    let repo_c = seed_not_a_repo(&home, "repo-c");
    seed_spec(
        &repo_a,
        "waiting",
        "ready-for-agent",
        "Waiting run",
        "Body.",
    );
    seed_run(
        &repo_a,
        "waiting",
        "waiting",
        &[("review", "-", 1, "waiting")],
    );
    seed_spec(&repo_a, "moving", "ready-for-agent", "Moving run", "Body.");
    seed_run(&repo_a, "moving", "running", &[("code", "-", 1, "running")]);
    seed_spec(&repo_a, "landed", "done", "Landed run", "Body.");
    seed_run(&repo_a, "landed", "merged", &[("merge", "-", 1, "merged")]);

    let (handle, page) = open_app(cx, vec![repo_a.clone(), repo_b.clone(), repo_c.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // The real header line counts the whole scan, unfiltered.
    cx.update(|window, _| {
        let summary = window.find_by_label("1 of 3 needs you · 3 runs · 1 dirty");
        assert_eq!(summary.role(), Some(Role::Status));
    });

    // Repository rows carry their star, name, latest age, real state counts
    // and the configured order; a repo with no runs still appears.
    cx.update(|window, _| {
        assert_eq!(
            window
                .find_by_label(
                    "repo-a, 3 runs, 1 waiting on you, 1 running, 1 landed, uncommitted, not a favorite"
                )
                .role(),
            Some(Role::Button)
        );
        assert_eq!(
            window
                .find_by_label("repo-b, 0 runs, No runs yet, not a favorite")
                .role(),
            Some(Role::Button)
        );
    });
    assert!(cx.debug_bounds("flow-runs-repo-age-repo-a").is_some());
    assert!(cx.debug_bounds("flow-runs-repo-empty-repo-b").is_some());
    // A folder that does not open as a repository keeps its row and shows the
    // scan note instead of disappearing.
    assert!(cx.debug_bounds("flow-runs-repo-repo-c").is_some());
    assert!(cx.debug_bounds("flow-runs-repo-note-repo-c").is_some());

    // All Repos is the default scope row with the unfiltered total and states.
    cx.update(|window, _| {
        assert_eq!(
            window
                .find_by_label("All Repos, 3 runs, 1 waiting on you, 1 running, 1 landed")
                .role(),
            Some(Role::Button)
        );
        let stars = window.find_all_by_label("Add repo-a to favorites");
        assert_eq!(stars.len(), 2, "the list and the board each carry the star");
        assert!(stars.iter().all(|star| star.role() == Some(Role::Button)));
    });

    // Starring the repository moves it into the Favorites band and persists the
    // choice; the board's scope is untouched.
    assert!(
        cx.debug_bounds("flow-runs-band-favorites").is_none(),
        "nothing is starred at launch"
    );
    click(cx, "flow-runs-star-repo-a");
    page.read_with(cx, |page, _| {
        assert!(
            page.settings_for_probe().is_favorite(&repo_a),
            "the star writes the real favorites setting"
        );
        assert_eq!(
            page.selected_repo_for_probe(),
            None,
            "starring does not narrow the board"
        );
    });
    assert!(cx.debug_bounds("flow-runs-band-favorites").is_some());
    let favorites = cx.debug_bounds("flow-runs-band-favorites").expect("band");
    let rest = cx
        .debug_bounds("flow-runs-band-repositories")
        .expect("band");
    let row = cx.debug_bounds("flow-runs-repo-repo-a").expect("row");
    assert!(favorites.origin.y < row.origin.y && row.origin.y < rest.origin.y);

    // The board row's star toggles the same setting and keeps its scope.
    click(cx, "flow-board-star-repo-a");
    page.read_with(cx, |page, _| {
        assert!(
            !page.settings_for_probe().is_favorite(&repo_a),
            "the board star unstars the repository"
        );
    });
    assert!(
        cx.debug_bounds("flow-runs-band-favorites").is_none(),
        "the Favorites band leaves with its last repository"
    );
    assert!(cx.debug_bounds("flow-card-repo-a-moving").is_some());

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_scope_list_cursor_selects_a_repository_from_the_keyboard(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("scope-keyboard");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo_a = seed_repo(&home, "repo-a");
    let repo_b = seed_repo(&home, "repo-b");
    seed_spec(&repo_a, "run-a", "ready-for-agent", "Run A", "Body.");
    seed_run(&repo_a, "run-a", "running", &[("code", "-", 1, "running")]);
    seed_spec(&repo_b, "run-b", "ready-for-agent", "Run B", "Body.");
    seed_run(&repo_b, "run-b", "running", &[("code", "-", 1, "running")]);

    let (handle, page) = open_app(cx, vec![repo_a.clone(), repo_b.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    let list_focus = page.read_with(cx, |page, _| page.runs_list_focus_handle());
    cx.update(|window, cx| window.focus(&list_focus, cx));
    settle(cx);

    // Down walks the scope rows without selecting them; Enter supplies the
    // repository scope and brings the board's cursor with it.
    cx.simulate_keystrokes("down");
    settle(cx);
    page.read_with(cx, |page, _| {
        assert_eq!(
            page.selected_repo_for_probe(),
            None,
            "moving the list cursor does not change the scope"
        );
    });
    cx.simulate_keystrokes("enter");
    settle(cx);
    page.read_with(cx, |page, _| {
        assert_eq!(
            page.selected_repo_for_probe(),
            Some(repo_b.as_path()),
            "Attention first puts the newer seed's run (repo-b) first"
        );
    });

    // The list keeps its keyboard path for the next choice.
    let list_focus = page.read_with(cx, |page, _| page.runs_list_focus_handle());
    cx.update(|window, cx| window.focus(&list_focus, cx));
    settle(cx);
    cx.simulate_keystrokes("down");
    cx.simulate_keystrokes("enter");
    settle(cx);
    page.read_with(cx, |page, _| {
        assert_eq!(page.selected_repo_for_probe(), Some(repo_a.as_path()));
    });

    // Home returns to All Repos and Enter clears the scope.
    let list_focus = page.read_with(cx, |page, _| page.runs_list_focus_handle());
    cx.update(|window, cx| window.focus(&list_focus, cx));
    settle(cx);
    cx.simulate_keystrokes("home");
    cx.simulate_keystrokes("enter");
    settle(cx);
    page.read_with(cx, |page, _| {
        assert_eq!(page.selected_repo_for_probe(), None);
    });
    assert!(cx.debug_bounds("flow-card-repo-a-run-a").is_some());
    assert!(cx.debug_bounds("flow-card-repo-b-run-b").is_some());

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn filter_scope_and_query_show_the_contextual_empty_states_and_clear_filters(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("empty");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo_a = seed_repo(&home, "repo-a");
    let repo_b = seed_repo(&home, "repo-b");
    let repo_c = seed_repo(&home, "repo-c");
    seed_spec(&repo_a, "ask", "ready-for-agent", "An asking run", "Body.");
    seed_run(&repo_a, "ask", "waiting", &[("review", "-", 1, "waiting")]);
    seed_spec(&repo_a, "move", "ready-for-agent", "A moving run", "Body.");
    seed_run(&repo_a, "move", "running", &[("code", "-", 1, "running")]);
    seed_spec(&repo_b, "done", "done", "A landed run", "Body.");
    seed_run(&repo_b, "done", "merged", &[("merge", "-", 1, "merged")]);

    let (handle, page) = open_app(cx, vec![repo_a.clone(), repo_b.clone(), repo_c.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let history =
        |cx: &mut VisualTestContext| page.read_with(cx, |page, _| page.history_len_for_probe());
    assert_eq!(history(cx), 0);

    // The board's filter says what it filters and sits beside the board's own
    // count; the Runs list's scope chips say they scope repositories.
    let find = |cx: &mut VisualTestContext, label: &str| {
        cx.update(|window, _| window.try_find_by_label(label))
    };
    assert!(
        find(cx, "Filter the runs: Show: All runs").is_some(),
        "the board filter names itself and the active filter: {:?}",
        cx.update(|window, _| window
            .elements()
            .iter()
            .filter_map(|element| element.label().map(str::to_owned))
            .filter(|label| label.contains("Filter"))
            .collect::<Vec<_>>()),
    );

    // The filter menu is on the board header; choosing Landed narrows the
    // board, summary and count without touching the Runs list's totals.
    click(cx, "flow-runs-filter");
    assert!(cx.debug_bounds("flow-filter-menu").is_some());
    assert!(cx.debug_bounds("flow-filter-clear").is_none());
    click(cx, "flow-filter-landed");
    assert!(
        find(cx, "Filter the runs: Show: Landed").is_some(),
        "the trigger's word follows the active filter"
    );
    assert!(cx.debug_bounds("flow-card-repo-b-done").is_some());
    assert!(cx.debug_bounds("flow-card-repo-a-move").is_none());
    assert!(cx.debug_bounds("flow-card-repo-a-ask").is_none());
    assert!(
        cx.debug_bounds("flow-runs-repo-repo-a").is_some(),
        "the Runs list keeps every repository under a filter"
    );
    assert!(
        find(cx, "All, 3").is_some(),
        "the scope chips are unchanged by a run filter"
    );
    cx.update(|window, _| {
        assert_eq!(
            window.find_by_label("1 run visible").role(),
            Some(Role::Status)
        );
        assert_eq!(window.find_by_label("1 landed").role(), Some(Role::Status));
    });
    // Clear filters is present while a filter is active.
    click(cx, "flow-runs-filter");
    assert!(cx.debug_bounds("flow-filter-clear").is_some());
    click(cx, "flow-filter-clear");
    assert!(cx.debug_bounds("flow-card-repo-a-move").is_some());
    assert!(cx.debug_bounds("flow-card-repo-a-ask").is_some());
    assert_eq!(history(cx), 0, "filter changes never push history");

    // A query with no match removes every card and row and prints the exact
    // search sentence. The query is memory-only view state.
    let _ = handle.update(cx, |page, _, cx| {
        page.set_query_for_probe("zzz", cx);
    });
    settle(cx);
    assert!(cx.debug_bounds("flow-board-empty").is_some());
    assert!(cx.debug_bounds("flow-card-repo-a-move").is_none());
    assert!(cx.debug_bounds("flow-board-row-repo-a").is_none());
    cx.update(|window, _| {
        assert_eq!(
            window.find_by_label("No run matches this search.").role(),
            Some(Role::Status)
        );
    });
    let _ = handle.update(cx, |page, _, cx| {
        page.set_query_for_probe("", cx);
    });
    settle(cx);
    assert!(cx.debug_bounds("flow-board-empty").is_none());
    assert_eq!(history(cx), 0, "typing in search never pushes history");

    // A filter with no run in the selected scope prints the filter sentence.
    click(cx, "flow-runs-repo-repo-a");
    click(cx, "flow-runs-filter");
    click(cx, "flow-filter-landed");
    assert!(cx.debug_bounds("flow-board-empty").is_some());
    assert!(cx.debug_bounds("flow-board-row-repo-a").is_none());
    cx.update(|window, _| {
        assert_eq!(
            window.find_by_label("No runs match this filter.").role(),
            Some(Role::Status)
        );
    });
    click(cx, "flow-runs-filter");
    click(cx, "flow-filter-clear");
    assert!(cx.debug_bounds("flow-card-repo-a-move").is_some());

    // A selected scope with no runs at all prints the no-runs sentence above
    // seven empty lane headers and no fabricated row.
    click(cx, "flow-runs-repo-repo-c");
    assert!(cx.debug_bounds("flow-board-empty").is_some());
    assert!(cx.debug_bounds("flow-board-row-repo-c").is_none());
    assert!(cx.debug_bounds("flow-column-triage").is_some());
    assert!(cx.debug_bounds("flow-column-merged").is_some());
    cx.update(|window, _| {
        assert_eq!(
            window
                .find_by_label("No runs yet. A new run starts in Triage.")
                .role(),
            Some(Role::Status)
        );
    });

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn an_unknown_scope_names_itself_instead_of_promising_no_runs_yet(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("unknown-scope");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo_a = seed_repo(&home, "repo-a");
    seed_spec(&repo_a, "ask", "ready-for-agent", "An asking run", "Body.");
    seed_run(&repo_a, "ask", "waiting", &[("review", "-", 1, "waiting")]);
    let repo_b = seed_repo(&home, "repo-b");
    seed_spec(&repo_b, "done", "done", "A landed run", "Body.");
    seed_run(&repo_b, "done", "merged", &[("merge", "-", 1, "merged")]);

    let (handle, page) = open_app(cx, vec![repo_a.clone(), repo_b.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    let history =
        |cx: &mut VisualTestContext| page.read_with(cx, |page, _| page.history_len_for_probe());
    let find = |cx: &mut VisualTestContext, label: &str| {
        cx.update(|window, _| window.try_find_by_label(label).is_some())
    };

    // The scan dropping the selected repository is the live unknown scope: the
    // board names the scope instead of promising a new run starts there.
    let unknown = home.join("repo-unknown");
    assert!(
        page.read_with(cx, |page, _| page
            .snapshot_for_probe()
            .repo(&unknown)
            .is_none()),
        "the fixture's scope path is not in the scan"
    );
    handle
        .update(cx, |app, _, cx| {
            app.set_scope_for_probe(Some(unknown.clone()), cx)
        })
        .expect("the window is open");
    settle(cx);
    assert!(cx.debug_bounds("flow-board-empty").is_some());
    assert!(
        find(
            cx,
            "This repository is not in the current scan: repo-unknown"
        ),
        "an unknown scope names itself"
    );
    assert!(
        !find(cx, "No runs yet. A new run starts in Triage."),
        "an unknown scope never promises a new run starts there"
    );
    cx.update(|window, _| {
        assert_eq!(
            window.find_by_label("repo-unknown").role(),
            Some(Role::Heading),
            "the header names the scope, not All Repos"
        );
    });
    assert_eq!(history(cx), 0, "the scope itself is not a history push");
    assert!(cx.debug_bounds("flow-board-row-repo-a").is_none());
    assert!(cx.debug_bounds("flow-board-row-repo-b").is_none());

    // A scan, filter or query change reconciles a stale scope back to All
    // Repos rather than leaving the board on a repository the scan dropped.
    // The ordering (an unknown scope outranks a filter and a query) is the
    // model's own unit test; the window never reaches that shape because it
    // reconciles the scope away first.
    page.update(cx, |page, cx| {
        page.set_filter_for_probe(warp_flow::store::RunFilter::Need, cx);
        page.set_query_for_probe("zzz", cx);
    });
    settle(cx);
    assert_eq!(
        page.read_with(cx, |page, _| page
            .selected_repo_for_probe()
            .map(Path::to_path_buf)),
        None,
        "the stale scope is reconciled away"
    );
    assert!(find(cx, "No run matches this search."));
    page.update(cx, |page, cx| {
        page.set_filter_for_probe(warp_flow::store::RunFilter::All, cx);
        page.set_query_for_probe("", cx);
    });
    settle(cx);
    assert!(cx.debug_bounds("flow-card-repo-a-ask").is_some());
    assert!(cx.debug_bounds("flow-card-repo-b-done").is_some());

    // An archived repository that is still in the snapshot keeps its own
    // board: with no runs it reads the no-runs sentence under its own name.
    let repo_empty = seed_repo(&home, "repo-empty");
    let (handle2, page2) = open_app(cx, vec![repo_a.clone(), repo_empty.clone()]);
    let cx = VisualTestContext::from_window(handle2.into(), cx).into_mut();
    settle(cx);
    page2.update(cx, |app, cx| {
        app.set_archived_for_probe(repo_empty.clone(), true, cx);
    });
    settle(cx);
    assert!(cx.debug_bounds("flow-board-row-repo-a").is_some());
    assert!(
        cx.debug_bounds("flow-board-row-repo-empty").is_none(),
        "an archived repository stays out of All Repos"
    );
    page2.update(cx, |app, cx| {
        app.set_scope_for_probe(Some(repo_empty.clone()), cx);
    });
    settle(cx);
    assert!(
        cx.debug_bounds("flow-board-row-repo-empty").is_none(),
        "an archived scope with no runs shows no row"
    );
    assert!(cx.update(|window, _| {
        window
            .try_find_by_label("No runs yet. A new run starts in Triage.")
            .is_some()
    }));
    cx.update(|window, _| {
        assert_eq!(
            window.find_by_label("repo-empty").role(),
            Some(Role::Heading)
        );
    });

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn clicking_a_card_opens_the_run_and_keeps_the_runs_list_and_history(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("open-run");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo_a = seed_repo(&home, "repo-a");
    let repo_b = seed_repo(&home, "repo-b");
    seed_spec(
        &repo_a,
        "detail-run",
        "ready-for-agent",
        "A detail run",
        "Body.",
    );
    seed_run(
        &repo_a,
        "detail-run",
        "running",
        &[("code", "-", 1, "running")],
    );
    seed_spec(
        &repo_b,
        "other-run",
        "ready-for-agent",
        "Another run",
        "Body.",
    );
    seed_run(
        &repo_b,
        "other-run",
        "running",
        &[("code", "-", 1, "running")],
    );

    let (handle, page) = open_app(cx, vec![repo_a.clone(), repo_b.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    assert!(cx.debug_bounds("flow-board").is_some());
    assert_eq!(
        page.read_with(cx, |page, _| page.history_len_for_probe()),
        0
    );

    click(cx, "flow-card-repo-a-detail-run");
    assert!(
        cx.debug_bounds("flow-detail").is_some(),
        "the run pane opens"
    );
    assert!(cx.debug_bounds("flow-run").is_some(), "on the Run tab");
    assert!(
        cx.debug_bounds("flow-runs-all").is_some()
            && cx.debug_bounds("flow-runs-repo-repo-b").is_some(),
        "the Runs scope list stays beside the open run"
    );
    assert!(
        cx.debug_bounds("flow-board").is_none(),
        "the board makes way for the open run's detail"
    );
    page.read_with(cx, |page, _| {
        assert_eq!(
            page.selected_run_for_probe().map(|key| key.id.as_str()),
            Some("detail-run")
        );
        assert_eq!(page.history_len_for_probe(), 1, "opening a run pushes once");
    });

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_board_cursor_walks_cells_and_skips_empty_ones(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("cursor");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo_a = seed_repo(&home, "repo-a");
    let repo_b = seed_repo(&home, "repo-b");
    seed_spec(&repo_a, "a-code", "ready-for-agent", "A code run", "Body.");
    seed_run(&repo_a, "a-code", "running", &[("code", "-", 1, "running")]);
    seed_spec(&repo_a, "a-land", "done", "A landed run", "Body.");
    seed_run(&repo_a, "a-land", "merged", &[("merge", "-", 1, "merged")]);
    seed_spec(&repo_b, "b-code", "ready-for-agent", "B code run", "Body.");
    seed_run(&repo_b, "b-code", "running", &[("code", "-", 1, "running")]);
    seed_spec(
        &repo_b,
        "b-wait",
        "ready-for-agent",
        "B waiting run",
        "Body.",
    );
    seed_run(
        &repo_b,
        "b-wait",
        "waiting",
        &[("review", "-", 1, "waiting")],
    );

    let (handle, page) = open_app(cx, vec![repo_a, repo_b]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    let focus = page.read_with(cx, |page, _| page.board_focus_handle());
    cx.update(|window, cx| window.focus(&focus, cx));
    settle(cx);

    // Row-major board order, workflow-ordered lanes: a-code is first.
    assert_eq!(cursor_id(cx, &page), "a-code");

    // Down stays in the Running lane and skips the empty lane cells.
    cx.simulate_keystrokes("down");
    settle(cx);
    assert_eq!(cursor_id(cx, &page), "b-code");
    cx.simulate_keystrokes("down");
    settle(cx);
    assert_eq!(
        cursor_id(cx, &page),
        "b-code",
        "the lane ends at its last card"
    );
    cx.simulate_keystrokes("up");
    settle(cx);
    assert_eq!(cursor_id(cx, &page), "a-code");

    // Right skips the empty lanes between Running and Landed in repo-a's row.
    cx.simulate_keystrokes("right");
    settle(cx);
    assert_eq!(cursor_id(cx, &page), "a-land");
    cx.simulate_keystrokes("left");
    settle(cx);
    assert_eq!(cursor_id(cx, &page), "a-code");
    cx.simulate_keystrokes("end");
    settle(cx);
    assert_eq!(
        cursor_id(cx, &page),
        "b-wait",
        "End lands on the board's last card in row-major order"
    );
    cx.simulate_keystrokes("home");
    settle(cx);
    assert_eq!(cursor_id(cx, &page), "a-code");

    // A filter that hides the cursor's card moves the cursor to a visible one
    // and never stops on a hidden cell.
    click(cx, "flow-runs-filter");
    click(cx, "flow-filter-need");
    assert!(cx.debug_bounds("flow-card-repo-a-a-code").is_none());
    assert!(cx.debug_bounds("flow-card-repo-b-b-wait").is_some());
    assert_eq!(cursor_id(cx, &page), "b-wait");

    cx.update(|window, cx| window.focus(&focus, cx));
    settle(cx);
    for key in ["down", "up", "left", "right", "down"] {
        cx.simulate_keystrokes(key);
        settle(cx);
        assert_eq!(
            cursor_id(cx, &page),
            "b-wait",
            "{key} stays on a shown card"
        );
    }

    // Enter opens the run under the cursor and pushes the board view.
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(cx.debug_bounds("flow-run").is_some());
    page.read_with(cx, |page, _| {
        assert_eq!(
            page.selected_run_for_probe().map(|key| key.id.as_str()),
            Some("b-wait")
        );
        assert_eq!(page.history_len_for_probe(), 1);
    });

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_board_layout_uses_minimum_lanes_sticky_repository_column_and_a_scrolling_header(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("layout");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo_a = seed_repo(&home, "repo-a");
    let repo_b = seed_repo(&home, "repo-b");
    seed_spec(
        &repo_a,
        "moving",
        "ready-for-agent",
        "A moving run",
        "Body.",
    );
    seed_run(&repo_a, "moving", "running", &[("code", "-", 1, "running")]);
    seed_spec(&repo_b, "landed", "done", "A landed run", "Body.");
    seed_run(&repo_b, "landed", "merged", &[("merge", "-", 1, "merged")]);

    let (handle, page) = open_app(cx, vec![repo_a.clone(), repo_b.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    // 226 px lanes, 210 px cards and a 160 px repository column at the minimum.
    let lane = cx
        .debug_bounds("flow-column-triage")
        .expect("the first lane header");
    assert!(
        (lane.size.width - px(226.)).abs() <= px(1.),
        "lane width is 226 at the minimum: {:?}",
        lane.size.width
    );
    let card = cx
        .debug_bounds("flow-card-repo-a-moving")
        .expect("the moving card");
    assert!(
        (card.size.width - px(210.)).abs() <= px(1.),
        "card width is 210 at the minimum lane: {:?}",
        card.size.width
    );
    let repo_column = cx
        .debug_bounds("flow-board-repo-cell-repo-a")
        .expect("the repository cell");
    assert!(
        (repo_column.size.width - px(160.)).abs() <= px(1.),
        "repository column width is 160: {:?}",
        repo_column.size.width
    );

    // At 1500 px the board is wider than its viewport and scrolls sideways.
    let (offset, _viewport, max) = page.read_with(cx, |page, _| {
        let (offset, viewport) = page.board_scroll_for_probe();
        (offset, viewport, page.board_max_offset_for_probe())
    });
    assert_eq!(offset, Point::default());
    assert!(
        max.x > px(0.),
        "the seven lanes overflow horizontally at 1500 px: {max:?}"
    );
    let header_before = cx
        .debug_bounds("flow-column-merged")
        .expect("the Landed lane header");

    // End walks to the last card (Landed); the board scrolls horizontally to
    // show it, the lane header moves with it, and the repository column stays
    // pinned at the board's left edge.
    let focus = page.read_with(cx, |page, _| page.board_focus_handle());
    cx.update(|window, cx| window.focus(&focus, cx));
    settle(cx);
    cx.simulate_keystrokes("end");
    settle(cx);
    let (offset, viewport) = page.read_with(cx, |page, _| page.board_scroll_for_probe());
    let card = cx
        .debug_bounds("flow-card-repo-b-landed")
        .expect("the Landed card is painted");
    let merged_after = cx
        .debug_bounds("flow-column-merged")
        .expect("the Landed lane header");
    let repo_after = cx
        .debug_bounds("flow-board-repo-cell-repo-a")
        .expect("the repository cell after scrolling");
    assert!(
        offset.x < px(0.),
        "End scrolled the board horizontally: {offset:?}"
    );
    assert!(
        card.left() >= viewport.left() && card.right() <= viewport.right() + px(1.),
        "the Landed card was revealed inside the viewport: card {card:?} viewport {viewport:?}"
    );
    assert!(
        merged_after.origin.x < header_before.origin.x,
        "the lane header scrolls horizontally with the cards"
    );
    assert!(
        (repo_after.origin.x - repo_column.origin.x).abs() <= px(1.),
        "the repository column stays pinned: before {repo_column:?} after {repo_after:?}"
    );
    assert!(
        repo_after.left() >= viewport.left() - px(1.)
            && repo_after.right() <= viewport.left() + px(160.) + px(1.),
        "the sticky repository column stays inside the board's left edge"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn an_unstarted_run_is_deletable_from_its_head_and_card_context_menu(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("unstarted-delete");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo_a = seed_repo(&home, "repo-a");
    seed_spec(
        &repo_a,
        "fresh",
        "ready-for-agent",
        "Fresh unstarted run",
        "Body.",
    );
    let issue = repo_a.join(".scratch").join("fresh");
    assert!(!issue.join("run.md").exists(), "fixture never started");

    let (handle, _page) = open_app(cx, vec![repo_a.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    let card = cx.debug_bounds("flow-card-repo-a-fresh").expect("the card");
    cx.simulate_click(card.center(), Modifiers::default());
    settle(cx);
    assert!(
        cx.debug_bounds("flow-run-head-delete").is_some()
            && cx.debug_bounds("flow-run-head-abandon").is_none(),
        "an unstarted run's head offers Delete directly and no Abandon"
    );
    let back = cx.debug_bounds("flow-run-back").expect("the Back button");
    cx.simulate_click(back.center(), Modifiers::default());
    settle(cx);

    let card = cx.debug_bounds("flow-card-repo-a-fresh").expect("the card");
    let at = card.center();
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, gpui::MouseButton::Right, Modifiers::default());
    settle(cx);
    assert!(
        cx.debug_bounds("flow-board-card-menu").is_some()
            && cx.debug_bounds("flow-card-menu-delete").is_some()
            && cx.debug_bounds("flow-card-menu-abandon").is_none(),
        "right-clicking an unstarted card opens its menu with Delete and no Abandon"
    );

    let delete = cx
        .debug_bounds("flow-card-menu-delete")
        .expect("Delete row");
    cx.simulate_click(delete.center(), Modifiers::default());
    settle(cx);
    assert!(
        cx.debug_bounds("flow-board-card-menu").is_none()
            && cx.debug_bounds("flow-palette-confirm").is_some()
            && issue.exists(),
        "choosing Delete closes the menu and opens the confirmation before deleting"
    );

    let go = cx
        .debug_bounds("flow-palette-confirm-go")
        .expect("confirm button");
    cx.simulate_click(go.center(), Modifiers::default());
    settle(cx);
    assert!(
        !issue.exists() && cx.debug_bounds("flow-card-repo-a-fresh").is_none(),
        "confirming removes the unstarted folder and its board card"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn board_card_context_menu_abandon_asks_in_the_modal_before_writing(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("card-abandon-menu");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo_a = seed_repo(&home, "repo-a");
    seed_spec(&repo_a, "held", "running", "A running record", "Body.");
    seed_run(&repo_a, "held", "running", &[]);
    let run_md = repo_a.join(".scratch").join("held").join("run.md");

    let (handle, _page) = open_app(cx, vec![repo_a.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    let card = cx.debug_bounds("flow-card-repo-a-held").expect("the card");
    let at = card.center();
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, gpui::MouseButton::Right, Modifiers::default());
    settle(cx);
    assert!(
        cx.debug_bounds("flow-card-menu-abandon").is_some()
            && cx.debug_bounds("flow-card-menu-delete").is_none(),
        "a paused card's context menu offers Abandon and not Delete"
    );

    let abandon = cx
        .debug_bounds("flow-card-menu-abandon")
        .expect("Abandon row");
    cx.simulate_click(abandon.center(), Modifiers::default());
    settle(cx);
    assert!(
        cx.debug_bounds("flow-board-card-menu").is_none()
            && cx.debug_bounds("flow-palette-confirm").is_some(),
        "Abandon from the card menu closes the menu and opens the modal confirmation"
    );

    let cancel = cx
        .debug_bounds("flow-palette-confirm-cancel")
        .expect("Cancel button");
    cx.simulate_click(cancel.center(), Modifiers::default());
    settle(cx);
    assert!(
        std::fs::read_to_string(run_md)
            .expect("run.md")
            .contains("status: running"),
        "cancelling the confirmation leaves the record untouched"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn wheel_overscroll_at_board_ends_keeps_repository_column_pinned(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("sticky-overscroll");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo_a = seed_repo(&home, "repo-a");
    let repo_b = seed_repo(&home, "repo-b");
    seed_spec(
        &repo_a,
        "moving",
        "ready-for-agent",
        "A moving run",
        "Body.",
    );
    seed_run(&repo_a, "moving", "running", &[("code", "-", 1, "running")]);
    seed_spec(&repo_b, "landed", "done", "A landed run", "Body.");
    seed_run(&repo_b, "landed", "merged", &[("merge", "-", 1, "merged")]);

    let (handle, page) = open_app(cx, vec![repo_a.clone(), repo_b.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    let repo_before = cx
        .debug_bounds("flow-board-repo-cell-repo-a")
        .expect("the repository cell");
    let corner_before = cx
        .debug_bounds("flow-board-corner")
        .expect("the sticky lane-header corner");
    let scroller = cx
        .debug_bounds("flow-board-scroll")
        .expect("the board scroller");
    let max = page.read_with(cx, |page, _| page.board_max_offset_for_probe());
    assert!(max.x > px(0.), "the board overflows horizontally: {max:?}");

    // Walk toward the right end with wheel ticks, then keep scrolling past
    // both ends. After every tick the painted repository cell and the sticky
    // header corner must sit where they did at rest.
    cx.simulate_mouse_move(scroller.center(), None, Modifiers::default());
    for step in 0..18 {
        let delta_x = if step < 9 { -120. } else { 120. };
        cx.simulate_event(gpui::ScrollEvent {
            position: scroller.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(delta_x), px(0.))),
            modifiers: Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });

        let (offset, _) = page.read_with(cx, |page, _| page.board_scroll_for_probe());
        let repo_after = cx
            .debug_bounds("flow-board-repo-cell-repo-a")
            .expect("the repository cell after scrolling");
        let corner_after = cx
            .debug_bounds("flow-board-corner")
            .expect("the lane-header corner after scrolling");
        assert!(
            offset.x <= px(0.) && offset.x >= -max.x - px(1.),
            "the painted board offset stays inside its range: offset {offset:?} max {max:?}"
        );
        assert!(
            (repo_after.origin.x - repo_before.origin.x).abs() <= px(1.),
            "wheel delta {delta_x} must not move the repository cell: before {repo_before:?} after {repo_after:?}"
        );
        assert!(
            (corner_after.origin.x - corner_before.origin.x).abs() <= px(1.),
            "wheel delta {delta_x} must not move the header corner: before {corner_before:?} after {corner_after:?}"
        );
    }

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn wide_windows_grow_lanes_and_remove_horizontal_overflow(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("wide");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo_a = seed_repo(&home, "repo-a");
    seed_spec(
        &repo_a,
        "moving",
        "ready-for-agent",
        "A moving run",
        "Body.",
    );
    seed_run(&repo_a, "moving", "running", &[("code", "-", 1, "running")]);

    let (handle, page) = open_app_wide(cx, vec![repo_a], 2600., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let max = page.read_with(cx, |page, _| page.board_max_offset_for_probe());
    assert_eq!(
        max.x,
        px(0.),
        "a wide window grows the lanes instead of scrolling: {max:?}"
    );
    let lane = cx.debug_bounds("flow-column-triage").expect("first lane");
    assert!(
        lane.size.width > px(226.),
        "lanes grow past their minimum in a wide window: {:?}",
        lane.size.width
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn rows_hug_their_tallest_cell_and_the_board_stays_top_aligned(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("rows");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let short = seed_repo(&home, "short");
    let tall = seed_repo(&home, "tall");
    seed_spec(&short, "one", "ready-for-agent", "One card", "Body.");
    seed_run(&short, "one", "running", &[("code", "-", 1, "running")]);
    for index in 1..=3 {
        let id = format!("card-{index}");
        seed_spec(&tall, &id, "ready-for-agent", "A stacked card", "Body.");
        seed_run(&tall, &id, "running", &[("code", "-", 1, "running")]);
    }

    let (handle, _page) = open_app(cx, vec![short, tall]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let short_row = cx.debug_bounds("flow-board-row-short").expect("short row");
    let tall_row = cx.debug_bounds("flow-board-row-tall").expect("tall row");
    assert!(
        tall_row.size.height > short_row.size.height,
        "a row hugs its tallest cell: short {short_row:?} tall {tall_row:?}"
    );
    let (_, viewport) = _page.read_with(cx, |page, _| page.board_scroll_for_probe());
    assert!(
        tall_row.bottom() < viewport.bottom(),
        "the stage stays top-aligned with empty space below: row {tall_row:?} viewport {viewport:?}"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn waiting_and_blocked_cards_carry_attention_edges_and_running_cards_a_progress_line(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("cues");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    warpui_kit_core::motion::set_reduced(false);

    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "waiting", "ready-for-agent", "Waiting run", "Body.");
    seed_run(
        &repo,
        "waiting",
        "waiting",
        &[("review", "-", 1, "waiting")],
    );
    seed_spec(&repo, "blocked", "ready-for-agent", "Blocked run", "Body.");
    seed_run(&repo, "blocked", "blocked", &[("code", "-", 1, "blocked")]);
    seed_spec(&repo, "moving", "ready-for-agent", "Moving run", "Body.");
    seed_run(&repo, "moving", "running", &[("code", "-", 1, "running")]);
    seed_spec(&repo, "ready", "ready-for-agent", "Ready run", "Body.");

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // Only Waiting on you and Blocked cards take an inset attention edge.
    assert!(cx.debug_bounds("flow-card-edge-repo-a-waiting").is_some());
    assert!(cx.debug_bounds("flow-card-edge-repo-a-blocked").is_some());
    assert!(cx.debug_bounds("flow-card-edge-repo-a-moving").is_none());
    assert!(cx.debug_bounds("flow-card-edge-repo-a-ready").is_none());
    // Only the running card carries the progress line.
    assert!(cx.debug_bounds("flow-card-running-repo-a-moving").is_some());
    assert!(
        cx.debug_bounds("flow-card-running-repo-a-waiting")
            .is_none()
    );
    assert!(
        cx.debug_bounds("flow-card-running-repo-a-blocked")
            .is_none()
    );

    // Under reduced motion the running line stays as a calm static mark
    // instead of an animation; the card still names the work.
    warpui_kit_core::motion::set_reduced(true);
    settle(cx);
    assert!(warpui_kit_core::motion::reduced());
    assert!(
        cx.debug_bounds("flow-card-running-repo-a-moving").is_some(),
        "the running line remains under reduced motion"
    );
    assert!(
        cx.debug_bounds("flow-card-repo-a-moving").is_some(),
        "the card remains under reduced motion"
    );
    warpui_kit_core::motion::set_reduced(false);
    settle(cx);

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_board_filter_narrows_cards_and_the_scope_chips_narrow_repositories(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("filter-vs-scope");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    // Three repositories over two lanes: narrowing either control hides a
    // different set, so a passing assertion cannot come from the other one.
    let repo_a = seed_repo(&home, "repo-a");
    seed_spec(&repo_a, "ask", "ready-for-agent", "An asking run", "Body.");
    seed_run(&repo_a, "ask", "waiting", &[("review", "-", 1, "waiting")]);
    let repo_b = seed_repo(&home, "repo-b");
    seed_spec(&repo_b, "done", "done", "A landed run", "Body.");
    seed_run(&repo_b, "done", "merged", &[("merge", "-", 1, "merged")]);
    let repo_c = seed_repo(&home, "repo-c");
    seed_spec(&repo_c, "move", "ready-for-agent", "A moving run", "Body.");
    seed_run(&repo_c, "move", "running", &[("code", "-", 1, "running")]);

    let (handle, page) = open_app(cx, vec![repo_a, repo_b, repo_c]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let find = |cx: &mut VisualTestContext, label: &str| {
        cx.update(|window, _| window.try_find_by_label(label).is_some())
    };
    assert!(
        find(cx, "All, 3"),
        "the Runs scope control is Warp Station's repository scope"
    );
    assert!(
        find(cx, "Filter the runs: Show: All runs"),
        "the board control names the thing it filters"
    );

    // Direction 1: the board filter narrows the cards and leaves the list's
    // repositories and the selected scope alone.
    click(cx, "flow-runs-filter");
    click(cx, "flow-filter-need");
    assert!(cx.debug_bounds("flow-card-repo-a-ask").is_some());
    assert!(cx.debug_bounds("flow-card-repo-b-done").is_none());
    assert!(cx.debug_bounds("flow-card-repo-c-move").is_none());
    for repo in ["repo-a", "repo-b", "repo-c"] {
        assert!(
            cx.debug_bounds(selector(&format!("flow-runs-repo-{repo}")))
                .is_some(),
            "the run filter leaves the repository row {repo} in the list"
        );
    }
    assert!(
        find(cx, "All, 3"),
        "the run filter does not move the scope chips"
    );
    assert!(
        find(cx, "Filter the runs: Show: Needs you"),
        "the trigger's word follows the filter"
    );
    page.read_with(cx, |page, _| {
        assert_eq!(
            page.selected_repo_for_probe(),
            None,
            "the run filter never selects a repository"
        );
    });

    click(cx, "flow-runs-filter");
    assert!(cx.debug_bounds("flow-filter-clear").is_some());
    click(cx, "flow-filter-clear");
    assert!(cx.debug_bounds("flow-card-repo-b-done").is_some());
    assert!(cx.debug_bounds("flow-card-repo-c-move").is_some());

    // Direction 2: a scope chip narrows the repository rows and leaves every
    // card where it was.
    click(cx, "flow-runs-filter-favorites");
    assert!(cx.debug_bounds("flow-runs-repo-repo-a").is_none());
    assert!(cx.debug_bounds("flow-runs-repo-repo-b").is_none());
    assert!(cx.debug_bounds("flow-runs-repo-repo-c").is_none());
    assert!(find(cx, "All, 3"));
    for card in [
        "flow-card-repo-a-ask",
        "flow-card-repo-b-done",
        "flow-card-repo-c-move",
    ] {
        assert!(
            cx.debug_bounds(selector(card)).is_some(),
            "a scope chip leaves the card {card} on the board"
        );
    }
    assert!(
        find(cx, "Filter the runs: Show: All runs"),
        "a scope chip does not move the board filter"
    );
    page.read_with(cx, |page, _| {
        assert_eq!(
            page.filter_for_probe(),
            warp_flow::store::RunFilter::All,
            "a scope chip never changes the run filter"
        );
    });

    // Favorites has no repository, so Favorites stays drawn at 0: the user
    // can see the control they are in and leave it.
    click(cx, "flow-runs-filter-all");
    assert!(cx.debug_bounds("flow-runs-repo-repo-a").is_some());
    assert!(
        find(cx, "Favorites, 0"),
        "the empty Favorites chip is still drawn"
    );

    cleanup(home);
}

/// A repository whose runs a filter or a query hides reads `matching of total
/// runs` in its cell; with every run shown it reads the plain `N runs`. The
/// cell's status label is the exact drawn text, so a passing assertion cannot
/// come from a stale selector alone.
#[gpui_kit::gpui::test]
fn a_narrowed_repository_cell_reads_matching_of_total_runs(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("narrowed-count");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    // One repository, three runs: the filter leaves its single waiting run
    // and the query leaves its single "ask" run, each 1 of 3.
    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "ask", "ready-for-agent", "An asking run", "Body.");
    seed_run(&repo, "ask", "waiting", &[("review", "-", 1, "waiting")]);
    seed_spec(&repo, "move", "ready-for-agent", "A moving run", "Body.");
    seed_run(&repo, "move", "running", &[("code", "-", 1, "running")]);
    seed_spec(&repo, "landed", "done", "A landed run", "Body.");
    seed_run(&repo, "landed", "merged", &[("merge", "-", 1, "merged")]);

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let count_label = |cx: &mut VisualTestContext| -> String {
        cx.update(|window, _| {
            window
                .try_find("flow-board-repo-count-repo-a")
                .and_then(|element| element.label().map(str::to_owned))
                .expect("the repository count is an observed element")
        })
    };
    assert_eq!(
        count_label(cx),
        "3 runs",
        "with every run shown, the plain count renders"
    );

    click(cx, "flow-runs-filter");
    click(cx, "flow-filter-need");
    assert_eq!(
        count_label(cx),
        "1 of 3 runs",
        "a filter that hides runs names the total in the repository cell"
    );
    assert!(
        cx.update(|window, _| window
            .try_find_by_label("Filter the runs: Show: Needs you")
            .is_some()),
        "the trigger keeps naming the active filter that narrows the board"
    );

    click(cx, "flow-runs-filter");
    assert!(cx.debug_bounds("flow-filter-clear").is_some());
    click(cx, "flow-filter-clear");
    assert_eq!(
        count_label(cx),
        "3 runs",
        "clearing the filter restores the plain count"
    );

    page.update(cx, |page, cx| page.set_query_for_probe("ask", cx));
    settle(cx);
    assert_eq!(
        count_label(cx),
        "1 of 3 runs",
        "a query that hides runs names the total in the repository cell"
    );
    page.update(cx, |page, cx| page.set_query_for_probe("", cx));
    settle(cx);
    assert_eq!(
        count_label(cx),
        "3 runs",
        "clearing the query restores the plain count"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_repository_name_opens_repos_and_back_restores_the_board(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("repo-name");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-a", "ready-for-agent", "Run A", "Body.");
    seed_run(&repo, "run-a", "running", &[("code", "-", 1, "running")]);

    let (handle, page) = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    cx.update(|window, _| {
        let button = window.find_by_label("Open repo-a in Repos");
        assert_eq!(button.role(), Some(Role::Button));
    });
    click(cx, "flow-board-repo-repo-a");
    page.read_with(cx, |page, _| {
        assert_eq!(page.section_for_probe(), Section::Repos);
        assert_eq!(
            page.screen_for_probe(),
            Some(Screen::RepoFlows),
            "a repository name opens its repository flow view, not the editor"
        );
        assert_eq!(
            page.selected_repo_for_probe(),
            Some(repo.as_path()),
            "Repos opens on the repository whose name was clicked"
        );
        assert_eq!(
            page.history_len_for_probe(),
            1,
            "opening a repository from the board pushes one view"
        );
    });
    assert!(cx.debug_bounds("flow-repo-detail").is_some());
    assert!(
        cx.debug_bounds("flow-repo-flows").is_some(),
        "the repository flow view is under the repository head"
    );
    assert!(
        cx.debug_bounds("flow-workflow-column").is_none(),
        "the editor is not the Repos default"
    );

    click(cx, "flow-back");
    page.read_with(cx, |page, _| {
        assert_eq!(page.section_for_probe(), Section::Runs);
        assert_eq!(
            page.selected_repo_for_probe(),
            None,
            "Back restores the exact board scope"
        );
        assert_eq!(page.history_len_for_probe(), 0);
    });
    assert!(cx.debug_bounds("flow-board").is_some());

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn refresh_rescans_and_new_run_opens_the_form(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("actions");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "first", "ready-for-agent", "First run", "Body.");
    seed_run(&repo, "first", "running", &[("code", "-", 1, "running")]);

    let (handle, _page) = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    assert!(cx.debug_bounds("flow-card-repo-a-first").is_some());
    assert!(cx.debug_bounds("flow-card-repo-a-second").is_none());

    // A run written after the first scan appears when Refresh rescans.
    seed_spec(&repo, "second", "ready-for-agent", "Second run", "Body.");
    seed_run(&repo, "second", "running", &[("code", "-", 1, "running")]);
    click(cx, "flow-runs-refresh");
    for _ in 0..8 {
        settle(cx);
    }
    assert!(
        cx.debug_bounds("flow-card-repo-a-second").is_some(),
        "Refresh rescans the real folders"
    );

    click(cx, "flow-runs-new");
    assert!(
        cx.debug_bounds("flow-new-run").is_some(),
        "New run opens the form"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn an_unconfigured_app_names_the_repo_flag(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("empty-unconfigured");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let (handle, page) = open_app(cx, Vec::new());
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    page.read_with(cx, |page, _| {
        assert!(page.snapshot_for_probe().repos.is_empty());
    });
    assert!(
        cx.debug_bounds("flow-empty").is_some(),
        "an app with no repository shows the empty state"
    );
    assert!(
        cx.debug_bounds("flow-empty-hint").is_some(),
        "the empty state names --repo <path>"
    );
    assert!(
        cx.debug_bounds("flow-board").is_none(),
        "there is no board to draw without a repository"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_list_pane_is_resizable_and_remembers_its_width(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("list-width");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");

    // a remembered width is what the pane opens at
    let mut settings = warp_flow::store::Settings::load();
    settings.repos.push(repo.clone());
    settings.list_width = Some(380.);
    settings.save();

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let handle = cx.debug_bounds(selector("flow-list-resize"));
    assert!(handle.is_some(), "the list pane carries its resize edge");
    let list = cx
        .debug_bounds(selector("flow-list"))
        .expect("the list pane");
    assert!(
        (list.size.width - px(380.)).abs() <= px(1.),
        "the remembered width is the pane's: {:?}",
        list.size.width
    );

    cleanup(home);
}

/// The lane header cell and the data cell of the same lane are laid out from
/// one rule: same x, same width, in the same frame, even when the board
/// scrolls horizontally. A count cannot drift off the cards it counts.
#[gpui_kit::gpui::test]
fn every_lane_header_shares_its_column_with_the_lane_cells(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("grid-columns");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "moving", "ready-for-agent", "A moving run", "Body.");
    seed_run(&repo, "moving", "running", &[("code", "-", 1, "running")]);
    seed_spec(&repo, "landed", "done", "A landed run", "Body.");
    seed_run(&repo, "landed", "merged", &[("merge", "-", 1, "merged")]);

    let (handle, page) = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    let check = |cx: &mut VisualTestContext| {
        for column in Column::ALL {
            let header = cx
                .debug_bounds(selector(&format!("flow-column-{}", column.key())))
                .unwrap_or_else(|| panic!("lane {} header is missing", column.key()));
            let cell = cx
                .debug_bounds(selector(&format!(
                    "flow-board-cell-repo-a-{}",
                    column.key()
                )))
                .unwrap_or_else(|| panic!("cell {} is missing", column.key()));
            assert!(
                (header.left() - cell.left()).abs() <= px(1.)
                    && (header.size.width - cell.size.width).abs() <= px(1.),
                "lane {} header and cell share one column: header {header:?} cell {cell:?}",
                column.key()
            );
        }
    };
    check(cx);

    // The same after the board scrolls horizontally to the last lane.
    let focus = page.read_with(cx, |page, _| page.board_focus_handle());
    cx.update(|window, cx| window.focus(&focus, cx));
    settle(cx);
    cx.simulate_keystrokes("end");
    settle(cx);
    let (offset, _viewport) = page.read_with(cx, |page, _| page.board_scroll_for_probe());
    assert!(offset.x < px(0.), "End scrolled the board: {offset:?}");
    check(cx);

    cleanup(home);
}
