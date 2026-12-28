//! Headless probe for the title-bar search: Ctrl/Cmd-K focuses and selects the
//! kit field, typing filters the Runs board and the Repos list without pushing
//! history, clearing restores every match, Back restores the query and its
//! filtered view, and Settings/About carry the same one filter over their
//! groups, rows and installed family.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use gpui::{
    FocusHandle, Focusable as _, Modifiers, Point, Role, TestAppContext, VisualTestContext,
    WindowHandle, px, size,
};
use gpui_kit::test::TestQueryExt as _;
use warp_flow::app::Launch;
use warp_flow::host::Host;
use warp_flow::theme;
use warp_flow::ui::shortcuts::shortcut_rows_for_probe;
use warp_flow::ui::window::{Back, FlowApp, Section};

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
        "warpflow-search-probe-{name}-{}",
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

/// A real git repository with an empty `.scratch/`.
fn seed_repo_at(repo: &Path) -> PathBuf {
    std::fs::create_dir_all(repo.join(".scratch")).expect("repository folder");
    git(repo, &["init", "--initial-branch=main", "--quiet"]);
    repo.to_path_buf()
}

fn seed_repo(home: &Path, name: &str) -> PathBuf {
    seed_repo_at(&home.join(name))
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
            page.set_filter_for_probe(warp_flow::store::RunFilter::All, cx);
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

fn focused(cx: &mut VisualTestContext) -> Option<FocusHandle> {
    cx.update(|window, cx| window.focused(cx))
}

fn search_focus(handle: WindowHandle<FlowApp>, cx: &mut VisualTestContext) -> FocusHandle {
    handle
        .read_with(cx, |app, cx| {
            app.search_field_for_probe().read(cx).focus_handle(cx)
        })
        .expect("the window is open")
}

fn search_value(handle: WindowHandle<FlowApp>, cx: &mut VisualTestContext) -> String {
    handle
        .read_with(cx, |app, cx| {
            app.search_field_for_probe().read(cx).value().to_string()
        })
        .expect("the window is open")
}

fn search_selected(handle: WindowHandle<FlowApp>, cx: &mut VisualTestContext) -> String {
    handle
        .read_with(cx, |app, cx| {
            app.search_field_for_probe()
                .read(cx)
                .selected_value()
                .to_string()
        })
        .expect("the window is open")
}

fn search_placeholder(handle: WindowHandle<FlowApp>, cx: &mut VisualTestContext) -> String {
    handle
        .read_with(cx, |app, cx| {
            app.search_field_for_probe()
                .read(cx)
                .presentation()
                .placeholder()
                .to_string()
        })
        .expect("the window is open")
}

fn query(handle: WindowHandle<FlowApp>, cx: &mut VisualTestContext) -> String {
    state(handle, cx, |app| app.query_for_probe().to_owned())
}

/// Select everything in the field through the chord, then erase the selection:
/// the keyboard path a person clears the search with.
fn clear_search(handle: WindowHandle<FlowApp>, cx: &mut VisualTestContext) {
    let _ = handle;
    cx.simulate_keystrokes("ctrl-k");
    settle(cx);
    cx.simulate_keystrokes("backspace");
    settle(cx);
}

/// Three repositories: `repo-a` carries a waiting and a running run,
/// `repo-b` a landed run, and `repo-c` no runs at all.
fn seed_board(home: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let repo_a = seed_repo(home, "repo-a");
    let repo_b = seed_repo(home, "repo-b");
    let repo_c = seed_repo(home, "repo-c");
    seed_spec(&repo_a, "ask", "ready-for-agent", "An asking run");
    seed_run(&repo_a, "ask", "waiting", &[("review", "-", 1, "waiting")]);
    seed_spec(&repo_a, "move", "ready-for-agent", "A moving run");
    seed_run(&repo_a, "move", "running", &[("code", "-", 1, "running")]);
    seed_spec(&repo_b, "done", "done", "A landed run");
    seed_run(&repo_b, "done", "merged", &[("merge", "-", 1, "merged")]);
    (repo_a, repo_b, repo_c)
}

#[gpui_kit::gpui::test]
fn ctrl_k_focuses_and_selects_the_runs_search_field(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("focus");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);
    let (repo_a, repo_b, repo_c) = seed_board(&home);

    let handle = open_app(cx, vec![repo_a, repo_b, repo_c], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    assert!(
        cx.debug_bounds("flow-search").is_some(),
        "the title bar carries the search field on Runs"
    );
    assert_eq!(
        search_placeholder(handle, cx),
        "Search runs, repos, steps…",
        "the Runs field carries the Runs placeholder"
    );
    let field = search_focus(handle, cx);
    assert_ne!(
        focused(cx),
        Some(field.clone()),
        "the field starts unfocused"
    );
    cx.update(|window, _| {
        let input = window.find_by_label("Search runs, repos, steps…");
        assert_eq!(
            input.role(),
            Some(Role::TextInput),
            "the field exposes a TextInput role and its accessible name"
        );
    });

    cx.simulate_keystrokes("ctrl-k");
    settle(cx);
    assert_eq!(
        focused(cx),
        Some(field.clone()),
        "Ctrl+K focuses the title-bar search field"
    );
    assert_eq!(
        history_len(handle, cx),
        0,
        "focusing the search field never pushes history"
    );

    cx.simulate_input("asking");
    settle(cx);
    assert_eq!(
        query(handle, cx),
        "asking",
        "typing writes the window query"
    );
    assert_eq!(search_value(handle, cx), "asking");
    assert_eq!(
        history_len(handle, cx),
        0,
        "typing in the search field never pushes history"
    );

    // The chord focuses and selects: typing again replaces the query instead
    // of appending to it.
    cx.simulate_keystrokes("ctrl-k");
    settle(cx);
    assert_eq!(
        search_selected(handle, cx),
        "asking",
        "Ctrl+K selects the field's text"
    );
    cx.simulate_input("code");
    settle(cx);
    assert_eq!(search_value(handle, cx), "code");
    assert_eq!(query(handle, cx), "code");
    assert_eq!(history_len(handle, cx), 0);

    // A press anywhere in the kit box focuses the same input.
    let board = state(handle, cx, |app| app.board_focus_handle());
    cx.update(|window, cx| window.focus(&board, cx));
    settle(cx);
    assert_ne!(focused(cx), Some(field.clone()));
    click(cx, "flow-search");
    assert_eq!(
        focused(cx),
        Some(field),
        "a press in the title-bar field focuses it"
    );
    assert_eq!(history_len(handle, cx), 0);

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn runs_search_filters_cards_header_and_counts_while_the_repository_list_stays_complete(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("runs");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);
    let (repo_a, repo_b, repo_c) = seed_board(&home);

    let handle = open_app(cx, vec![repo_a, repo_b, repo_c], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    // The whole board first: three cards, the header count and summary, and
    // the complete Runs repository list.
    for card in [
        "flow-card-repo-a-ask",
        "flow-card-repo-a-move",
        "flow-card-repo-b-done",
    ] {
        assert!(cx.debug_bounds(card).is_some(), "{card} starts visible");
    }
    for repo in ["repo-a", "repo-b", "repo-c"] {
        assert!(
            cx.debug_bounds(selector(&format!("flow-runs-repo-{repo}")))
                .is_some(),
            "the Runs list starts with {repo}"
        );
    }
    cx.update(|window, _| {
        assert_eq!(
            window.find_by_label("3 runs visible").role(),
            Some(Role::Status)
        );
        assert_eq!(
            window
                .find_by_label("1 waiting on you · 1 running · 1 landed")
                .role(),
            Some(Role::Status)
        );
        assert_eq!(
            window
                .find_by_label("1 of 3 needs you · 3 runs · 2 dirty")
                .role(),
            Some(Role::Status)
        );
    });

    // Typing filters the cards, board rows and header through the existing
    // query; the Runs list keeps every repository and its unfiltered summary.
    cx.simulate_keystrokes("ctrl-k");
    settle(cx);
    cx.simulate_input("asking");
    settle(cx);
    assert_eq!(query(handle, cx), "asking");
    assert!(cx.debug_bounds("flow-card-repo-a-ask").is_some());
    assert!(cx.debug_bounds("flow-card-repo-a-move").is_none());
    assert!(cx.debug_bounds("flow-card-repo-b-done").is_none());
    assert!(cx.debug_bounds("flow-board-row-repo-a").is_some());
    assert!(
        cx.debug_bounds("flow-board-row-repo-b").is_none(),
        "a repository with no matching card has no board row"
    );
    for repo in ["repo-a", "repo-b", "repo-c"] {
        assert!(
            cx.debug_bounds(selector(&format!("flow-runs-repo-{repo}")))
                .is_some(),
            "the Runs list keeps {repo} under a query"
        );
    }
    cx.update(|window, _| {
        assert_eq!(
            window.find_by_label("1 run visible").role(),
            Some(Role::Status)
        );
        assert_eq!(
            window.find_by_label("1 waiting on you").role(),
            Some(Role::Status)
        );
        assert_eq!(
            window
                .find_by_label("1 of 3 needs you · 3 runs · 2 dirty")
                .role(),
            Some(Role::Status),
            "the Runs list summary stays the unfiltered total"
        );
    });

    // A term may match a card's step and repository as well as its title.
    cx.simulate_keystrokes("ctrl-k");
    settle(cx);
    cx.simulate_input("code");
    settle(cx);
    assert!(cx.debug_bounds("flow-card-repo-a-move").is_some());
    assert!(cx.debug_bounds("flow-card-repo-a-ask").is_none());
    assert!(cx.debug_bounds("flow-card-repo-b-done").is_none());

    cx.simulate_keystrokes("ctrl-k");
    settle(cx);
    cx.simulate_input("repo-b");
    settle(cx);
    assert!(cx.debug_bounds("flow-card-repo-b-done").is_some());
    assert!(cx.debug_bounds("flow-card-repo-a-move").is_none());
    assert!(cx.debug_bounds("flow-card-repo-a-ask").is_none());

    // Clearing restores every match.
    clear_search(handle, cx);
    assert_eq!(query(handle, cx), "");
    assert_eq!(search_value(handle, cx), "");
    for card in [
        "flow-card-repo-a-ask",
        "flow-card-repo-a-move",
        "flow-card-repo-b-done",
    ] {
        assert!(
            cx.debug_bounds(card).is_some(),
            "{card} returns after clearing"
        );
    }
    cx.update(|window, _| {
        assert_eq!(
            window.find_by_label("3 runs visible").role(),
            Some(Role::Status)
        );
        assert_eq!(
            window
                .find_by_label("1 waiting on you · 1 running · 1 landed")
                .role(),
            Some(Role::Status)
        );
    });

    // A query with no match removes every card and prints the exact search
    // sentence from the board model.
    cx.simulate_keystrokes("ctrl-k");
    settle(cx);
    cx.simulate_input("zzz");
    settle(cx);
    assert!(cx.debug_bounds("flow-board-empty").is_some());
    assert!(cx.debug_bounds("flow-card-repo-a-ask").is_none());
    assert!(cx.debug_bounds("flow-board-row-repo-a").is_none());
    for repo in ["repo-a", "repo-b", "repo-c"] {
        assert!(
            cx.debug_bounds(selector(&format!("flow-runs-repo-{repo}")))
                .is_some(),
            "the Runs list still keeps {repo} when nothing matches"
        );
    }
    cx.update(|window, _| {
        assert_eq!(
            window.find_by_label("No run matches this search.").role(),
            Some(Role::Status)
        );
    });
    clear_search(handle, cx);
    assert!(cx.debug_bounds("flow-card-repo-a-ask").is_some());

    // The filter and no-runs empty messages stay Task 10's exact sentences.
    click(cx, "flow-runs-repo-repo-a");
    click(cx, "flow-runs-filter");
    click(cx, "flow-filter-landed");
    assert!(cx.debug_bounds("flow-board-empty").is_some());
    cx.update(|window, _| {
        assert_eq!(
            window.find_by_label("No runs match this filter.").role(),
            Some(Role::Status)
        );
    });
    click(cx, "flow-runs-filter");
    click(cx, "flow-filter-clear");
    click(cx, "flow-runs-repo-repo-c");
    assert!(cx.debug_bounds("flow-board-empty").is_some());
    cx.update(|window, _| {
        assert_eq!(
            window
                .find_by_label("No runs yet. A new run starts in Triage.")
                .role(),
            Some(Role::Status)
        );
    });
    assert_eq!(
        history_len(handle, cx),
        2,
        "typing, clearing and filtering never push history; the two scope moves each do"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn repos_search_filters_the_repository_list_by_name_and_path(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("repos");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);
    // `app` lives under an alpha folder, so the query "alpha-dir" can only
    // match its path; `repo-b` matches on its name.
    let app = seed_repo_at(&home.join("alpha-dir").join("app"));
    let repo_b = seed_repo(&home, "repo-b");
    let repo_c = seed_repo(&home, "repo-c");

    let handle = open_app(cx, vec![app, repo_b, repo_c], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    click(cx, "flow-rail-repos");
    assert_eq!(
        state(handle, cx, |app| app.section_for_probe()),
        Section::Repos
    );
    let opened = history_len(handle, cx);
    assert!(cx.debug_bounds("flow-search").is_some());
    assert_eq!(
        search_placeholder(handle, cx),
        "Search repositories…",
        "the Repos field carries the Repos placeholder"
    );
    cx.update(|window, _| {
        assert_eq!(
            window.find_by_label("Search repositories…").role(),
            Some(Role::TextInput)
        );
    });
    for repo in ["app", "repo-b", "repo-c"] {
        assert!(
            cx.debug_bounds(selector(&format!("flow-repo-{repo}")))
                .is_some(),
            "the Repos list starts with {repo}"
        );
    }

    // These repositories have no flows, so the flow view's inline composer is
    // open and owns the keyboard: Ctrl-K must not steal focus into search or
    // lose the prompt. Closing the composer returns the keyboard to the window.
    assert!(
        cx.debug_bounds("flow-compose").is_some(),
        "the no-flow repository opens its composer"
    );
    let search = search_focus(handle, cx);
    cx.simulate_keystrokes("ctrl-k");
    settle(cx);
    assert_ne!(
        focused(cx),
        Some(search),
        "Ctrl+K yields to the open inline composer"
    );
    assert_eq!(query(handle, cx), "");
    assert_eq!(history_len(handle, cx), opened);
    click(cx, "flow-compose-cancel");
    assert!(
        cx.debug_bounds("flow-compose").is_none(),
        "closing the composer gives the keyboard back to the window"
    );

    // A path-only term narrows the list to the repository under that path.
    cx.simulate_keystrokes("ctrl-k");
    settle(cx);
    assert_eq!(
        focused(cx),
        Some(search_focus(handle, cx)),
        "Ctrl+K focuses the Repos search field"
    );
    cx.simulate_input("alpha-dir");
    settle(cx);
    assert_eq!(search_value(handle, cx), "alpha-dir");
    assert_eq!(query(handle, cx), "alpha-dir");
    assert!(cx.debug_bounds("flow-repo-app").is_some());
    assert!(cx.debug_bounds("flow-repo-repo-b").is_none());
    assert!(cx.debug_bounds("flow-repo-repo-c").is_none());
    assert_eq!(
        history_len(handle, cx),
        opened,
        "typing in Repos search never pushes history"
    );

    // A name term narrows the list to that repository.
    cx.simulate_keystrokes("ctrl-k");
    settle(cx);
    cx.simulate_input("repo-b");
    settle(cx);
    assert!(cx.debug_bounds("flow-repo-repo-b").is_some());
    assert!(cx.debug_bounds("flow-repo-app").is_none());
    assert!(cx.debug_bounds("flow-repo-repo-c").is_none());

    // No term matches: every repository row leaves, and the field keeps the
    // query until it is cleared.
    cx.simulate_keystrokes("ctrl-k");
    settle(cx);
    cx.simulate_input("zzz");
    settle(cx);
    assert!(cx.debug_bounds("flow-repo-app").is_none());
    assert!(cx.debug_bounds("flow-repo-repo-b").is_none());
    assert!(cx.debug_bounds("flow-repo-repo-c").is_none());
    assert_eq!(history_len(handle, cx), opened);

    // Clearing restores every repository.
    clear_search(handle, cx);
    assert_eq!(query(handle, cx), "");
    for repo in ["app", "repo-b", "repo-c"] {
        assert!(
            cx.debug_bounds(selector(&format!("flow-repo-{repo}")))
                .is_some(),
            "{repo} returns after clearing"
        );
    }
    assert_eq!(
        history_len(handle, cx),
        opened,
        "clearing the search never pushes history"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn repos_keeps_its_existing_empty_message_when_no_repository_is_configured(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("repos-empty");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);

    let handle = open_app(cx, Vec::new(), 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    click(cx, "flow-rail-repos");
    assert_eq!(
        state(handle, cx, |app| app.section_for_probe()),
        Section::Repos
    );
    assert!(
        cx.debug_bounds("flow-empty").is_some(),
        "an unconfigured Repos section keeps its existing empty message"
    );
    assert!(cx.debug_bounds("flow-empty-hint").is_some());
    assert!(cx.debug_bounds("flow-search").is_some());

    // Searching the empty Repos section keeps that message and changes no
    // repositories; the query is still view state, not navigation.
    let opened = history_len(handle, cx);
    cx.simulate_keystrokes("ctrl-k");
    settle(cx);
    cx.simulate_input("anything");
    settle(cx);
    assert_eq!(query(handle, cx), "anything");
    assert!(cx.debug_bounds("flow-empty").is_some());
    assert!(cx.debug_bounds("flow-empty-hint").is_some());
    assert_eq!(history_len(handle, cx), opened);
    clear_search(handle, cx);
    assert_eq!(query(handle, cx), "");

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn search_never_pushes_history_and_back_restores_the_query_and_filtered_view(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("history");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);
    let (repo_a, repo_b, repo_c) = seed_board(&home);

    let handle = open_app(cx, vec![repo_a, repo_b, repo_c], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    cx.simulate_keystrokes("ctrl-k");
    settle(cx);
    cx.simulate_input("asking");
    settle(cx);
    assert!(cx.debug_bounds("flow-card-repo-a-ask").is_some());
    assert!(cx.debug_bounds("flow-card-repo-a-move").is_none());
    assert_eq!(history_len(handle, cx), 0, "typing never pushes history");

    // Opening the matching run captures the query with the board view.
    click(cx, "flow-card-repo-a-ask");
    assert!(cx.debug_bounds("flow-run").is_some());
    assert_eq!(history_len(handle, cx), 1);

    // Changing the query while the run is open is still not navigation.
    cx.simulate_keystrokes("ctrl-k");
    settle(cx);
    cx.simulate_input("move");
    settle(cx);
    assert_eq!(query(handle, cx), "move");
    assert_eq!(search_value(handle, cx), "move");
    assert_eq!(
        history_len(handle, cx),
        1,
        "typing with a run open never pushes history"
    );

    // Back consumes the one entry and restores the query, the field text and
    // the filtered board exactly.
    cx.dispatch_action(Back);
    settle(cx);
    assert_eq!(history_len(handle, cx), 0);
    assert_eq!(
        state(handle, cx, |app| app.section_for_probe()),
        Section::Runs
    );
    assert!(state(handle, cx, |app| app
        .selected_run_for_probe()
        .is_none()));
    assert!(cx.debug_bounds("flow-board").is_some());
    assert_eq!(query(handle, cx), "asking");
    assert_eq!(
        search_value(handle, cx),
        "asking",
        "Back restores the field's text, not only the query"
    );
    assert!(cx.debug_bounds("flow-card-repo-a-ask").is_some());
    assert!(cx.debug_bounds("flow-card-repo-a-move").is_none());
    assert!(cx.debug_bounds("flow-card-repo-b-done").is_none());

    // Clearing the restored field is neither navigation nor a new view.
    clear_search(handle, cx);
    assert_eq!(query(handle, cx), "");
    assert_eq!(history_len(handle, cx), 0);
    assert!(cx.debug_bounds("flow-card-repo-a-move").is_some());

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn settings_and_about_have_one_filter(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("settings-filter");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);
    let (repo_a, repo_b, repo_c) = seed_board(&home);

    let handle = open_app(cx, vec![repo_a, repo_b, repo_c], 1500., 960.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);
    let field = search_focus(handle, cx);

    click(cx, "flow-rail-settings");
    assert_eq!(
        state(handle, cx, |app| app.section_for_probe()),
        Section::Settings
    );
    let opened = history_len(handle, cx);

    // The bar keeps its one field on Settings, with the Settings placeholder
    // and the field's accessible name on it.
    let bounds = bounds(cx, "flow-search");
    assert!(bounds.size.width > px(0.), "the field is on screen");
    assert_eq!(
        search_placeholder(handle, cx),
        "Search settings…",
        "the Settings field carries the Settings placeholder"
    );
    cx.update(|window, _| {
        assert_eq!(
            window.find_by_label("Search settings…").role(),
            Some(Role::TextInput),
            "the Settings field exposes a TextInput role and its accessible name"
        );
        assert!(window.try_find_by_label("Search repositories…").is_none());
    });

    // Ctrl+K focuses and selects it; typing filters the group list and the
    // selected group's rows, and never pushes history.
    cx.simulate_keystrokes("ctrl-k");
    settle(cx);
    assert_eq!(
        focused(cx),
        Some(field.clone()),
        "Ctrl+K focuses the Settings search field"
    );
    cx.simulate_input("motion");
    settle(cx);
    assert_eq!(query(handle, cx), "motion");
    assert_eq!(search_value(handle, cx), "motion");
    for group in ["appearance", "notifications", "engine", "files", "about"] {
        let seen = cx
            .debug_bounds(selector(&format!("flow-settings-{group}")))
            .is_some();
        assert_eq!(
            seen,
            group == "appearance",
            "only a group whose label, blurb or rows say motion survives: {group}"
        );
    }
    assert!(
        cx.debug_bounds("settings-row-reduce-motion").is_some(),
        "the matching row stays"
    );
    assert!(
        cx.debug_bounds("settings-row-text-size").is_none(),
        "a row the query does not name leaves"
    );
    assert!(
        cx.debug_bounds("flow-settings-empty").is_none(),
        "a matching group prints no empty line"
    );
    assert_eq!(history_len(handle, cx), opened);

    // Selecting the matching group keeps the same filter on its rows, and a
    // row the query does not name leaves.
    click(cx, "flow-settings-appearance");
    assert!(cx.debug_bounds("settings-row-reduce-motion").is_some());
    assert!(cx.debug_bounds("settings-row-text-size").is_none());
    assert!(cx.debug_bounds("settings-row-palette").is_none());

    // A query nothing answers prints one line naming it, on both panes.
    cx.simulate_keystrokes("ctrl-k");
    settle(cx);
    cx.simulate_input("zzz");
    settle(cx);
    assert_eq!(
        query(handle, cx),
        "zzz",
        "typing on Settings writes this section's query"
    );
    for group in ["appearance", "notifications", "engine", "files", "about"] {
        assert!(
            cx.debug_bounds(selector(&format!("flow-settings-{group}")))
                .is_none(),
            "no group matches zzz: {group}"
        );
    }
    assert!(cx.debug_bounds("flow-settings-empty").is_some());
    assert!(
        cx.debug_bounds("settings-row-reduce-motion").is_none(),
        "no row matches zzz"
    );
    assert!(cx.debug_bounds("flow-settings-detail-empty").is_some());
    cx.update(|window, _| {
        // Both panes print the one line: the group list and the selected
        // group's rows. Each is a status naming the query the person typed.
        let empty = window.find_all_by_label("No settings match \u{201c}zzz\u{201d}.");
        assert_eq!(
            empty.len(),
            2,
            "the group list and the detail rows each say nothing matched: {empty:?}"
        );
        for line in empty {
            assert_eq!(line.role(), Some(Role::Status));
        }
        // and each pane's line is the element a probe's selector finds
        assert_eq!(
            window
                .find_all_by_role(Role::Status)
                .iter()
                .filter(|status| status
                    .label()
                    .is_some_and(|label| label.starts_with("No settings match")))
                .count(),
            2
        );
    });
    assert_eq!(history_len(handle, cx), opened);

    // Esc-then-clear restores every group and row.
    clear_search(handle, cx);
    assert_eq!(query(handle, cx), "");
    assert_eq!(search_value(handle, cx), "");
    assert!(cx.debug_bounds("flow-settings-empty").is_none());
    assert!(cx.debug_bounds("flow-settings-detail-empty").is_none());
    for group in ["appearance", "notifications", "engine", "files", "about"] {
        assert!(
            cx.debug_bounds(selector(&format!("flow-settings-{group}")))
                .is_some(),
            "{group} returns after clearing"
        );
    }
    assert!(cx.debug_bounds("settings-row-text-size").is_some());
    assert_eq!(history_len(handle, cx), opened);

    // About is a Settings group: there the same filter narrows the installed
    // family by member name, and keeps the header, the build and the license.
    click(cx, "flow-settings-about");
    assert!(cx.debug_bounds("flow-about").is_some());
    assert!(cx.debug_bounds("flow-search").is_some());
    cx.simulate_keystrokes("ctrl-k");
    settle(cx);
    assert_eq!(
        focused(cx),
        Some(field.clone()),
        "Ctrl+K focuses the field on About too"
    );
    cx.simulate_input("station");
    settle(cx);
    assert_eq!(query(handle, cx), "station");
    // Filtering is the family list's: the About page's own furniture (the
    // detail with this build's cards and the license) stays.
    assert!(
        cx.debug_bounds("about-list").is_some(),
        "the family list stays, narrowed"
    );
    assert!(
        cx.debug_bounds("flow-about").is_some(),
        "the About page stays: only its family list is filtered"
    );
    assert!(
        cx.debug_bounds("about-row-station").is_none(),
        "a member that is not installed leaves the family list"
    );
    assert_eq!(history_len(handle, cx), opened);

    cx.simulate_keystrokes("ctrl-k");
    settle(cx);
    cx.simulate_input("zzz");
    settle(cx);
    assert!(cx.debug_bounds("flow-settings-empty").is_some());
    cx.update(|window, _| {
        assert_eq!(
            window
                .find_by_label("No settings match \u{201c}zzz\u{201d}.")
                .role(),
            Some(Role::Status),
            "the empty family list names the query"
        );
    });
    clear_search(handle, cx);
    assert_eq!(query(handle, cx), "");
    assert!(cx.debug_bounds("flow-settings-empty").is_none());
    assert_eq!(history_len(handle, cx), opened);

    // Leaving Settings with a query typed there never narrows Runs: the
    // section change resets the query, and the board comes back whole.
    cx.simulate_keystrokes("ctrl-k");
    settle(cx);
    cx.simulate_input("motion");
    settle(cx);
    assert_eq!(query(handle, cx), "motion");
    click(cx, "flow-rail-runs");
    assert_eq!(
        state(handle, cx, |app| app.section_for_probe()),
        Section::Runs
    );
    assert_eq!(
        query(handle, cx),
        "",
        "a Settings query is not carried into Runs"
    );
    assert_eq!(search_value(handle, cx), "");
    for card in [
        "flow-card-repo-a-ask",
        "flow-card-repo-a-move",
        "flow-card-repo-b-done",
    ] {
        assert!(
            cx.debug_bounds(card).is_some(),
            "the board is whole after leaving a filtered Settings: {card}"
        );
    }

    cleanup(home);
}

#[test]
fn the_shortcut_sheet_lists_ctrl_k() {
    let rows = shortcut_rows_for_probe();
    let (_keys, description) = rows
        .iter()
        .find(|(keys, _)| keys == "Ctrl+K")
        .unwrap_or_else(|| panic!("the shortcut sheet has no Ctrl+K row: {rows:?}"));
    assert!(
        description.to_lowercase().contains("search"),
        "the Ctrl+K row describes focusing search: {description:?}"
    );
}
