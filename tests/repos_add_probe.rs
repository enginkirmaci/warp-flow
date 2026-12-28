//! Headless probe for the Add repository route (Task 17): the list `+` and the
//! zero-repository empty state open the Add page in the detail pane, the repo
//! list stays beside it, and the page's real validation/facts rules, settings
//! persistence, history and Ctrl-K focus guard work through the whole window.
//!
//! The page component is probed in `src/ui/repos_add.rs`'s unit tests; this
//! probe proves the route, the settings/scan/navigation hand-off and that the
//! old popover and its state are gone.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use gpui::{
    Focusable as _, Modifiers, Point, TestAppContext, VisualTestContext, WindowHandle, px, size,
};
use gpui_kit::test::TestQueryExt as _;
use warp_flow::app::{Launch, bind_keys};
use warp_flow::host::Host;
use warp_flow::repo_facts::FactsState;
use warp_flow::store;
use warp_flow::theme;
use warp_flow::ui::repos_add::SETTLE_DELAY;
use warp_flow::ui::screens::Screen;
use warp_flow::ui::window::{FlowApp, Section};

static HOME_LOCK: Mutex<()> = Mutex::new(());

fn hold_home() -> MutexGuard<'static, ()> {
    HOME_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "warpflow-repos-add-probe-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("scratch root");
        Self { root }
    }

    fn home(&self) -> PathBuf {
        let home = self.root.join("home");
        fs::create_dir_all(&home).expect("scratch home");
        // SAFETY: every test in this probe holds HOME_LOCK for its scenario.
        unsafe { std::env::set_var("HOME", &home) };
        home
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn git(dir: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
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

const FLOW: &str = "schema = 3\nname = \"implement\"\nrevision = 1\n\n\
    [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\n";

/// A real git repository with a Cargo manifest, README and (optionally) one
/// legacy flow, committed on `main`.
fn git_repo(scratch: &Scratch, name: &str, with_flow: bool) -> PathBuf {
    let repo = scratch.root.join(name);
    fs::create_dir_all(&repo).expect("repository folder");
    fs::write(
        repo.join("Cargo.toml"),
        "[package]\nname = \"probe\"\nversion = \"0.1.0\"\n",
    )
    .expect("manifest");
    fs::write(repo.join("README.md"), "# Probe repository\n\nBody.\n").expect("readme");
    if with_flow {
        let path = warp_flow_core::layout::workflow_file(&repo);
        fs::create_dir_all(path.parent().expect("flow folder")).expect("flow folder");
        fs::write(&path, FLOW).expect("flow");
    }
    git(&repo, &["init", "--initial-branch=main", "--quiet"]);
    git(&repo, &["config", "user.email", "probe@example.com"]);
    git(&repo, &["config", "user.name", "Repos Add Probe"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "--quiet", "-m", "probe"]);
    repo
}

/// A plain folder (not a git repository) with a README.
fn plain_folder(scratch: &Scratch, name: &str) -> PathBuf {
    let folder = scratch.root.join(name);
    fs::create_dir_all(&folder).expect("plain folder");
    fs::write(folder.join("README.md"), "# Plain folder\n\nBody.\n").expect("readme");
    folder
}

fn open_app(cx: &mut TestAppContext, repos: Vec<PathBuf>) -> WindowHandle<FlowApp> {
    let host = Arc::new(Host::new());
    let page_slot = std::rc::Rc::new(std::cell::RefCell::new(None));
    let slot = std::rc::Rc::clone(&page_slot);
    let handle = cx.open_window(size(px(1500.), px(960.)), move |window, cx| {
        let app = FlowApp::with_host(Launch { repos }, host, window, cx);
        *slot.borrow_mut() = Some(cx.entity());
        app
    });
    let page = page_slot
        .borrow_mut()
        .take()
        .expect("the window entity exists");
    cx.update(|app| {
        page.update(app, |page, cx| {
            page.set_filter_for_probe(store::RunFilter::All, cx);
        });
    });
    handle
}

fn setup(cx: &mut TestAppContext, scratch: &Scratch) {
    let _ = scratch.home();
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(bind_keys);
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| drop(window.draw(cx)));
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..5 {
        cx.run_until_parked();
        draw(cx);
    }
}

fn selector(name: &str) -> &'static str {
    Box::leak(name.to_string().into_boxed_str())
}

fn bounds(cx: &mut VisualTestContext, name: &str) -> Option<gpui::Bounds<gpui::Pixels>> {
    cx.debug_bounds(selector(name))
}

fn assert_selector(cx: &mut VisualTestContext, name: &str) {
    assert!(
        bounds(cx, name).is_some(),
        "{name} is missing from the frame"
    );
}

fn assert_no_selector(cx: &mut VisualTestContext, name: &str) {
    assert!(
        bounds(cx, name).is_none(),
        "{name} should not be in the frame"
    );
}

fn click(cx: &mut VisualTestContext, name: &str) {
    let bounds = bounds(cx, name).unwrap_or_else(|| panic!("{name} is missing from the frame"));
    let center = Point {
        x: bounds.origin.x + bounds.size.width / 2.,
        y: bounds.origin.y + bounds.size.height / 2.,
    };
    cx.simulate_click(center, Modifiers::default());
    settle(cx);
}

fn wait_for_repo_count(handle: WindowHandle<FlowApp>, cx: &mut VisualTestContext, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        settle(cx);
        let scanned = handle
            .read_with(cx, |app, _| app.snapshot_for_probe().repos.len())
            .expect("the window is open");
        if scanned == count {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {count} scanned repositories"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_selector(cx: &mut VisualTestContext, name: &str, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        settle(cx);
        if bounds(cx, name).is_some() {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn settle_facts(cx: &mut VisualTestContext) {
    cx.executor()
        .advance_clock(SETTLE_DELAY + Duration::from_millis(1));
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

fn search_focus(handle: WindowHandle<FlowApp>, cx: &mut VisualTestContext) -> gpui::FocusHandle {
    handle
        .read_with(cx, |app, cx| {
            app.search_field_for_probe().read(cx).focus_handle(cx)
        })
        .expect("the window is open")
}

fn focused(cx: &mut VisualTestContext) -> Option<gpui::FocusHandle> {
    cx.update(|window, cx| window.focused(cx))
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
    labels(cx).iter().any(|seen| seen == label)
}

fn any_label_contains(cx: &mut VisualTestContext, needle: &str) -> bool {
    labels(cx).iter().any(|seen| seen.contains(needle))
}

fn page_path(handle: WindowHandle<FlowApp>, cx: &mut VisualTestContext) -> String {
    let page = handle
        .read_with(cx, |app, _| app.add_repo_page_for_probe())
        .expect("the window is open")
        .expect("the Add page is open");
    handle
        .read_with(cx, |_, cx| page.read(cx).path_for_probe(cx))
        .expect("the window is open")
}

fn page_error(handle: WindowHandle<FlowApp>, cx: &mut VisualTestContext) -> Option<String> {
    let page = handle
        .read_with(cx, |app, _| app.add_repo_page_for_probe())
        .expect("the window is open")
        .expect("the Add page is open");
    handle
        .read_with(cx, |_, cx| page.read(cx).error_for_probe())
        .expect("the window is open")
}

fn page_facts(
    handle: WindowHandle<FlowApp>,
    cx: &mut VisualTestContext,
) -> Option<warp_flow::repo_facts::RepoFacts> {
    let page = handle
        .read_with(cx, |app, _| app.add_repo_page_for_probe())
        .expect("the window is open")
        .expect("the Add page is open");
    handle
        .read_with(cx, |_, cx| page.read(cx).facts_for_probe())
        .expect("the window is open")
}

fn page_facts_state(
    handle: WindowHandle<FlowApp>,
    cx: &mut VisualTestContext,
) -> Option<FactsState> {
    let page = handle
        .read_with(cx, |app, _| app.add_repo_page_for_probe())
        .expect("the window is open")
        .expect("the Add page is open");
    handle
        .read_with(cx, |_, cx| page.read(cx).facts_state_for_probe())
        .expect("the window is open")
}

fn type_path(cx: &mut VisualTestContext, path: &Path) {
    // The page focuses its path field on entry, so typing reaches it without a
    // click — the same thing the person does.
    cx.simulate_input(&path.to_string_lossy());
    draw(cx);
}

#[gpui_kit::gpui::test]
fn the_plus_opens_the_add_page_cancel_escape_and_alt_left_restore_the_view_and_back_opens_the_board(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let scratch = Scratch::new("plus-history");
    setup(cx, &scratch);
    let existing = git_repo(&scratch, "existing", true);
    let handle = open_app(cx, vec![existing.clone()]);
    let mut cx = VisualTestContext::from_window(handle.into(), cx);
    cx.update(|window, _| window.activate_window());
    wait_for_repo_count(handle, &mut cx, 1);

    click(&mut cx, "flow-rail-repos");
    click(&mut cx, "flow-repo-existing");
    assert_selector(&mut cx, "flow-repo-flows");
    assert_selector(&mut cx, "flow-repo-card-implement");
    assert_eq!(history_len(handle, &mut cx), 1);
    assert_eq!(
        state(handle, &mut cx, |app| app
            .selected_repo_for_probe()
            .map(Path::to_path_buf)),
        Some(existing.clone())
    );

    click(&mut cx, "flow-list-add");
    for name in [
        "flow-add-repo-page",
        "flow-add-repo-title",
        "flow-add-repo-back",
        "flow-add-repo-path",
        "flow-add-repo-path-label",
        "flow-add-repo-folder-card",
        "flow-add-repo-grid",
        "flow-add-repo-cancel",
        "flow-add-repo-submit",
        "flow-add-repo-note",
        "flow-add-repo-facts",
        "flow-add-repo-facts-title",
        "flow-add-repo-facts-empty",
    ] {
        assert_selector(&mut cx, name);
    }
    assert_no_selector(&mut cx, "flow-add-repo-subtitle");
    for label in [
        "Back to repositories",
        "Add repository",
        "Folder path",
        "Repository details",
    ] {
        assert!(
            has_label(&mut cx, label),
            "the page exposes the {label:?} accessible name; labels: {:?}",
            labels(&mut cx)
        );
    }
    assert_no_selector(&mut cx, "flow-add-repo");
    assert!(
        bounds(&mut cx, "flow-list").is_some() && bounds(&mut cx, "flow-repo-existing").is_some(),
        "the repository list stays beside the Add page"
    );
    assert_eq!(history_len(handle, &mut cx), 2);
    assert_eq!(page_path(handle, &mut cx), "");

    // Cancel leaves the page, discards the form and restores the selected repo
    // view and its history position.
    cx.simulate_input("some/typed/path");
    draw(&mut cx);
    assert_eq!(page_path(handle, &mut cx), "some/typed/path");
    click(&mut cx, "flow-add-repo-cancel");
    assert_no_selector(&mut cx, "flow-add-repo-page");
    assert_selector(&mut cx, "flow-repo-flows");
    assert_selector(&mut cx, "flow-repo-card-implement");
    assert_eq!(history_len(handle, &mut cx), 1);
    assert_eq!(
        state(handle, &mut cx, |app| app
            .selected_repo_for_probe()
            .map(Path::to_path_buf)),
        Some(existing.clone())
    );

    // The page's Back to repositories breadcrumb is navigation to the
    // repository overview, not Cancel: it lands on the Runs board with All
    // Repos scope. The view the page replaced is still under it for Back.
    click(&mut cx, "flow-list-add");
    assert_eq!(page_path(handle, &mut cx), "", "a fresh page starts empty");
    click(&mut cx, "flow-add-repo-back");
    assert_no_selector(&mut cx, "flow-add-repo-page");
    assert_selector(&mut cx, "flow-board");
    assert_eq!(
        state(handle, &mut cx, |app| app.section_for_probe()),
        Section::Runs
    );
    assert_eq!(history_len(handle, &mut cx), 2);
    click(&mut cx, "flow-back");
    assert_selector(&mut cx, "flow-repo-flows");
    assert_selector(&mut cx, "flow-repo-card-implement");
    assert_eq!(history_len(handle, &mut cx), 1);

    // Escape follows the one Cancel/Back path.
    click(&mut cx, "flow-list-add");
    cx.simulate_keystrokes("escape");
    settle(&mut cx);
    assert_no_selector(&mut cx, "flow-add-repo-page");
    assert_selector(&mut cx, "flow-repo-flows");
    assert_eq!(history_len(handle, &mut cx), 1);

    // The title-bar Back and Alt+Left consume the page entry too.
    click(&mut cx, "flow-list-add");
    click(&mut cx, "flow-back");
    assert_no_selector(&mut cx, "flow-add-repo-page");
    assert_selector(&mut cx, "flow-repo-flows");
    assert_eq!(history_len(handle, &mut cx), 1);

    click(&mut cx, "flow-list-add");
    cx.simulate_keystrokes("alt-left");
    settle(&mut cx);
    assert_no_selector(&mut cx, "flow-add-repo-page");
    assert_selector(&mut cx, "flow-repo-flows");
    assert_eq!(history_len(handle, &mut cx), 1);
    assert_no_selector(&mut cx, "flow-add-repo");
}

#[gpui_kit::gpui::test]
fn zero_repositories_open_the_page_from_the_empty_state_and_the_runs_list(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let scratch = Scratch::new("zero");
    setup(cx, &scratch);
    let handle = open_app(cx, Vec::new());
    let mut cx = VisualTestContext::from_window(handle.into(), cx);
    cx.update(|window, _| window.activate_window());
    wait_for_repo_count(handle, &mut cx, 0);

    // The Runs section is the zero-repo default and keeps the repositories list
    // beside the empty message.
    assert_selector(&mut cx, "flow-empty");
    assert_selector(&mut cx, "flow-empty-add");
    assert_selector(&mut cx, "flow-empty-hint");
    assert_selector(&mut cx, "flow-list");
    assert_selector(&mut cx, "flow-list-add");
    assert_no_selector(&mut cx, "flow-add-repo");

    // The list `+` in the zero-repo Runs section opens the Add page in Repos;
    // Cancel returns to the Runs empty state it replaced.
    click(&mut cx, "flow-list-add");
    assert_selector(&mut cx, "flow-add-repo-page");
    assert_selector(&mut cx, "flow-list");
    assert_eq!(
        state(handle, &mut cx, |app| app.section_for_probe()),
        Section::Repos
    );
    assert_eq!(history_len(handle, &mut cx), 1);
    click(&mut cx, "flow-add-repo-cancel");
    assert_no_selector(&mut cx, "flow-add-repo-page");
    assert_selector(&mut cx, "flow-empty");
    assert_eq!(
        state(handle, &mut cx, |app| app.section_for_probe()),
        Section::Runs
    );
    assert_eq!(history_len(handle, &mut cx), 0);

    // With zero repositories configured, the Repos section's empty state has
    // its own Add repository action beside the `--repo` hint.
    click(&mut cx, "flow-rail-repos");
    assert_eq!(
        state(handle, &mut cx, |app| app.section_for_probe()),
        Section::Repos
    );
    assert_selector(&mut cx, "flow-empty");
    assert_selector(&mut cx, "flow-empty-add");
    assert_selector(&mut cx, "flow-empty-hint");
    assert_eq!(history_len(handle, &mut cx), 1);
    click(&mut cx, "flow-empty-add");
    assert_selector(&mut cx, "flow-add-repo-page");
    assert_selector(&mut cx, "flow-list");
    assert_eq!(history_len(handle, &mut cx), 2);
    click(&mut cx, "flow-add-repo-cancel");
    assert_no_selector(&mut cx, "flow-add-repo-page");
    assert_selector(&mut cx, "flow-empty");
    assert_eq!(history_len(handle, &mut cx), 1);

    // Escape leaves the page the same way.
    click(&mut cx, "flow-list-add");
    cx.simulate_keystrokes("escape");
    settle(&mut cx);
    assert_no_selector(&mut cx, "flow-add-repo-page");
    assert_selector(&mut cx, "flow-empty");
    assert_eq!(history_len(handle, &mut cx), 1);

    assert!(
        store::Settings::load().repos.is_empty(),
        "opening and cancelling the page writes no repository"
    );
}

#[gpui_kit::gpui::test]
fn the_page_shows_real_loading_ready_non_git_duplicate_and_missing_facts_and_errors(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let scratch = Scratch::new("facts-errors");
    setup(cx, &scratch);
    let existing = git_repo(&scratch, "existing", true);
    let candidate = git_repo(&scratch, "candidate", false);
    let plain = plain_folder(&scratch, "plain");
    let missing = scratch.root.join("not-there");
    let handle = open_app(cx, vec![existing.clone()]);
    let mut cx = VisualTestContext::from_window(handle.into(), cx);
    cx.update(|window, _| window.activate_window());
    wait_for_repo_count(handle, &mut cx, 1);
    click(&mut cx, "flow-rail-repos");
    click(&mut cx, "flow-list-add");

    // Typing an existing git folder shows loading before the settle window,
    // then the real facts; the input keeps the typed path.
    type_path(&mut cx, &candidate);
    assert_eq!(page_path(handle, &mut cx), candidate.to_string_lossy());
    assert!(
        matches!(
            page_facts_state(handle, &mut cx),
            Some(FactsState::Loading { .. })
        ),
        "the panel loads as soon as the typed folder exists"
    );
    assert_selector(&mut cx, "flow-add-repo-loading");
    assert_no_selector(&mut cx, "flow-add-repo-facts-ready");
    assert_selector(&mut cx, "flow-add-repo-resolved");
    assert!(
        any_label_contains(&mut cx, "candidate · reading"),
        "the resolved line says the reading is still loading; labels: {:?}",
        labels(&mut cx)
    );
    settle_facts(&mut cx);
    wait_for_selector(&mut cx, "flow-add-repo-facts-ready", "the candidate facts");
    assert_no_selector(&mut cx, "flow-add-repo-loading");
    assert_selector(&mut cx, "flow-add-repo-resolved");
    assert!(
        has_label(&mut cx, "candidate · git repository · branch main"),
        "the resolved line names the folder and its branch; labels: {:?}",
        labels(&mut cx)
    );
    assert_no_selector(&mut cx, "flow-add-repo-non-git");
    assert!(
        !any_label_contains(&mut cx, "Warp Station"),
        "the page never claims its facts come from Warp Station; labels: {:?}",
        labels(&mut cx)
    );
    for name in [
        "flow-add-repo-fact-branch",
        "flow-add-repo-fact-tree",
        "flow-add-repo-fact-sync",
        "flow-add-repo-fact-owner",
        "flow-add-repo-fact-remote",
        "flow-add-repo-fact-language",
        "flow-add-repo-fact-build",
        "flow-add-repo-fact-commit",
        "flow-add-repo-fact-readme",
        "flow-add-repo-facts-name",
        "flow-add-repo-facts-source",
    ] {
        assert_selector(&mut cx, name);
    }
    assert!(
        has_label(&mut cx, "Repository details read from the local folder"),
        "the details card's source hint is local; labels: {:?}",
        labels(&mut cx)
    );
    // The design's two-column content grid: the Folder card on the left, the
    // details card on the right, both starting at the same top edge, inside a
    // max-width 920 band.
    let folder_card = bounds(&mut cx, "flow-add-repo-folder-card").expect("the folder card");
    let facts_card = bounds(&mut cx, "flow-add-repo-facts").expect("the details card");
    let grid = bounds(&mut cx, "flow-add-repo-grid").expect("the content grid");
    assert!(
        folder_card.origin.x < facts_card.origin.x,
        "the details card sits to the right of the Folder card"
    );
    assert!(
        (folder_card.origin.y - facts_card.origin.y).abs() < px(1.),
        "both columns start on the same row"
    );
    assert!(
        grid.size.width <= px(920.5) && grid.size.width > px(800.),
        "the content grid is capped near 920 px: {:?}",
        grid.size.width
    );
    let facts = page_facts(handle, &mut cx).expect("the facts are ready");
    assert!(facts.is_git);
    assert_eq!(facts.path, candidate);
    assert_eq!(
        facts.branch,
        warp_flow::repo_facts::Branch::Named("main".into())
    );
    assert_eq!(
        facts
            .language_build
            .as_ref()
            .map(|value| value.language.as_str()),
        Some("Rust")
    );
    assert!(facts.last_commit.is_some());
    assert!(matches!(
        facts.readme,
        warp_flow::repo_facts::Readme::Ready { .. }
    ));

    // A non-git folder shows the note and only its real file facts.
    click(&mut cx, "flow-add-repo-cancel");
    click(&mut cx, "flow-list-add");
    type_path(&mut cx, &plain);
    settle_facts(&mut cx);
    wait_for_selector(&mut cx, "flow-add-repo-non-git", "the non-git note");
    assert!(
        has_label(&mut cx, "plain · not a git repository"),
        "a plain folder's resolved line says it is not a git repository; labels: {:?}",
        labels(&mut cx)
    );
    assert_no_selector(&mut cx, "flow-add-repo-fact-branch");
    assert_no_selector(&mut cx, "flow-add-repo-fact-commit");
    assert_no_selector(&mut cx, "flow-add-repo-fact-owner");
    assert_no_selector(&mut cx, "flow-add-repo-fact-remote");
    assert_selector(&mut cx, "flow-add-repo-fact-language");
    assert_selector(&mut cx, "flow-add-repo-fact-build");
    assert_selector(&mut cx, "flow-add-repo-fact-readme");
    assert!(!any_label_contains(&mut cx, "Warp Station"));
    let plain_facts = page_facts(handle, &mut cx).expect("the plain folder facts");
    assert!(!plain_facts.is_git);
    assert_eq!(plain_facts.path, plain);

    // Enter in the empty field reports the empty path and writes nothing.
    click(&mut cx, "flow-add-repo-cancel");
    click(&mut cx, "flow-list-add");
    cx.simulate_keystrokes("enter");
    settle(&mut cx);
    assert_eq!(
        page_error(handle, &mut cx).as_deref(),
        Some("Type a folder path first.")
    );
    assert_selector(&mut cx, "flow-add-repo-error");
    assert_eq!(
        state(handle, &mut cx, |app| app
            .settings_for_probe()
            .repos
            .clone()),
        vec![existing.clone()]
    );

    // A missing folder is refused inline; its text stays and editing clears
    // the stale error.
    type_path(&mut cx, &missing);
    cx.simulate_keystrokes("enter");
    settle(&mut cx);
    let error = page_error(handle, &mut cx).expect("the missing folder is refused");
    assert!(error.contains("is not a folder"), "{error}");
    assert_eq!(page_path(handle, &mut cx), missing.to_string_lossy());
    assert_selector(&mut cx, "flow-add-repo-error");
    cx.simulate_keystrokes("backspace");
    settle(&mut cx);
    assert_eq!(page_error(handle, &mut cx), None);
    assert_no_selector(&mut cx, "flow-add-repo-error");
    assert_eq!(
        state(handle, &mut cx, |app| app
            .settings_for_probe()
            .repos
            .clone()),
        vec![existing.clone()],
        "a refused path never changes settings"
    );

    // A duplicate of a configured repository is refused with the input kept.
    click(&mut cx, "flow-add-repo-cancel");
    click(&mut cx, "flow-list-add");
    type_path(&mut cx, &existing);
    settle_facts(&mut cx);
    wait_for_selector(
        &mut cx,
        "flow-add-repo-facts-ready",
        "the duplicate's facts",
    );
    cx.simulate_keystrokes("enter");
    settle(&mut cx);
    let duplicate = page_error(handle, &mut cx).expect("the duplicate is refused");
    assert!(duplicate.contains("already in the list"), "{duplicate}");
    assert_eq!(page_path(handle, &mut cx), existing.to_string_lossy());
    assert_selector(&mut cx, "flow-add-repo-page");
    assert_eq!(
        state(handle, &mut cx, |app| app
            .settings_for_probe()
            .repos
            .clone()),
        vec![existing.clone()]
    );
    assert_eq!(store::Settings::load().repos, vec![existing]);
}

#[gpui_kit::gpui::test]
fn submitting_persists_selects_and_lands_on_the_new_flow_view_with_the_composer_open(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let scratch = Scratch::new("add-landing");
    setup(cx, &scratch);
    let existing = git_repo(&scratch, "existing", true);
    let fresh = plain_folder(&scratch, "fresh");
    let handle = open_app(cx, vec![existing.clone()]);
    let mut cx = VisualTestContext::from_window(handle.into(), cx);
    cx.update(|window, _| window.activate_window());
    wait_for_repo_count(handle, &mut cx, 1);
    click(&mut cx, "flow-rail-repos");
    click(&mut cx, "flow-repo-existing");
    assert_eq!(history_len(handle, &mut cx), 1);

    click(&mut cx, "flow-list-add");
    type_path(&mut cx, &fresh);
    cx.simulate_keystrokes("enter");
    settle(&mut cx);
    assert_no_selector(&mut cx, "flow-add-repo-page");

    // Settings hold the existing configured path first and the new one after
    // it, in memory and on disk.
    assert_eq!(
        state(handle, &mut cx, |app| app
            .settings_for_probe()
            .repos
            .clone()),
        vec![existing.clone(), fresh.clone()]
    );
    assert_eq!(
        store::Settings::load().repos,
        vec![existing.clone(), fresh.clone()],
        "Add persists through the settings document"
    );
    assert_eq!(
        state(handle, &mut cx, |app| app
            .selected_repo_for_probe()
            .map(Path::to_path_buf)),
        Some(fresh.clone()),
        "Add selects the new repository"
    );
    assert_eq!(
        state(handle, &mut cx, |app| app.section_for_probe()),
        Section::Repos
    );
    assert_eq!(
        state(handle, &mut cx, |app| app.screen_for_probe()),
        Some(Screen::RepoFlows)
    );

    // The scan carries the new repository; its no-flow flow view opens with
    // the composer expanded and the list keeps both rows.
    wait_for_repo_count(handle, &mut cx, 2);
    wait_for_selector(&mut cx, "flow-repo-flows-compose", "the auto-open composer");
    assert_selector(&mut cx, "flow-repo-detail");
    assert_selector(&mut cx, "flow-repo-flows");
    assert_selector(&mut cx, "flow-repo-flows-empty");
    assert_selector(&mut cx, "flow-compose");
    assert_selector(&mut cx, "flow-repo-fresh");
    assert_selector(&mut cx, "flow-repo-existing");
    assert_no_selector(&mut cx, "flow-repo-card-implement");
    assert!(
        bounds(&mut cx, "flow-add-repo-page").is_none(),
        "the page is closed on a successful add"
    );

    // The page's history entry is the view it replaced: Back returns to the
    // existing repository's flow view.
    assert_eq!(history_len(handle, &mut cx), 2);
    click(&mut cx, "flow-back");
    assert_eq!(
        state(handle, &mut cx, |app| app
            .selected_repo_for_probe()
            .map(Path::to_path_buf)),
        Some(existing.clone())
    );
    assert_selector(&mut cx, "flow-repo-card-implement");
    assert_eq!(history_len(handle, &mut cx), 1);
}

#[gpui_kit::gpui::test]
fn ctrl_k_does_not_steal_the_add_page_form_focus(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let scratch = Scratch::new("ctrl-k");
    setup(cx, &scratch);
    let existing = git_repo(&scratch, "existing", true);
    let handle = open_app(cx, vec![existing]);
    let mut cx = VisualTestContext::from_window(handle.into(), cx);
    cx.update(|window, _| window.activate_window());
    wait_for_repo_count(handle, &mut cx, 1);
    click(&mut cx, "flow-rail-repos");
    click(&mut cx, "flow-list-add");
    cx.simulate_input("typed/path");
    draw(&mut cx);
    assert_eq!(page_path(handle, &mut cx), "typed/path");
    let search = search_focus(handle, &mut cx);
    assert_ne!(focused(&mut cx), Some(search.clone()));
    let opened = history_len(handle, &mut cx);

    cx.simulate_keystrokes("ctrl-k");
    settle(&mut cx);
    assert_ne!(
        focused(&mut cx),
        Some(search.clone()),
        "Ctrl+K must not steal focus from the Add page"
    );
    assert_selector(&mut cx, "flow-add-repo-page");
    assert_eq!(page_path(handle, &mut cx), "typed/path");
    assert_eq!(
        state(handle, &mut cx, |app| app.query_for_probe().to_owned()),
        ""
    );
    assert_eq!(history_len(handle, &mut cx), opened);

    // The retained focus still types into the path field.
    cx.simulate_input("/more");
    draw(&mut cx);
    assert_eq!(page_path(handle, &mut cx), "typed/path/more");

    // After the page closes, Ctrl+K is the Repos search again.
    click(&mut cx, "flow-add-repo-cancel");
    cx.simulate_keystrokes("ctrl-k");
    settle(&mut cx);
    assert_eq!(
        focused(&mut cx),
        Some(search),
        "Ctrl+K focuses the Repos search once the page is gone"
    );
}
