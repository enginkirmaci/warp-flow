//! Headless probes for the New run page: the Runs list stays beside a page in
//! the detail pane, Back/Cancel/Esc follow history, repository documents and
//! local files are real pickable sources with honest previews, and Create
//! writes the issue folder atomically (prompt-only, source-only and mixed)
//! before the next scan opens the new run in Triage.
//!
//! The repository is a throwaway git checkout under a scratch `HOME`, so the
//! scan and the settings document never touch the person's own.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard};

use gpui::{
    ExternalPaths, FileDropEvent, InputEvent as _, Modifiers, Point, TestAppContext,
    VisualTestContext, WindowHandle, px, size,
};
use warp_flow::app::Launch;
use warp_flow::run_effort::EffortNote;
use warp_flow::store;
use warp_flow::theme;
use warp_flow::ui::window::FlowApp;

/// A 1×1 RGBA PNG: small enough to inline, real enough for the decoder.
const TINY_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0xfc, 0xcf, 0xc0, 0x50,
    0x0f, 0x00, 0x04, 0x85, 0x01, 0x80, 0x84, 0xa9, 0x8c, 0x21, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

/// `HOME` is process-global and the settings document resolves from it, so the
/// one scenario takes the lock.
static HOME_LOCK: Mutex<()> = Mutex::new(());

fn hold_home() -> MutexGuard<'static, ()> {
    HOME_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn scratch_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!(
        "warpflow-new-run-probe-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&home);
    fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: the probe holds HOME_LOCK for its whole scenario.
    unsafe { std::env::set_var("HOME", &home) };
    home
}

/// A minimal valid gate-only flow named `name` at `revision`.
fn flow_toml(name: &str, revision: u32) -> String {
    format!(
        "schema = 3\nname = \"{name}\"\nrevision = {revision}\n\n[[step]]\n\
         id = \"check\"\nkind = \"gate\"\ncommand = \"true\"\ndepends_on = []\n"
    )
}

/// Write the legacy `.flow/workflow.toml` flow of `repo`.
fn seed_legacy_flow(repo: &Path, name: &str, revision: u32) {
    let path = warp_flow_core::layout::workflow_file(repo);
    fs::create_dir_all(path.parent().expect("the .flow folder")).expect("the .flow folder");
    fs::write(path, flow_toml(name, revision)).expect("legacy flow");
}

/// Write a named `.flow/<id>.toml` flow of `repo`.
fn seed_named_flow(repo: &Path, id: &str, revision: u32) {
    let path = warp_flow_core::layout::named_flow_file(repo, id);
    fs::create_dir_all(path.parent().expect("the .flow folder")).expect("the .flow folder");
    fs::write(path, flow_toml(id, revision)).expect("named flow");
}

/// The cached catalog the effort probes shift on: opencode-v2 publishes one
/// model with low/high/max.
fn seed_effort_catalog() {
    let mut settings = store::Settings::load();
    settings.catalog = vec![store::CatalogEntry {
        id: "opencode-v2".to_owned(),
        label: "opencode v2".to_owned(),
        models: vec![store::CatalogModelEntry {
            key: "m/a".to_owned(),
            variants: vec!["low".to_owned(), "high".to_owned(), "max".to_owned()],
        }],
        agents: Vec::new(),
    }];
    settings.save();
}

/// A valid flow with three explicit harness efforts and one human question,
/// so the Breakdown lists three rows and footnotes the question.
fn effort_flow_toml(name: &str, revision: u32, analyze_effort: &str) -> String {
    format!(
        "schema = 3\nname = \"{name}\"\nrevision = {revision}\n\n\
         [[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\
         harness = \"opencode-v2\"\nmodel = \"m/a\"\neffort = \"{analyze_effort}\"\n\n\
         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n\
         harness = \"opencode-v2\"\nmodel = \"m/a\"\neffort = \"low\"\n\n\
         [[step]]\nid = \"review\"\nkind = \"harness\"\nskill = \"review\"\nper_task = true\n\
         harness = \"opencode-v2\"\nmodel = \"m/a\"\neffort = \"high\"\n\n\
         [[step]]\nid = \"approve-plan\"\nkind = \"question\"\nenabled = true\n"
    )
}

/// Write the effort flow into the repository's legacy slot.
fn seed_effort_flow(repo: &Path, name: &str, revision: u32, analyze_effort: &str) {
    fs::write(
        warp_flow_core::layout::workflow_file(repo),
        effort_flow_toml(name, revision, analyze_effort),
    )
    .expect("effort flow");
}

/// Read `path` as a workflow, failing the probe when it is not a valid graph.
fn read_workflow(path: &Path) -> warp_flow_core::graph::Workflow {
    warp_flow_core::graph::Workflow::read(path)
        .unwrap_or_else(|error| panic!("{} should be a valid workflow: {error}", path.display()))
}

/// A throwaway git repository with real repository documents (root README.md
/// and docs/**/*.md), its legacy default flow and the workflow folder a run
/// needs, but no issue folder: the page is the only way a run appears.
fn seed_repo(home: &Path, name: &str) -> PathBuf {
    let repo = home.join(name);
    fs::create_dir_all(&repo).expect("repository folder");
    git(&repo, &["init", "--initial-branch=main", "--quiet"]);
    git(&repo, &["config", "user.email", "probe@example.com"]);
    git(&repo, &["config", "user.name", "UI Probe"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    fs::write(
        repo.join("README.md"),
        "---\ntitle: Probe repo\n---\n# Probe repo\n\nA probe repository for the new run page.\n",
    )
    .expect("readme");
    fs::create_dir_all(repo.join("docs/nested")).expect("docs folders");
    fs::write(
        repo.join("docs/guide.md"),
        "---\ntitle: User guide\n---\n# User guide\n\nHow to use it.\n\n- [ ] unchecked step\n- [x] checked step\n",
    )
    .expect("guide");
    fs::write(
        repo.join("docs/nested/notes.md"),
        "No heading here.\n\nNested notes.\n",
    )
    .expect("nested notes");
    fs::write(repo.join("notes.md"), "# Root notes\n").expect("root notes");
    fs::create_dir_all(repo.join("docs/.hidden")).expect("hidden folder");
    fs::write(repo.join("docs/.hidden/secret.md"), "# Hidden secret\n").expect("hidden doc");
    fs::write(repo.join("docs/notes.txt"), "not markdown\n").expect("non-markdown");
    fs::create_dir_all(warp_flow_core::layout::dir(&repo)).expect("the .flow folder");
    seed_legacy_flow(&repo, "implement", 1);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "--quiet", "-m", "probe"]);
    repo
}

fn git(dir: &Path, args: &[&str]) {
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

/// One scanned run under `repo`: a real spec and run record, a one-step pinned
/// workflow, and a card on the board.
fn seed_run(repo: &Path, id: &str, status: &str, step: &str) {
    let dir = repo.join(".scratch").join(id);
    fs::create_dir_all(&dir).expect("issue folder");
    fs::write(
        dir.join("spec.md"),
        format!("---\nstatus: ready-for-agent\n---\n\n# Run {id}\n\nBody.\n"),
    )
    .expect("spec.md");
    fs::write(
        warp_flow_core::layout::pinned_workflow(&dir),
        format!(
            "schema = 3\nname = \"implement\"\nrevision = 1\n\n[[step]]\nid = \"{step}\"\n\
             kind = \"harness\"\nskill = \"code\"\nper_task = false\n"
        ),
    )
    .expect("workflow.toml");
    fs::write(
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

fn open_app(cx: &mut TestAppContext, repos: Vec<PathBuf>) -> WindowHandle<FlowApp> {
    let mut page = None;
    let handle = cx.open_window(size(px(1500.), px(960.)), |window, cx| {
        let app = FlowApp::new(Launch { repos }, window, cx);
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

/// Let the background scan and the render land, then paint the frame.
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

/// Whether the accessibility tree carries a control with this exact name.
fn has_label(cx: &mut VisualTestContext, label: &str) -> bool {
    use gpui_kit::test::TestQueryExt as _;
    cx.update(|window, _| window.try_find_by_label(label).is_some())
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

/// Read form state through the app context, for probe methods that need
/// `&App` to read an input entity's value.
fn state_cx<T>(
    handle: WindowHandle<FlowApp>,
    cx: &mut VisualTestContext,
    read: impl FnOnce(&FlowApp, &gpui::App) -> T,
) -> T {
    handle
        .read_with(cx, |app, cx| read(app, cx))
        .expect("the window is open")
}

fn history_len(handle: WindowHandle<FlowApp>, cx: &mut VisualTestContext) -> usize {
    state(handle, cx, |app| app.history_len_for_probe())
}

fn cleanup(home: &Path) {
    let _ = fs::remove_dir_all(home);
}

/// Open the New run page from the Runs list's New run button and let it render.
fn open_new_run(cx: &mut VisualTestContext) {
    click(cx, "flow-runs-new");
    assert!(
        cx.debug_bounds("flow-new-run").is_some(),
        "the New run page opens"
    );
}

/// Expand the compact Flow + Run Setting summary row so its controls render.
fn expand_settings(cx: &mut VisualTestContext) {
    if cx.debug_bounds("flow-new-run-flow-label").is_none() {
        click(cx, "flow-new-run-settings-change");
    }
    assert!(
        cx.debug_bounds("flow-new-run-flow-label").is_some(),
        "the Flow and Run Setting controls are shown"
    );
}

/// Pick the repository document whose relative path is `label` from the kit
/// document picker.
fn pick_document(cx: &mut VisualTestContext, label: &str) {
    click(cx, "flow-new-run-document");
    assert!(
        cx.debug_bounds("flow-new-run-document-panel").is_some(),
        "the document picker opens"
    );
    click(cx, &format!("flow-new-run-document-row-{label}"));
    assert!(
        cx.debug_bounds("flow-new-run-document-panel").is_none(),
        "picking a document closes the picker"
    );
}

/// Attach local files through the OS picker path (the real picker prompt the
/// page opens), settling the background read.
fn attach_paths(cx: &mut VisualTestContext, paths: Vec<PathBuf>) {
    click(cx, "flow-new-run-attach");
    assert!(
        cx.did_prompt_for_paths(),
        "Attach file opens the OS path picker"
    );
    cx.simulate_path_prompt_response(move |_| Some(paths));
    settle(cx);
    settle(cx);
}

/// Focus a single-line field, replace its whole value and settle the form.
fn replace_field(cx: &mut VisualTestContext, selector: &str, text: &str) {
    click(cx, selector);
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_keystrokes("backspace");
    if !text.is_empty() {
        cx.simulate_input(text);
    }
    settle(cx);
}

#[gpui_kit::gpui::test]
fn new_run_is_a_page_in_the_detail_pane_beside_the_runs_list(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("page");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo");
    let handle = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    assert!(
        cx.debug_bounds("flow-list").is_some(),
        "the Runs list draws"
    );
    assert!(
        cx.debug_bounds("flow-board").is_some(),
        "the board is the detail"
    );
    assert_eq!(history_len(handle, cx), 0);

    open_new_run(cx);
    assert!(
        cx.debug_bounds("flow-new-run").is_some(),
        "the page fills the detail pane"
    );
    assert!(
        cx.debug_bounds("flow-list").is_some(),
        "the Runs list remains beside the page"
    );
    assert!(
        cx.debug_bounds("flow-runs-new").is_some(),
        "the list keeps its New run entry"
    );
    assert!(
        cx.debug_bounds("flow-runs-new-icon").is_some(),
        "the New run button carries its plus glyph"
    );
    assert!(
        cx.debug_bounds("flow-board").is_none(),
        "the page replaces only the detail pane, not the list"
    );
    for selector in [
        "flow-new-run-back",
        "flow-new-run-title",
        "flow-new-run-subtitle",
        "flow-new-run-cancel",
        "flow-new-run-create",
        "flow-new-run-request",
        "flow-new-run-title-field",
        "flow-new-run-slug-field",
        "flow-new-run-settings-summary",
        "flow-new-run-settings-summary-text",
        "flow-new-run-settings-change",
        "flow-new-run-context",
        "flow-new-run-attach",
        "flow-new-run-document",
        "flow-new-run-triage-note",
        "flow-new-run-branch",
        "flow-new-run-folder",
        "flow-new-run-help",
        "flow-new-run-help-title",
        "flow-new-run-checklist",
        "flow-new-run-checklist-request",
        "flow-new-run-sources",
        "flow-new-run-source-count",
        "flow-new-run-sources-empty",
    ] {
        assert!(
            cx.debug_bounds(selector).is_some(),
            "the page carries {selector}"
        );
    }
    assert!(
        cx.debug_bounds("flow-new-run-jira").is_none(),
        "no Jira control appears beside Attach file and Document"
    );
    // Request is the first field and the Flow/Run Setting controls start
    // collapsed behind the compact summary row.
    let request_bounds = bounds(cx, "flow-new-run-request");
    let title_bounds = bounds(cx, "flow-new-run-title-field");
    let summary_bounds = bounds(cx, "flow-new-run-settings-summary");
    assert!(
        request_bounds.origin.y < title_bounds.origin.y,
        "Request sits above the optional title/slug fields"
    );
    assert!(
        request_bounds.origin.y < summary_bounds.origin.y,
        "Request sits above the Flow and Run Setting summary"
    );
    assert!(
        cx.debug_bounds("flow-new-run-flow-implement").is_none(),
        "the Flow choice is not expanded by default"
    );
    assert!(
        cx.debug_bounds("flow-new-run-effort-max").is_none(),
        "the Run Setting is not expanded by default"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_settings_summary_for_probe()).as_deref(),
        Some("Flow: implement · Max effort: no harness steps"),
        "the compact summary names the default flow and effort"
    );
    assert!(
        !state(handle, cx, |app| app.new_run_settings_open_for_probe()),
        "the settings start collapsed"
    );
    assert!(
        has_label(cx, "Flow: implement · Max effort: no harness steps. Change"),
        "the summary names the defaults for assistive tech"
    );
    assert!(
        has_label(cx, "How runs work"),
        "the help panel explains the run path"
    );
    for step in [
        "1 · Request",
        "2 · Plan & approve",
        "3 · Code, gates & review",
        "4 · Merge, summary & approve",
    ] {
        assert!(has_label(cx, step), "the help panel names {step}");
    }
    assert!(
        has_label(cx, "First run checklist"),
        "the empty-state checklist is shown"
    );
    // The page opens on the request field: typing reaches it without a click.
    cx.simulate_input("Typed without clicking");
    assert_eq!(
        handle
            .read_with(cx, |app, cx| app.new_run_request_for_probe(cx))
            .expect("the page is open"),
        Some("Typed without clicking".to_owned())
    );
    assert!(
        handle
            .read_with(cx, |app, cx| app.new_run_ready_for_probe(cx))
            .expect("the page is open"),
        "a prompt alone arms Create"
    );
    click(cx, "flow-new-run-settings-change");
    for selector in [
        "flow-new-run-flow",
        "flow-new-run-flow-label",
        "flow-new-run-flow-options",
        "flow-new-run-flow-implement",
        "flow-new-run-run-setting",
    ] {
        assert!(
            cx.debug_bounds(selector).is_some(),
            "Change expands {selector}"
        );
    }
    assert!(
        state(handle, cx, |app| app.new_run_settings_open_for_probe()),
        "Change opens the disclosure"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_repo_for_probe()),
        Some(repo.clone()),
        "the page defaults to the first configured repository"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_flow_options_for_probe()),
        vec!["implement".to_owned()],
        "the Flow choice lists the repository's flow"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_selected_flow_for_probe()),
        Some("implement".to_owned()),
        "the legacy flow is preselected as the repository default"
    );
    assert!(
        has_label(cx, "Flow implement"),
        "the flow choice has an accessible label"
    );
    click(cx, "flow-new-run-settings-change");
    assert!(
        cx.debug_bounds("flow-new-run-flow-implement").is_none(),
        "a second Change collapses the controls again"
    );
    assert_eq!(
        history_len(handle, cx),
        1,
        "opening the page pushes the view it replaced"
    );

    // Esc leaves the page and restores the board through history.
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(cx.debug_bounds("flow-new-run").is_none());
    assert!(cx.debug_bounds("flow-board").is_some());
    assert_eq!(history_len(handle, cx), 0);
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn back_cancel_and_escape_restore_the_exact_prior_view(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("history");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);

    let repo = seed_repo(&home, "repo");
    seed_run(&repo, "existing", "running", "code");
    let handle = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    // A run is open: the page is opened over that view, not over the board.
    click(cx, "flow-card-repo-existing");
    assert!(cx.debug_bounds("flow-run").is_some());
    assert_eq!(history_len(handle, cx), 1);

    open_new_run(cx);
    assert!(cx.debug_bounds("flow-list").is_some(), "the list stays");
    assert_eq!(history_len(handle, cx), 2);

    // Esc closes the open document picker first: the page and its history
    // entry stay.
    click(cx, "flow-new-run-document");
    assert!(
        cx.debug_bounds("flow-new-run-document-panel").is_some(),
        "the picker is open"
    );
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-new-run-document-panel").is_none(),
        "the first Esc closes the picker"
    );
    assert!(
        cx.debug_bounds("flow-new-run").is_some(),
        "the page stays open after the picker closes"
    );
    assert_eq!(history_len(handle, cx), 2);

    // A second Esc leaves the page and restores the exact prior run view.
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(cx.debug_bounds("flow-new-run").is_none());
    assert!(
        cx.debug_bounds("flow-run").is_some(),
        "the prior run view came back, not the board"
    );
    assert_eq!(
        state(handle, cx, |app| app
            .selected_run_for_probe()
            .map(|key| key.id.clone())),
        Some("existing".to_owned())
    );
    assert_eq!(history_len(handle, cx), 1);

    // Back to runs consumes the page entry through the same history seam.
    open_new_run(cx);
    assert_eq!(history_len(handle, cx), 2);
    click(cx, "flow-new-run-back");
    assert!(cx.debug_bounds("flow-new-run").is_none());
    assert!(cx.debug_bounds("flow-run").is_some());
    assert_eq!(history_len(handle, cx), 1);

    // Cancel does the same.
    open_new_run(cx);
    assert_eq!(history_len(handle, cx), 2);
    click(cx, "flow-new-run-cancel");
    assert!(cx.debug_bounds("flow-new-run").is_none());
    assert!(cx.debug_bounds("flow-run").is_some());
    assert_eq!(history_len(handle, cx), 1);

    // The title-bar Back while the page is open consumes exactly its entry.
    open_new_run(cx);
    assert_eq!(history_len(handle, cx), 2);
    click(cx, "flow-back");
    assert!(cx.debug_bounds("flow-new-run").is_none());
    assert!(cx.debug_bounds("flow-run").is_some());
    assert_eq!(history_len(handle, cx), 1);

    // Back once more restores the board the run was opened from.
    click(cx, "flow-back");
    assert!(cx.debug_bounds("flow-board").is_some());
    assert_eq!(history_len(handle, cx), 0);
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn document_picker_lists_real_repository_markdown_and_previews_it(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("documents");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo");
    let handle = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_new_run(cx);
    click(cx, "flow-new-run-document");
    assert!(
        cx.debug_bounds("flow-new-run-document-panel").is_some(),
        "Document opens the kit picker inline"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_document_labels_for_probe()),
        vec![
            "README.md".to_owned(),
            "docs/guide.md".to_owned(),
            "docs/nested/notes.md".to_owned(),
        ],
        "the real README.md and docs/**/*.md documents, sorted by relative path"
    );
    for label in ["README.md", "docs/guide.md", "docs/nested/notes.md"] {
        assert!(
            cx.debug_bounds(selector(&format!("flow-new-run-document-row-{label}")))
                .is_some(),
            "the picker lists {label}"
        );
    }
    for absent in [
        "flow-new-run-document-row-notes.md",
        "flow-new-run-document-row-docs/notes.txt",
        "flow-new-run-document-row-docs/.hidden/secret.md",
    ] {
        assert!(
            cx.debug_bounds(absent).is_none(),
            "the picker does not list {absent}"
        );
    }

    // A document that vanished after discovery is refused with its own
    // message and never becomes a partial source.
    fs::remove_file(repo.join("docs/nested/notes.md")).expect("remove the nested doc");
    click(cx, "flow-new-run-document-row-docs/nested/notes.md");
    assert!(
        state(handle, cx, |app| app.new_run_attachments_for_probe()).is_empty(),
        "a failed document read adds no source"
    );
    assert!(
        cx.debug_bounds("flow-new-run-error").is_some(),
        "the failed read is shown inline"
    );
    let error = state(handle, cx, |app| app.new_run_error_for_probe()).expect("read error");
    assert!(
        error.contains("notes.md") && error.contains("could not be read"),
        "the error names the file: {error}"
    );

    // Reopen the picker for the filtered read.
    click(cx, "flow-new-run-document");
    // The picker's filter input narrows the real rows.
    cx.simulate_input("guide");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-new-run-document-row-docs/guide.md")
            .is_some()
    );
    assert!(
        cx.debug_bounds("flow-new-run-document-row-README.md")
            .is_none()
    );
    assert!(
        cx.debug_bounds("flow-new-run-document-filter").is_some(),
        "the picker's filter input stays drawn"
    );

    click(cx, "flow-new-run-document-row-docs/guide.md");
    assert!(
        cx.debug_bounds("flow-new-run-document-panel").is_none(),
        "picking a document closes the picker"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_attachments_for_probe()),
        vec!["guide.md".to_owned()],
        "the document is read and added once as a source"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_source_labels_for_probe()),
        vec!["docs/guide.md".to_owned()]
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_selected_source_for_probe()),
        Some("guide.md".to_owned())
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_preview_kind_for_probe()),
        Some("markdown")
    );
    assert!(
        cx.debug_bounds("flow-new-run-preview-markdown").is_some(),
        "Markdown renders through the family renderer"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_preview_text_for_probe()),
        Some(fs::read_to_string(repo.join("docs/guide.md")).expect("guide")),
        "the preview is the actual file's content"
    );
    assert!(
        handle
            .read_with(cx, |app, cx| app.new_run_preview_read_only_for_probe(cx))
            .expect("the window is open"),
        "the Markdown preview is read-only"
    );

    // Reopening the picker marks the already-added document checked; picking it
    // again does not duplicate it.
    click(cx, "flow-new-run-document");
    let rows = state(handle, cx, |app| app.new_run_document_rows_for_probe());
    assert!(
        rows.contains(&("docs/guide.md".to_owned(), true)),
        "the selected document is checked in the picker: {rows:?}"
    );
    assert!(
        rows.contains(&("README.md".to_owned(), false)),
        "an unselected document is not checked: {rows:?}"
    );
    click(cx, "flow-new-run-document-row-docs/guide.md");
    assert_eq!(
        state(handle, cx, |app| app.new_run_attachments_for_probe()),
        vec!["guide.md".to_owned()],
        "selecting the same document twice adds it once"
    );

    // A second document is a second source and becomes the selected preview.
    pick_document(cx, "README.md");
    assert_eq!(
        state(handle, cx, |app| app.new_run_attachments_for_probe()),
        vec!["guide.md".to_owned(), "README.md".to_owned()]
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_selected_source_for_probe()),
        Some("README.md".to_owned())
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_preview_text_for_probe()),
        Some(fs::read_to_string(repo.join("README.md")).expect("readme"))
    );
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn sources_preview_honestly_and_remove_to_empty(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("sources");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo");
    let handle = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let notes = home.join("notes.txt");
    fs::write(&notes, "the failing log\nline two\n").expect("notes");
    let shot = home.join("shot.png");
    fs::write(&shot, TINY_PNG).expect("png");
    let log = home.join("trace.log");
    fs::write(&log, "start\nend\n").expect("log");
    let blob = home.join("blob.bin");
    fs::write(&blob, [0u8, 1, 2, 255, 254, 0]).expect("binary");

    open_new_run(cx);
    // Picking the same file twice in one dialog attaches it once.
    attach_paths(
        cx,
        vec![
            notes.clone(),
            shot.clone(),
            log.clone(),
            blob.clone(),
            notes.clone(),
        ],
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_attachments_for_probe()),
        vec![
            "notes.txt".to_owned(),
            "shot.png".to_owned(),
            "trace.log".to_owned(),
            "blob.bin".to_owned(),
        ],
        "duplicate paths are deduplicated and the rest keep attach order"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_selected_source_for_probe()),
        Some("blob.bin".to_owned()),
        "the newest source is selected"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_preview_kind_for_probe()),
        Some("notice")
    );
    assert!(
        cx.debug_bounds("flow-new-run-preview-notice").is_some(),
        "an unknown/binary file gets a metadata notice, not garbage"
    );
    let notice =
        state(handle, cx, |app| app.new_run_preview_notice_for_probe()).expect("the notice text");
    assert!(
        notice.contains("blob.bin"),
        "the notice names the file: {notice}"
    );
    assert!(
        notice.contains("text/plain"),
        "the notice states its mime: {notice}"
    );

    // Text/log previews are a monospace reader of the real content.
    click(cx, "flow-new-run-source-tab-trace.log");
    assert_eq!(
        state(handle, cx, |app| app.new_run_preview_kind_for_probe()),
        Some("text")
    );
    assert!(cx.debug_bounds("flow-new-run-preview-text").is_some());
    assert_eq!(
        state(handle, cx, |app| app.new_run_preview_text_for_probe()),
        Some("start\nend\n".to_owned())
    );

    // PNG previews decode through the existing image path.
    click(cx, "flow-new-run-source-tab-shot.png");
    assert_eq!(
        state(handle, cx, |app| app.new_run_preview_kind_for_probe()),
        Some("image")
    );
    assert!(cx.debug_bounds("flow-new-run-preview-image").is_some());

    // Removing a source that is not selected keeps the preview.
    click(cx, "flow-new-run-source-tab-trace.log");
    click(cx, "flow-new-run-source-remove-shot.png");
    assert_eq!(
        state(handle, cx, |app| app.new_run_attachments_for_probe()),
        vec![
            "notes.txt".to_owned(),
            "trace.log".to_owned(),
            "blob.bin".to_owned()
        ]
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_selected_source_for_probe()),
        Some("trace.log".to_owned()),
        "removing another tab does not move the selection"
    );

    // Removing the selected source selects a remaining one.
    click(cx, "flow-new-run-source-remove-trace.log");
    assert_eq!(
        state(handle, cx, |app| app.new_run_selected_source_for_probe()),
        Some("blob.bin".to_owned())
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_preview_kind_for_probe()),
        Some("notice")
    );

    // Removing down to none shows the empty state and explains a prompt is
    // enough.
    click(cx, "flow-new-run-source-remove-blob.bin");
    assert_eq!(
        state(handle, cx, |app| app.new_run_selected_source_for_probe()),
        Some("notes.txt".to_owned())
    );
    click(cx, "flow-new-run-source-remove-notes.txt");
    assert!(state(handle, cx, |app| app.new_run_attachments_for_probe()).is_empty());
    assert_eq!(
        state(handle, cx, |app| app.new_run_selected_source_for_probe()),
        None
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_preview_kind_for_probe()),
        None
    );
    assert!(cx.debug_bounds("flow-new-run-sources-empty").is_some());
    assert!(cx.debug_bounds("flow-new-run-preview-notice").is_none());

    // Re-attaching after removal adds the single file once more.
    attach_paths(cx, vec![notes.clone()]);
    assert_eq!(
        state(handle, cx, |app| app.new_run_attachments_for_probe()),
        vec!["notes.txt".to_owned()]
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_preview_kind_for_probe()),
        Some("text")
    );
    cleanup(&home);
}

/// Dragging a file from the file manager and dropping it anywhere on the page
/// attaches it through the same read path as the OS picker.
#[gpui_kit::gpui::test]
fn new_run_accepts_a_file_dropped_on_the_page(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("drop");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo");
    let handle = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let dropped = home.join("dropped.log");
    fs::write(&dropped, "dropped line\n").expect("dropped file");
    open_new_run(cx);
    let page = bounds(cx, "flow-new-run");
    let position = Point {
        x: page.origin.x + page.size.width / 2.,
        y: page.origin.y + page.size.height / 2.,
    };
    cx.update(|window, cx| {
        let paths = ExternalPaths([dropped.clone()].into_iter().collect());
        let _ = window.dispatch_event(
            FileDropEvent::Entered { position, paths }.to_platform_input(),
            cx,
        );
        let _ = window.dispatch_event(FileDropEvent::Submit { position }.to_platform_input(), cx);
        let _ = window.dispatch_event(FileDropEvent::Exited.to_platform_input(), cx);
    });
    settle(cx);
    settle(cx);
    assert_eq!(
        state(handle, cx, |app| app.new_run_attachments_for_probe()),
        vec!["dropped.log".to_owned()],
        "the dropped file attached anywhere on the page"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_preview_kind_for_probe()),
        Some("text")
    );
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn new_run_writes_the_issue_folder_and_opens_the_run(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("one");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo");
    let handle = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_new_run(cx);
    // The page opens with the request focused: this types without clicking it.
    cx.simulate_input("Probe the new run form");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Create a run from the screen.");
    settle(cx);

    // The folder line follows the request's first line, before the folder exists.
    let folder = repo.join(".scratch/probe-the-new-run-form");
    assert!(!folder.exists(), "nothing is written until Create run");
    assert_eq!(
        state(handle, cx, |app| app.new_run_folder_for_probe()),
        Some(".scratch/probe-the-new-run-form".to_owned())
    );

    // Ctrl-Enter creates when the form is ready and the request holds focus.
    cx.simulate_keystrokes("ctrl-enter");
    settle(cx);
    for _ in 0..6 {
        settle(cx);
    }

    assert!(
        cx.debug_bounds("flow-new-run").is_none(),
        "the page closes once the folder is written"
    );
    let spec = fs::read_to_string(folder.join("spec.md")).expect("spec.md is written");
    assert_eq!(
        spec,
        "---\ntitle: Probe the new run form\n---\n# Probe the new run form\n\nCreate a run from the screen.\n"
    );
    let pin = warp_flow_core::layout::pinned_workflow(&folder);
    assert_eq!(
        pin,
        folder.join("workflow.toml"),
        "the default flow is pinned at the issue folder's workflow.toml"
    );
    let pinned = read_workflow(&pin);
    assert_eq!(pinned.name, "implement");
    assert_eq!(pinned.revision, 1, "the repository flow's revision is kept");
    assert_eq!(
        pinned,
        read_workflow(&warp_flow_core::layout::workflow_file(&repo)),
        "the pin is the preselected legacy default's graph"
    );

    // The real scan lands the run, and the window opens it with Start run in reach.
    let key = handle
        .read_with(cx, |page, _| page.run_screen_for_probe().cloned())
        .expect("the window is open");
    let key = key.expect("the new run is open");
    assert_eq!(key.id, "probe-the-new-run-form");
    assert!(
        cx.debug_bounds("flow-run").is_some(),
        "the run screen draws"
    );
    assert!(
        cx.debug_bounds("flow-run-start").is_some(),
        "a new run offers Start run"
    );
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn source_only_create_writes_title_slug_brief_and_copies_the_document(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("source-only");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo");
    let handle = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_new_run(cx);
    // Neither a prompt nor a source: Create is disabled and writes nothing.
    assert!(
        !handle
            .read_with(cx, |app, cx| app.new_run_ready_for_probe(cx))
            .expect("the page is open"),
        "an empty form is not ready"
    );
    click(cx, "flow-new-run-create");
    assert!(cx.debug_bounds("flow-new-run").is_some());
    assert!(
        !repo.join(".scratch").exists(),
        "a disabled Create writes no folder"
    );
    cx.simulate_keystrokes("ctrl-enter");
    settle(cx);
    assert!(
        !repo.join(".scratch").exists(),
        "Ctrl-Enter on an empty form writes no folder"
    );

    // A repository document alone is enough; its real title names the run.
    pick_document(cx, "docs/guide.md");
    assert!(
        handle
            .read_with(cx, |app, cx| app.new_run_ready_for_probe(cx))
            .expect("the page is open"),
        "a source alone arms Create"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_folder_for_probe()),
        Some(".scratch/user-guide".to_owned()),
        "the folder follows the document's first H1"
    );
    assert_eq!(
        state_cx(handle, cx, |app, cx| app.new_run_title_for_probe(cx)),
        Some("User guide".to_owned()),
        "the title field is seeded from the first source's H1"
    );
    assert_eq!(
        state_cx(handle, cx, |app, cx| app.new_run_slug_field_for_probe(cx)),
        Some("user-guide".to_owned()),
        "the slug field is seeded from the source-derived title"
    );
    assert_eq!(
        state_cx(handle, cx, |app, cx| app
            .new_run_resolved_title_for_probe(cx)),
        Some("User guide".to_owned())
    );

    click(cx, "flow-new-run-create");
    settle(cx);
    for _ in 0..6 {
        settle(cx);
    }
    assert!(cx.debug_bounds("flow-new-run").is_none());

    let issue = repo.join(".scratch/user-guide");
    assert_eq!(
        fs::read_to_string(issue.join("spec.md")).expect("spec.md"),
        "---\ntitle: User guide\n---\n# User guide\n\nThis run was created from the selected source: `docs/guide.md`.\n\n## Attachments\n\n- [attachments/guide.md](attachments/guide.md) — text/plain\n"
    );
    assert_eq!(
        fs::read(issue.join("attachments/guide.md")).expect("copied document"),
        fs::read(repo.join("docs/guide.md")).expect("real document"),
        "the actual repository document is copied into attachments"
    );
    assert_eq!(
        read_workflow(&warp_flow_core::layout::pinned_workflow(&issue)).name,
        "implement",
        "a selected default flow is pinned beside spec.md"
    );
    let run = handle
        .read_with(cx, |app, _| app.run_screen_for_probe().cloned())
        .expect("the window is open")
        .expect("the next scan opens the created run");
    assert_eq!(run.id, "user-guide");
    assert_eq!(run.repo, repo);
    assert!(
        cx.debug_bounds("flow-run-start").is_some(),
        "Start run is reachable on the created Triage run"
    );

    // The same source-only title again lands in a unique folder, never over
    // the first run.
    open_new_run(cx);
    pick_document(cx, "docs/guide.md");
    click(cx, "flow-new-run-create");
    settle(cx);
    for _ in 0..6 {
        settle(cx);
    }
    assert!(
        repo.join(".scratch/user-guide-2/spec.md").is_file(),
        "a second source-only run gets the next unique slug"
    );
    assert_eq!(
        read_workflow(&warp_flow_core::layout::pinned_workflow(
            repo.join(".scratch/user-guide-2")
        ))
        .name,
        "implement"
    );
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn new_run_attaches_files_to_the_request(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("attachments");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo");
    let handle = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_new_run(cx);
    cx.simulate_input("Probe the attached request");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Create a run with attachments.");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-new-run-attach").is_some(),
        "the page offers Attach file"
    );
    assert!(
        cx.debug_bounds("flow-new-run-sources-empty").is_some(),
        "with no source the empty state explains what will appear"
    );

    let notes = home.join("notes.txt");
    fs::write(&notes, "the failing log\n").expect("notes");
    let shot = home.join("shot.png");
    fs::write(&shot, TINY_PNG).expect("png");
    let folder = home.join("folder");
    fs::create_dir(&folder).expect("folder");

    attach_paths(cx, vec![notes.clone(), shot.clone(), folder.clone()]);

    assert_eq!(
        state(handle, cx, |app| app.new_run_attachments_for_probe()),
        vec!["notes.txt".to_owned(), "shot.png".to_owned()],
        "the folder was skipped and the two files landed in order"
    );
    assert!(
        cx.debug_bounds("flow-new-run-source-tab-notes.txt")
            .is_some(),
        "the text file has a source tab"
    );
    assert!(
        cx.debug_bounds("flow-new-run-source-tab-shot.png")
            .is_some(),
        "the image has a source tab"
    );
    assert!(
        cx.debug_bounds("flow-new-run-error").is_some(),
        "the folder's refusal reaches the message line"
    );

    click(cx, "flow-new-run-source-remove-notes.txt");
    assert_eq!(
        state(handle, cx, |app| app.new_run_attachments_for_probe()),
        vec!["shot.png".to_owned()],
        "the remove button takes one source back out"
    );
    assert!(
        cx.debug_bounds("flow-new-run-source-tab-notes.txt")
            .is_none(),
        "the removed source tab is gone"
    );

    // Re-attaching lands the file after the one that stayed: attach order is
    // what `spec.md` follows.
    attach_paths(cx, vec![notes.clone()]);
    assert_eq!(
        state(handle, cx, |app| app.new_run_attachments_for_probe()),
        vec!["shot.png".to_owned(), "notes.txt".to_owned()]
    );
    assert!(
        cx.debug_bounds("flow-new-run-error").is_none(),
        "an attach with nothing refused clears the message line"
    );

    click(cx, "flow-new-run-create");
    settle(cx);

    let issue = repo.join(".scratch/probe-the-attached-request");
    assert_eq!(
        fs::read(issue.join("attachments/notes.txt")).expect("notes bytes"),
        b"the failing log\n",
        "the text file is copied byte for byte"
    );
    assert_eq!(
        fs::read(issue.join("attachments/shot.png")).expect("png bytes"),
        TINY_PNG,
        "the image is copied byte for byte"
    );
    assert!(
        !issue.join("attachments/folder").exists(),
        "the folder never reached the issue folder"
    );
    assert_eq!(
        fs::read_to_string(issue.join("spec.md")).expect("spec.md"),
        "---\ntitle: Probe the attached request\n---\n# Probe the attached request\n\nCreate a run with attachments.\n\n## Attachments\n\n![](attachments/shot.png)\n- [attachments/notes.txt](attachments/notes.txt) — text/plain\n"
    );
    assert_eq!(
        read_workflow(&warp_flow_core::layout::pinned_workflow(&issue)).name,
        "implement",
        "the created run carries its pinned flow beside the attachments"
    );
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn new_run_pastes_an_image_into_the_request(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("paste");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo");
    let handle = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_new_run(cx);
    assert!(
        cx.debug_bounds("flow-new-run-request").is_some(),
        "the page seats the request area"
    );

    cx.write_to_clipboard(gpui::ClipboardItem::new_image(&gpui::Image {
        format: gpui::ImageFormat::Png,
        bytes: TINY_PNG.to_vec(),
        id: 1,
    }));
    cx.update(|window, cx| window.dispatch_action(Box::new(gpui_kit::component::input::Paste), cx));
    settle(cx);

    assert_eq!(
        state(handle, cx, |app| app.new_run_attachments_for_probe()),
        vec!["paste-1.png".to_owned()],
        "the pasted image is the page's one source"
    );
    assert!(
        cx.debug_bounds("flow-new-run-source-tab-paste-1.png")
            .is_some(),
        "the pasted image has a source tab"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_preview_kind_for_probe()),
        Some("image"),
        "the pasted image is previewed as an image"
    );
    assert_eq!(
        handle
            .read_with(cx, |app, cx| app.new_run_request_for_probe(cx))
            .expect("the page is open"),
        Some(String::new()),
        "the image paste inserts no text into the request"
    );

    cx.simulate_input("Paste the screenshot");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("The image explains the ask.");
    settle(cx);
    click(cx, "flow-new-run-create");
    settle(cx);

    let issue = repo.join(".scratch/paste-the-screenshot");
    assert_eq!(
        fs::read(issue.join("attachments/paste-1.png")).expect("the pasted bytes"),
        TINY_PNG,
        "Create writes the pasted image byte for byte"
    );
    assert!(
        fs::read_to_string(issue.join("spec.md"))
            .expect("spec.md")
            .contains("![](attachments/paste-1.png)"),
        "spec.md embeds the pasted image"
    );
    assert_eq!(
        read_workflow(&warp_flow_core::layout::pinned_workflow(&issue)).name,
        "implement"
    );
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn new_run_repository_defaults_to_the_scope_and_picks_another(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("many");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let first = seed_repo(&home, "repo-a");
    let second = seed_repo(&home, "repo-b");
    fs::write(second.join("docs/only-in-b.md"), "# Only in B\n").expect("b-only doc");

    let handle = open_app(cx, vec![first.clone(), second.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // With no scope selected the page defaults to the first configured repo.
    open_new_run(cx);
    assert_eq!(
        state(handle, cx, |app| app.new_run_repo_for_probe()),
        Some(first.clone())
    );
    assert!(
        cx.debug_bounds("flow-new-run-repos").is_some(),
        "the page offers the real configured repositories"
    );
    assert!(cx.debug_bounds("flow-new-run-repo-repo-a").is_some());
    assert!(cx.debug_bounds("flow-new-run-repo-repo-b").is_some());
    click(cx, "flow-new-run-document");
    assert!(
        state(handle, cx, |app| app.new_run_document_labels_for_probe())
            .contains(&"docs/guide.md".to_owned())
    );
    assert!(
        !state(handle, cx, |app| app.new_run_document_labels_for_probe())
            .contains(&"docs/only-in-b.md".to_owned()),
        "the document list is scanned from the default repository"
    );
    cx.simulate_keystrokes("escape");
    settle(cx);
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(cx.debug_bounds("flow-new-run").is_none());
    assert_eq!(
        state(handle, cx, |app| app
            .selected_repo_for_probe()
            .map(Path::to_path_buf)),
        None
    );

    // A selected Runs scope decides the page's default repository.
    click(cx, "flow-runs-repo-repo-b");
    assert_eq!(
        state(handle, cx, |app| app
            .selected_repo_for_probe()
            .map(Path::to_path_buf)),
        Some(second.clone())
    );
    open_new_run(cx);
    assert_eq!(
        state(handle, cx, |app| app.new_run_repo_for_probe()),
        Some(second.clone()),
        "the page opens on the current Runs scope"
    );
    click(cx, "flow-new-run-document");
    assert!(
        state(handle, cx, |app| app.new_run_document_labels_for_probe())
            .contains(&"docs/only-in-b.md".to_owned()),
        "the picked scope's real documents are listed"
    );
    cx.simulate_keystrokes("escape");
    settle(cx);

    // Switching the repository reloads the document list from the new repo.
    click(cx, "flow-new-run-repo-repo-a");
    assert_eq!(
        state(handle, cx, |app| app.new_run_repo_for_probe()),
        Some(first.clone())
    );
    click(cx, "flow-new-run-document");
    let labels = state(handle, cx, |app| app.new_run_document_labels_for_probe());
    assert!(
        labels.contains(&"docs/guide.md".to_owned())
            && !labels.contains(&"docs/only-in-b.md".to_owned()),
        "the picker follows the picked repository: {labels:?}"
    );
    cx.simulate_keystrokes("escape");
    settle(cx);

    click(cx, "flow-new-run-request");
    cx.simulate_input("A run for the second repository");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Create it in repo-b.");
    settle(cx);
    assert!(
        handle
            .read_with(cx, |app, cx| app.new_run_ready_for_probe(cx))
            .expect("the page is open"),
        "the switched repository's request and default flow arm Create"
    );
    click(cx, "flow-new-run-create");
    settle(cx);

    assert!(
        first
            .join(".scratch/a-run-for-the-second-repository/spec.md")
            .is_file(),
        "the picked repository receives the issue folder"
    );
    let pinned = read_workflow(&warp_flow_core::layout::pinned_workflow(
        first.join(".scratch/a-run-for-the-second-repository"),
    ));
    assert_eq!(
        (pinned.name.as_str(), pinned.revision),
        ("implement", 1),
        "the picked repository's default flow is pinned"
    );
    assert!(
        !second.join(".scratch").exists(),
        "the other repository is untouched"
    );
    cleanup(&home);
}

/// A repository configured by a subfolder still files its runs at the git
/// root's `.scratch/`, while the key keeps the configured spelling so the board
/// and the pending-run lookup open the run it just wrote.
#[gpui_kit::gpui::test]
fn new_run_from_a_configured_subfolder_writes_at_the_git_root(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("subfolder");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let root = seed_repo(&home, "repo");
    let configured = root.join("packages/app");
    fs::create_dir_all(&configured).expect("configured subfolder");
    let handle = open_app(cx, vec![configured.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_new_run(cx);
    cx.simulate_input("Fix the nested checkout");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Write the issue at the git root.");
    settle(cx);
    click(cx, "flow-new-run-create");
    settle(cx);

    let issue = root.join(".scratch/fix-the-nested-checkout");
    assert_eq!(
        fs::read_to_string(issue.join("spec.md")).expect("spec.md at the git root"),
        "---\ntitle: Fix the nested checkout\n---\n# Fix the nested checkout\n\nWrite the issue at the git root.\n"
    );
    assert_eq!(
        read_workflow(&warp_flow_core::layout::pinned_workflow(&issue)).name,
        "implement",
        "the flow is found at the git root even for a configured subfolder"
    );
    assert!(
        !configured.join(".scratch").exists(),
        "nothing is written under the configured subfolder"
    );

    // The scan's run key keeps the configured spelling, so the pending run
    // still matches and the window opens it.
    let key = handle
        .read_with(cx, |page, _| page.run_screen_for_probe().cloned())
        .expect("the window is open")
        .expect("the new run is open");
    assert_eq!(
        key.repo, configured,
        "the key keeps the configured spelling"
    );
    assert_eq!(key.id, "fix-the-nested-checkout");
    assert!(
        cx.debug_bounds("flow-run").is_some(),
        "the run screen draws the new run"
    );
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn failed_create_keeps_the_form_and_reports_inline(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("failure");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo");
    let handle = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let notes = home.join("notes.txt");
    fs::write(&notes, "the file will vanish\n").expect("notes");

    open_new_run(cx);
    cx.simulate_input("Create the failing run");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("The source will vanish before Create.");
    settle(cx);
    attach_paths(cx, vec![notes.clone()]);
    fs::remove_file(&notes).expect("remove the source");
    settle(cx);

    click(cx, "flow-new-run-create");
    settle(cx);

    assert!(
        cx.debug_bounds("flow-new-run").is_some(),
        "a failed Create leaves the page open"
    );
    assert!(
        cx.debug_bounds("flow-new-run-error").is_some(),
        "the refusal is shown inline"
    );
    let error =
        state(handle, cx, |app| app.new_run_error_for_probe()).expect("the inline error text");
    assert!(
        error.contains("notes.txt") && error.contains("could not be read"),
        "the error says what failed: {error}"
    );
    assert_eq!(
        handle
            .read_with(cx, |app, cx| app.new_run_request_for_probe(cx))
            .expect("the page is open"),
        Some("Create the failing run\nThe source will vanish before Create.".to_owned()),
        "the request content is preserved"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_attachments_for_probe()),
        vec!["notes.txt".to_owned()],
        "the sources are preserved"
    );
    assert!(
        cx.debug_bounds("flow-new-run-source-tab-notes.txt")
            .is_some(),
        "the preserved source tab still draws"
    );
    assert!(
        !repo.join(".scratch/create-the-failing-run").exists(),
        "no partial issue folder is left behind"
    );
    assert!(
        !repo.join(".scratch").exists(),
        "the failed create leaves no .scratch debris"
    );

    // Removing the vanished source keeps the form ready through the request,
    // and Create then writes the folder.
    click(cx, "flow-new-run-source-remove-notes.txt");
    click(cx, "flow-new-run-create");
    settle(cx);
    assert!(
        repo.join(".scratch/create-the-failing-run/spec.md")
            .is_file(),
        "the preserved request still creates the run"
    );
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn new_run_flow_choice_lists_the_repository_flows_and_pins_the_chosen_one(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("flow-choice");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo");
    seed_named_flow(&repo, "review", 4);
    seed_named_flow(&repo, "release", 2);
    let handle = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_new_run(cx);
    expand_settings(cx);
    for selector in [
        "flow-new-run-flow",
        "flow-new-run-flow-label",
        "flow-new-run-flow-implement",
        "flow-new-run-flow-review",
        "flow-new-run-flow-release",
    ] {
        assert!(
            cx.debug_bounds(selector).is_some(),
            "the Flow choice shows {selector}"
        );
    }
    assert_eq!(
        state(handle, cx, |app| app.new_run_flow_options_for_probe()),
        vec![
            "implement".to_owned(),
            "release".to_owned(),
            "review".to_owned()
        ],
        "only this repository's flows, legacy first then named ids"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_selected_flow_for_probe()),
        Some("implement".to_owned()),
        "the legacy flow is the default and is preselected"
    );
    for label in ["Flow implement", "Flow release", "Flow review"] {
        assert!(
            has_label(cx, label),
            "the option is named for assistive tech: {label}"
        );
    }

    click(cx, "flow-new-run-flow-review");
    assert_eq!(
        state(handle, cx, |app| app.new_run_selected_flow_for_probe()),
        Some("review".to_owned()),
        "clicking a flow picks it"
    );
    click(cx, "flow-new-run-request");
    cx.simulate_input("Pin the review flow");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Create a run pinned to the named flow.");
    settle(cx);
    click(cx, "flow-new-run-create");
    settle(cx);
    for _ in 0..6 {
        settle(cx);
    }

    let issue = repo.join(".scratch/pin-the-review-flow");
    assert_eq!(
        fs::read_to_string(issue.join("spec.md")).expect("spec.md"),
        "---\ntitle: Pin the review flow\n---\n# Pin the review flow\n\nCreate a run pinned to the named flow.\n",
        "spec.md keeps its request and carries no flow field"
    );
    let pin = warp_flow_core::layout::pinned_workflow(&issue);
    assert_eq!(pin, issue.join("workflow.toml"));
    let pinned = read_workflow(&pin);
    assert_eq!(pinned.name, "review");
    assert_eq!(pinned.revision, 4, "the source flow's revision is pinned");
    assert_eq!(
        pinned,
        read_workflow(&warp_flow_core::layout::named_flow_file(&repo, "review")),
        "the pin is the selected named flow's graph"
    );

    // A second run without choosing another flow pins the default (legacy).
    open_new_run(cx);
    assert_eq!(
        state(handle, cx, |app| app.new_run_selected_flow_for_probe()),
        Some("implement".to_owned()),
        "reopening the page preselects the default again"
    );
    cx.simulate_input("Pin the default flow");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("The legacy default is preselected.");
    settle(cx);
    click(cx, "flow-new-run-create");
    settle(cx);
    for _ in 0..6 {
        settle(cx);
    }
    let second = repo.join(".scratch/pin-the-default-flow");
    let pinned = read_workflow(&warp_flow_core::layout::pinned_workflow(&second));
    assert_eq!((pinned.name.as_str(), pinned.revision), ("implement", 1));
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn changing_the_repository_resets_the_flow_choice_to_its_default(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("flow-reset");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let first = seed_repo(&home, "repo-a");
    seed_named_flow(&first, "review", 2);
    let second = seed_repo(&home, "repo-b");
    seed_legacy_flow(&second, "build", 3);
    seed_named_flow(&second, "extra", 1);
    let handle = open_app(cx, vec![first.clone(), second.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_new_run(cx);
    expand_settings(cx);
    assert_eq!(
        state(handle, cx, |app| app.new_run_selected_flow_for_probe()),
        Some("implement".to_owned())
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_flow_options_for_probe()),
        vec!["implement".to_owned(), "review".to_owned()]
    );
    click(cx, "flow-new-run-flow-review");
    assert_eq!(
        state(handle, cx, |app| app.new_run_selected_flow_for_probe()),
        Some("review".to_owned())
    );

    click(cx, "flow-new-run-repo-repo-b");
    assert_eq!(
        state(handle, cx, |app| app.new_run_repo_for_probe()),
        Some(second.clone())
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_flow_options_for_probe()),
        vec!["build".to_owned(), "extra".to_owned()],
        "only the picked repository's flows are listed"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_selected_flow_for_probe()),
        Some("build".to_owned()),
        "the new repository's default is preselected"
    );
    assert!(
        cx.debug_bounds("flow-new-run-flow-review").is_none(),
        "the previous repository's flow option is gone"
    );
    assert!(
        cx.debug_bounds("flow-new-run-flow-build").is_some(),
        "the new repository's flow option is shown"
    );
    assert!(has_label(cx, "Flow build"));

    click(cx, "flow-new-run-flow-extra");
    assert_eq!(
        state(handle, cx, |app| app.new_run_selected_flow_for_probe()),
        Some("extra".to_owned())
    );
    click(cx, "flow-new-run-repo-repo-a");
    assert_eq!(
        state(handle, cx, |app| app.new_run_selected_flow_for_probe()),
        Some("implement".to_owned()),
        "returning to the first repository resets to its default, not the prior pick"
    );
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn a_repository_without_flows_refuses_create_and_guides_to_flow_creation(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("flow-empty");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo");
    fs::remove_file(warp_flow_core::layout::workflow_file(&repo)).expect("remove the only flow");
    let handle = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_new_run(cx);
    assert!(cx.debug_bounds("flow-new-run-flow").is_some());
    assert!(
        cx.debug_bounds("flow-new-run-flow-empty").is_some(),
        "the no-flow state is shown honestly"
    );
    assert!(
        cx.debug_bounds("flow-new-run-flow-callout").is_some(),
        "the collapsed page keeps the flow fix in reach"
    );
    assert!(
        cx.debug_bounds("flow-new-run-example-flow").is_some(),
        "the empty-flow state offers the one-click example flow"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_settings_summary_for_probe()).as_deref(),
        Some("Flow: no flow · Max effort: —"),
        "the summary says no flow is resolved"
    );
    assert!(
        cx.debug_bounds("flow-new-run-flow-implement").is_none(),
        "no flow option is fabricated"
    );
    assert!(
        state(handle, cx, |app| app.new_run_flow_options_for_probe()).is_empty(),
        "no flow is offered"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_selected_flow_for_probe()),
        None
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_effort_note_for_probe()),
        Some("Choose a flow to set its effort.".to_owned()),
        "Run Setting explains that an unpinned run has no flow to preview"
    );
    assert!(
        cx.debug_bounds("flow-new-run-run-setting-note").is_none(),
        "the Run Setting controls stay collapsed"
    );
    assert!(
        cx.debug_bounds("flow-new-run-effort-high").is_none(),
        "no Max effort option is offered without a flow"
    );
    click(cx, "flow-new-run-settings-change");
    assert!(
        cx.debug_bounds("flow-new-run-flow-label").is_some(),
        "Change opens the Flow and Run Setting controls"
    );
    assert!(
        cx.debug_bounds("flow-new-run-run-setting-note").is_some(),
        "the Run Setting note is shown once expanded"
    );
    assert!(
        cx.debug_bounds("flow-new-run-example-flow").is_some(),
        "the expanded empty-flow state keeps the example flow action"
    );
    let note = state(handle, cx, |app| app.new_run_flow_note_for_probe())
        .expect("the empty state message");
    assert!(note.contains("No flows"), "{note}");
    assert!(!note.contains("unpinned"), "{note}");

    click(cx, "flow-new-run-request");
    cx.simulate_input("No flow run");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Created without a flow.");
    settle(cx);
    assert!(
        !handle
            .read_with(cx, |app, cx| app.new_run_ready_for_probe(cx))
            .expect("the page is open"),
        "a prompt without a resolvable flow does not arm Create"
    );
    assert!(
        cx.debug_bounds("flow-new-run-flow-refusal").is_some(),
        "the page says why Create is off"
    );
    assert!(
        cx.debug_bounds("flow-new-run-create-flow").is_some(),
        "the page offers the primary Create a flow first action"
    );
    click(cx, "flow-new-run-create");
    settle(cx);
    for _ in 0..6 {
        settle(cx);
    }
    let issue = repo.join(".scratch/no-flow-run");
    assert!(
        !issue.exists(),
        "a disabled Create writes no issue folder and no unpinned run"
    );
    assert!(
        cx.debug_bounds("flow-new-run").is_some(),
        "the page stays open while Create is off"
    );

    // The primary action leaves the page for the repository's flow view,
    // where the manual default-menu route is one click away.
    click(cx, "flow-new-run-create-flow");
    settle(cx);
    assert!(cx.debug_bounds("flow-new-run").is_none());
    assert!(cx.debug_bounds("flow-repo-flows").is_some());
    assert!(
        cx.debug_bounds("flow-repo-create-default").is_some(),
        "the flow view offers Create from default menu without Warp Agent"
    );
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn broken_flows_are_not_offered_as_usable(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("flow-broken");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo");
    fs::write(
        warp_flow_core::layout::workflow_file(&repo),
        flow_toml("implement", 2).replace("depends_on = []", "depends_on = [\"missing\"]"),
    )
    .expect("break the legacy flow");
    seed_named_flow(&repo, "review", 3);
    let handle = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_new_run(cx);
    expand_settings(cx);
    assert_eq!(
        state(handle, cx, |app| app.new_run_flow_options_for_probe()),
        vec!["review".to_owned()],
        "the broken legacy flow is not offered"
    );
    assert!(cx.debug_bounds("flow-new-run-flow-review").is_some());
    assert!(
        cx.debug_bounds("flow-new-run-flow-implement").is_none(),
        "the broken flow has no option"
    );
    assert!(
        !has_label(cx, "Flow implement"),
        "a broken flow has no accessible flow option"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_selected_flow_for_probe()),
        None,
        "a broken default is not replaced by another flow"
    );
    let note = state(handle, cx, |app| app.new_run_flow_note_for_probe())
        .expect("the broken flow is reported");
    assert!(note.contains("implement"), "{note}");
    assert!(note.contains("missing"), "{note}");
    assert!(note.contains("Not offered"), "{note}");

    click(cx, "flow-new-run-flow-review");
    click(cx, "flow-new-run-request");
    cx.simulate_input("Pick the healthy flow");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("The broken legacy flow is not used.");
    settle(cx);
    click(cx, "flow-new-run-create");
    settle(cx);
    for _ in 0..6 {
        settle(cx);
    }
    let issue = repo.join(".scratch/pick-the-healthy-flow");
    let pinned = read_workflow(&warp_flow_core::layout::pinned_workflow(&issue));
    assert_eq!((pinned.name.as_str(), pinned.revision), ("review", 3));
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn an_unreadable_flow_set_shows_unavailable_and_refuses_create(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("flow-unavailable");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo");
    // The named flow reuses the legacy identity, so the engine refuses the set.
    seed_named_flow(&repo, "implement", 2);
    let handle = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_new_run(cx);
    assert!(cx.debug_bounds("flow-new-run-flow").is_some());
    assert!(
        cx.debug_bounds("flow-new-run-flow-unavailable").is_some(),
        "the unavailable state is shown honestly"
    );
    assert!(
        cx.debug_bounds("flow-new-run-flow-implement").is_none(),
        "no flow is fabricated from an unreadable set"
    );
    assert!(state(handle, cx, |app| app.new_run_flow_options_for_probe()).is_empty());
    assert_eq!(
        state(handle, cx, |app| app.new_run_selected_flow_for_probe()),
        None
    );
    let note = state(handle, cx, |app| app.new_run_flow_note_for_probe())
        .expect("the unavailable message");
    assert!(
        note.contains("duplicate flow name `implement`"),
        "the engine's problem is shown: {note}"
    );
    assert!(
        cx.debug_bounds("flow-new-run-flow-refusal").is_some(),
        "the page says why Create is off"
    );
    assert!(
        cx.debug_bounds("flow-new-run-open-flows").is_some(),
        "the page offers the Open flows action"
    );

    cx.simulate_input("Unavailable flow run");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Created without a selectable flow.");
    settle(cx);
    assert!(
        !handle
            .read_with(cx, |app, cx| app.new_run_ready_for_probe(cx))
            .expect("the page is open"),
        "an unreadable flow set does not arm Create"
    );
    click(cx, "flow-new-run-create");
    settle(cx);
    for _ in 0..6 {
        settle(cx);
    }
    let issue = repo.join(".scratch/unavailable-flow-run");
    assert!(
        !issue.exists(),
        "an unreadable flow set creates no unpinned run"
    );
    click(cx, "flow-new-run-open-flows");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-repo-flows").is_some(),
        "Open flows lands on the repository's flow view"
    );
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn multiple_named_flows_without_a_default_require_a_pick_before_create(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("flow-ambiguous");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo");
    fs::remove_file(warp_flow_core::layout::workflow_file(&repo)).expect("remove the legacy flow");
    seed_named_flow(&repo, "review", 2);
    seed_named_flow(&repo, "run", 2);
    let handle = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_new_run(cx);
    assert_eq!(
        state(handle, cx, |app| app.new_run_selected_flow_for_probe()),
        None,
        "multiple named flows without a legacy default preselect nothing"
    );
    assert!(
        cx.debug_bounds("flow-new-run-flow-required").is_some(),
        "the page says why Create is off until one flow is picked"
    );
    assert!(
        cx.debug_bounds("flow-new-run-flow-choose").is_some(),
        "the collapsed callout offers to open the Flow choice"
    );
    let note =
        state(handle, cx, |app| app.new_run_flow_note_for_probe()).expect("the ambiguous note");
    assert!(note.contains("No default flow"), "{note}");
    assert!(!note.contains("unpinned"), "{note}");

    click(cx, "flow-new-run-request");
    cx.simulate_input("Ambiguous flow run");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Pick a flow.");
    settle(cx);
    assert!(
        !handle
            .read_with(cx, |app, cx| app.new_run_ready_for_probe(cx))
            .expect("the page is open"),
        "no default and no pick means Create stays off"
    );
    click(cx, "flow-new-run-create");
    settle(cx);
    let issue = repo.join(".scratch/ambiguous-flow-run");
    assert!(
        !issue.exists(),
        "no unpinned issue folder is created without a resolved flow"
    );

    click(cx, "flow-new-run-flow-choose");
    click(cx, "flow-new-run-flow-review");
    assert!(
        handle
            .read_with(cx, |app, cx| app.new_run_ready_for_probe(cx))
            .expect("the page is open"),
        "picking a flow arms Create"
    );
    click(cx, "flow-new-run-create");
    settle(cx);
    for _ in 0..6 {
        settle(cx);
    }
    let pinned = read_workflow(&warp_flow_core::layout::pinned_workflow(&issue));
    assert_eq!((pinned.name.as_str(), pinned.revision), ("review", 2));
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn a_dirty_checkout_is_shown_on_the_new_run_page(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("new-run-dirty");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo");
    fs::write(repo.join("uncommitted.txt"), "not committed\n").expect("dirty the checkout");
    let handle = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_new_run(cx);
    assert!(
        cx.debug_bounds("flow-new-run-dirty").is_some(),
        "the page shows the uncommitted checkout state"
    );
    assert!(
        has_label(
            cx,
            "Uncommitted changes in this checkout: Start and Resume refuse a dirty tree outside \
             .scratch/ until they are committed or stashed."
        ),
        "the warning states the clean-tree rule"
    );
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn a_flow_that_disappears_before_create_reports_inline_and_leaves_nothing(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("flow-failure");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo");
    seed_named_flow(&repo, "review", 2);
    let handle = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_new_run(cx);
    expand_settings(cx);
    click(cx, "flow-new-run-flow-review");
    assert_eq!(
        state(handle, cx, |app| app.new_run_selected_flow_for_probe()),
        Some("review".to_owned())
    );
    click(cx, "flow-new-run-request");
    cx.simulate_input("Lose the review flow");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("The flow vanishes before Create.");
    settle(cx);
    fs::remove_file(warp_flow_core::layout::named_flow_file(&repo, "review"))
        .expect("remove the picked flow");

    click(cx, "flow-new-run-create");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-new-run").is_some(),
        "a refused pin leaves the page open"
    );
    assert!(
        cx.debug_bounds("flow-new-run-error").is_some(),
        "the engine's refusal is shown inline"
    );
    let error = state(handle, cx, |app| app.new_run_error_for_probe()).expect("the inline error");
    assert!(error.contains("review"), "{error}");
    assert!(error.contains("no flow named"), "{error}");
    assert!(
        !repo.join(".scratch").exists(),
        "a refused flow pin leaves no issue folder or .scratch debris"
    );
    assert_eq!(
        handle
            .read_with(cx, |app, cx| app.new_run_request_for_probe(cx))
            .expect("the page is open"),
        Some("Lose the review flow\nThe flow vanishes before Create.".to_owned()),
        "the request is preserved"
    );

    // Restoring the flow lets the same form create the pinned run.
    seed_named_flow(&repo, "review", 2);
    click(cx, "flow-new-run-create");
    settle(cx);
    for _ in 0..6 {
        settle(cx);
    }
    let issue = repo.join(".scratch/lose-the-review-flow");
    assert_eq!(
        read_workflow(&warp_flow_core::layout::pinned_workflow(&issue)).name,
        "review"
    );
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn run_setting_shows_the_flow_max_shifts_and_breakdown(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("run-setting");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    seed_effort_catalog();
    let repo = seed_repo(&home, "repo");
    seed_effort_flow(&repo, "implement", 3, "max");
    let handle = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_new_run(cx);
    assert_eq!(
        state(handle, cx, |app| app.new_run_settings_summary_for_probe()).as_deref(),
        Some("Flow: implement · Max effort: flow max"),
        "the collapsed summary names the flow max default"
    );
    assert!(
        cx.debug_bounds("flow-new-run-run-setting").is_none(),
        "the effort ladder is collapsed by default"
    );
    expand_settings(cx);
    for selector in [
        "flow-new-run-run-setting",
        "flow-new-run-run-setting-label",
        "flow-new-run-effort-options",
        "flow-new-run-effort-label",
        "flow-new-run-effort-low",
        "flow-new-run-effort-high",
        "flow-new-run-effort-max",
        "flow-new-run-effort-summary",
        "flow-new-run-effort-help",
        "flow-new-run-breakdown",
    ] {
        assert!(
            cx.debug_bounds(selector).is_some(),
            "the Run Setting shows {selector}"
        );
    }
    for label in [
        "Max effort low",
        "Max effort high",
        "Max effort max (flow max)",
        "Breakdown",
    ] {
        assert!(
            has_label(cx, label),
            "the control is named for assistive tech: {label}"
        );
    }
    assert_eq!(
        state(handle, cx, |app| app.new_run_effort_ladder_for_probe()),
        vec!["low".to_owned(), "high".to_owned(), "max".to_owned()]
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_effort_default_for_probe()),
        Some("max".to_owned()),
        "the control starts at the flow's own highest effort"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_effort_selected_for_probe()),
        Some("max".to_owned())
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_effort_summary_for_probe()).as_deref(),
        Some("At the flow max · no step effort changes")
    );
    let rows = state(handle, cx, |app| app.new_run_effort_rows_for_probe());
    assert_eq!(
        rows.iter().map(|row| row.step.as_str()).collect::<Vec<_>>(),
        vec!["analyze", "code", "review"],
        "the Breakdown lists only enabled harness steps"
    );
    assert!(
        rows.iter()
            .all(|row| !row.changed() && row.notes.is_empty()),
        "the flow default changes nothing"
    );
    assert!(
        !state(handle, cx, |app| {
            app.new_run_effort_breakdown_open_for_probe()
        }),
        "the Breakdown starts closed"
    );
    assert!(cx.debug_bounds("flow-new-run-breakdown-panel").is_none());

    click(cx, "flow-new-run-effort-high");
    assert_eq!(
        state(handle, cx, |app| app.new_run_effort_selected_for_probe()),
        Some("high".to_owned())
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_settings_summary_for_probe()).as_deref(),
        Some("Flow: implement · Max effort: high"),
        "the summary follows the picked tier"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_effort_summary_for_probe()).as_deref(),
        Some("1 tier below the flow max · 2 of 3 harness steps shift")
    );
    let rows = state(handle, cx, |app| app.new_run_effort_rows_for_probe());
    assert_eq!(
        (
            rows[0].flow_effort.as_deref(),
            rows[0].run_effort.as_deref()
        ),
        (Some("max"), Some("high")),
        "analyze steps down one tier"
    );
    assert!(rows[0].notes.is_empty());
    assert_eq!(
        (
            rows[1].flow_effort.as_deref(),
            rows[1].run_effort.as_deref()
        ),
        (Some("low"), Some("low")),
        "code is already at the bottom"
    );
    assert_eq!(rows[1].notes, vec![EffortNote::AtLowest]);
    assert_eq!(
        (
            rows[2].flow_effort.as_deref(),
            rows[2].run_effort.as_deref()
        ),
        (Some("high"), Some("low")),
        "review steps down one tier"
    );
    assert!(rows[2].notes.is_empty());
    assert!(rows[1].per_task && rows[2].per_task && !rows[0].per_task);

    click(cx, "flow-new-run-breakdown");
    assert!(
        state(handle, cx, |app| {
            app.new_run_effort_breakdown_open_for_probe()
        }),
        "the Breakdown opens on click"
    );
    for selector in [
        "flow-new-run-breakdown-panel",
        "flow-new-run-breakdown-head",
        "flow-new-run-breakdown-row-analyze",
        "flow-new-run-breakdown-flow-analyze",
        "flow-new-run-breakdown-run-analyze",
        "flow-new-run-breakdown-row-code",
        "flow-new-run-breakdown-note-code",
        "flow-new-run-breakdown-row-review",
        "flow-new-run-breakdown-footnote",
    ] {
        assert!(
            cx.debug_bounds(selector).is_some(),
            "the open Breakdown paints {selector}"
        );
    }
    assert_eq!(
        state(handle, cx, |app| {
            app.new_run_effort_not_listed_for_probe()
        })
        .and_then(|counts| counts.footnote())
        .as_deref(),
        Some("Not listed: 1 question."),
        "the footnote names the non-harness step"
    );
    click(cx, "flow-new-run-breakdown");
    assert!(
        !state(handle, cx, |app| {
            app.new_run_effort_breakdown_open_for_probe()
        }),
        "a second click closes the Breakdown"
    );
    assert!(cx.debug_bounds("flow-new-run-breakdown-panel").is_none());

    click(cx, "flow-new-run-effort-max");
    assert_eq!(
        state(handle, cx, |app| app.new_run_effort_selected_for_probe()),
        Some("max".to_owned()),
        "picking the flow's own max returns to following the flow"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_settings_summary_for_probe()).as_deref(),
        Some("Flow: implement · Max effort: flow max"),
        "the summary returns to the flow max"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_effort_summary_for_probe()).as_deref(),
        Some("At the flow max · no step effort changes")
    );
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn run_setting_choice_is_pinned_and_the_repository_flow_stays_as_declared(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("run-setting-pin");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    seed_effort_catalog();
    let repo = seed_repo(&home, "repo");
    seed_effort_flow(&repo, "implement", 3, "max");
    let flow_path = warp_flow_core::layout::workflow_file(&repo);
    let source_bytes = fs::read(&flow_path).expect("source flow bytes");
    let source = read_workflow(&flow_path);
    let handle = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_new_run(cx);
    expand_settings(cx);
    click(cx, "flow-new-run-effort-high");
    click(cx, "flow-new-run-request");
    cx.simulate_input("Shift the run effort");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Use one tier below the flow max.");
    settle(cx);
    click(cx, "flow-new-run-create");
    settle(cx);
    for _ in 0..6 {
        settle(cx);
    }

    let issue = repo.join(".scratch/shift-the-run-effort");
    let pinned = read_workflow(&warp_flow_core::layout::pinned_workflow(&issue));
    let efforts: Vec<Option<&str>> = pinned
        .steps
        .iter()
        .map(|step| step.effort.as_deref())
        .collect();
    assert_eq!(
        efforts,
        vec![Some("high"), Some("low"), Some("low"), None],
        "the pin carries the shifted efforts and leaves the question step alone"
    );
    assert_eq!(
        fs::read(&flow_path).expect("source flow bytes after create"),
        source_bytes,
        "Create never writes the repository's .flow/ file"
    );
    assert_eq!((pinned.name.as_str(), pinned.revision), ("implement", 3));

    open_new_run(cx);
    assert_eq!(
        state(handle, cx, |app| app.new_run_effort_selected_for_probe()),
        Some("max".to_owned()),
        "a reopened page follows the flow max again"
    );
    click(cx, "flow-new-run-request");
    cx.simulate_input("Keep the flow effort");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Leave the efforts as declared.");
    settle(cx);
    click(cx, "flow-new-run-create");
    settle(cx);
    for _ in 0..6 {
        settle(cx);
    }
    let second = repo.join(".scratch/keep-the-flow-effort");
    let pinned = read_workflow(&warp_flow_core::layout::pinned_workflow(&second));
    assert_eq!(
        pinned, source,
        "an untouched Run Setting pins the graph as declared"
    );
    assert_eq!(
        fs::read(&flow_path).expect("source flow bytes after second create"),
        source_bytes
    );
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn changing_the_flow_or_repository_resets_the_run_effort(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("run-setting-reset");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    seed_effort_catalog();
    let first = seed_repo(&home, "repo-a");
    seed_effort_flow(&first, "implement", 3, "max");
    fs::write(
        warp_flow_core::layout::named_flow_file(&first, "light"),
        effort_flow_toml("light", 1, "high"),
    )
    .expect("the light flow");
    let second = seed_repo(&home, "repo-b");
    seed_effort_flow(&second, "implement", 2, "high");
    let handle = open_app(cx, vec![first.clone(), second.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_new_run(cx);
    expand_settings(cx);
    assert_eq!(
        state(handle, cx, |app| app.new_run_effort_selected_for_probe()),
        Some("max".to_owned())
    );
    click(cx, "flow-new-run-effort-low");
    click(cx, "flow-new-run-breakdown");
    assert_eq!(
        state(handle, cx, |app| app.new_run_effort_selected_for_probe()),
        Some("low".to_owned())
    );
    assert!(state(handle, cx, |app| {
        app.new_run_effort_breakdown_open_for_probe()
    }));

    click(cx, "flow-new-run-flow-light");
    assert_eq!(
        state(handle, cx, |app| app.new_run_effort_default_for_probe()),
        Some("high".to_owned()),
        "the light flow's own max is high"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_effort_selected_for_probe()),
        Some("high".to_owned()),
        "another flow starts at its own max, not the previous pick"
    );
    assert!(
        !state(handle, cx, |app| {
            app.new_run_effort_breakdown_open_for_probe()
        }),
        "changing the flow closes the Breakdown"
    );
    assert!(cx.debug_bounds("flow-new-run-breakdown-panel").is_none());

    click(cx, "flow-new-run-effort-low");
    click(cx, "flow-new-run-breakdown");
    assert_eq!(
        state(handle, cx, |app| app.new_run_effort_selected_for_probe()),
        Some("low".to_owned())
    );
    click(cx, "flow-new-run-repo-repo-b");
    assert_eq!(
        state(handle, cx, |app| app.new_run_repo_for_probe()),
        Some(second.clone())
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_effort_default_for_probe()),
        Some("high".to_owned())
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_effort_selected_for_probe()),
        Some("high".to_owned()),
        "another repository starts at its flow's max, not the previous pick"
    );
    assert!(
        !state(handle, cx, |app| {
            app.new_run_effort_breakdown_open_for_probe()
        }),
        "changing the repository closes the Breakdown"
    );
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn run_setting_explains_a_flow_with_no_explicit_effort(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("run-setting-no-effort");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo");
    fs::write(
        warp_flow_core::layout::workflow_file(&repo),
        "schema = 3\nname = \"implement\"\nrevision = 1\n\n\
         [[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\
         harness = \"opencode-v2\"\nmodel = \"m/a\"\n",
    )
    .expect("a flow with no explicit effort");
    let handle = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_new_run(cx);
    assert_eq!(
        state(handle, cx, |app| app.new_run_settings_summary_for_probe()).as_deref(),
        Some("Flow: implement · Max effort: model default"),
        "the summary names the model default"
    );
    expand_settings(cx);
    assert_eq!(
        state(handle, cx, |app| app.new_run_effort_note_for_probe()),
        Some("This flow leaves every effort to the model default.".to_owned()),
        "Run Setting says there is nothing to adjust"
    );
    assert!(cx.debug_bounds("flow-new-run-run-setting-note").is_some());
    assert!(cx.debug_bounds("flow-new-run-effort-low").is_none());
    assert!(state(handle, cx, |app| { app.new_run_effort_plan_for_probe() }).is_none());
    cleanup(&home);
}

// ---- onboarding: request first, title/slug, example flow and help ----------

#[gpui_kit::gpui::test]
fn new_run_help_and_the_first_run_checklist_track_the_real_form(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("onboarding-help");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo");
    let handle = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_new_run(cx);
    assert!(cx.debug_bounds("flow-new-run-help").is_some());
    assert!(cx.debug_bounds("flow-new-run-help-step-request").is_some());
    assert!(cx.debug_bounds("flow-new-run-help-step-plan").is_some());
    assert!(cx.debug_bounds("flow-new-run-help-step-code").is_some());
    assert!(cx.debug_bounds("flow-new-run-help-step-merge").is_some());
    assert!(has_label(cx, "How runs work"));
    for step in [
        "1 · Request",
        "2 · Plan & approve",
        "3 · Code, gates & review",
        "4 · Merge, summary & approve",
    ] {
        assert!(has_label(cx, step), "the help panel names {step}");
    }
    assert!(has_label(
        cx,
        "How runs work steps: request, plan and approve, code and gates and review, merge and \
         summary and approve."
    ));

    // The checklist is live form state, not a fixture: the repository is
    // configured and the default flow resolves, the request is still missing.
    assert!(cx.debug_bounds("flow-new-run-checklist").is_some());
    assert!(has_label(cx, "First run checklist"));
    assert!(has_label(cx, "✓ Repository chosen"));
    assert!(has_label(cx, "○ Describe the request or attach a file"));
    assert!(has_label(cx, "✓ A flow is ready to pin"));
    assert!(has_label(cx, "○ Press Create run, then Start in Triage"));

    // Typing the request completes the checklist, so the empty-state card
    // leaves while the explainer stays.
    cx.simulate_input("First run from the checklist");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-new-run-checklist").is_none(),
        "the checklist leaves once the form is ready to create"
    );
    assert!(
        cx.debug_bounds("flow-new-run-help").is_some(),
        "the help panel stays beside the form"
    );
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn new_run_title_and_slug_are_seeded_editable_and_honoured(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("title-slug");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo");
    let handle = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_new_run(cx);
    assert_eq!(
        state_cx(handle, cx, |app, cx| app.new_run_title_for_probe(cx)),
        Some(String::new()),
        "the title field starts unseeded with no request or source"
    );
    assert_eq!(
        state_cx(handle, cx, |app, cx| app.new_run_slug_field_for_probe(cx)),
        Some(String::new()),
        "the slug field starts unseeded with no request or source"
    );

    // The optional title alone is not a request: Create stays off.
    replace_field(cx, "flow-new-run-title-field", "Typed before the request");
    assert!(
        !handle
            .read_with(cx, |app, cx| app.new_run_ready_for_probe(cx))
            .expect("the page is open"),
        "a title without a request or source does not arm Create"
    );
    replace_field(cx, "flow-new-run-title-field", "");
    assert!(
        handle
            .read_with(cx, |app, cx| app.new_run_title_for_probe(cx))
            .expect("the page is open")
            .is_some_and(|value| value.is_empty()),
        "the title field is cleared before the request is typed"
    );
    // The title field was edited, so it no longer re-seeds from the request.
    // Reopen the page for the untouched seeding test below.
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(cx.debug_bounds("flow-new-run").is_none());
    open_new_run(cx);

    // A request seeds both fields from its first line.
    cx.simulate_input("Ship the onboarding flow");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Explain the first run.");
    settle(cx);
    assert_eq!(
        state_cx(handle, cx, |app, cx| app.new_run_title_for_probe(cx)),
        Some("Ship the onboarding flow".to_owned()),
        "the title field is seeded from the request's first line"
    );
    assert_eq!(
        state_cx(handle, cx, |app, cx| app.new_run_slug_field_for_probe(cx)),
        Some("ship-the-onboarding-flow".to_owned()),
        "the slug field is seeded from the derived title"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_folder_for_probe()),
        Some(".scratch/ship-the-onboarding-flow".to_owned())
    );
    assert_eq!(
        state_cx(handle, cx, |app, cx| app
            .new_run_resolved_title_for_probe(cx)),
        Some("Ship the onboarding flow".to_owned())
    );

    // Editing the title re-seeds the untouched slug from the new title.
    replace_field(cx, "flow-new-run-title-field", "Custom onboarding title");
    assert_eq!(
        state_cx(handle, cx, |app, cx| app.new_run_title_for_probe(cx)),
        Some("Custom onboarding title".to_owned())
    );
    assert_eq!(
        state_cx(handle, cx, |app, cx| app.new_run_slug_field_for_probe(cx)),
        Some("custom-onboarding-title".to_owned()),
        "an untouched slug follows the title"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_folder_for_probe()),
        Some(".scratch/custom-onboarding-title".to_owned())
    );

    // Editing the slug keeps it even though it has spaces/capitals; the
    // preview shows the sanitized folder Create will use.
    replace_field(cx, "flow-new-run-slug-field", "My Special Slug");
    assert_eq!(
        state_cx(handle, cx, |app, cx| app.new_run_slug_field_for_probe(cx)),
        Some("My Special Slug".to_owned())
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_folder_for_probe()),
        Some(".scratch/my-special-slug".to_owned())
    );

    click(cx, "flow-new-run-create");
    settle(cx);
    for _ in 0..6 {
        settle(cx);
    }
    assert!(cx.debug_bounds("flow-new-run").is_none());
    let issue = repo.join(".scratch/my-special-slug");
    assert_eq!(
        fs::read_to_string(issue.join("spec.md")).expect("spec.md"),
        "---\ntitle: Custom onboarding title\n---\n# Custom onboarding title\n\n\
         Ship the onboarding flow\nExplain the first run.\n"
    );
    assert_eq!(
        read_workflow(&warp_flow_core::layout::pinned_workflow(&issue)).name,
        "implement",
        "the default flow is still pinned with a custom name"
    );

    // The same typed slug twice lands beside the first, never over it.
    open_new_run(cx);
    cx.simulate_input("Second run with the same slug");
    settle(cx);
    replace_field(cx, "flow-new-run-title-field", "Custom onboarding title");
    replace_field(cx, "flow-new-run-slug-field", "My Special Slug");
    assert_eq!(
        state(handle, cx, |app| app.new_run_folder_for_probe()),
        Some(".scratch/my-special-slug-2".to_owned()),
        "a taken slug gets the next unique folder before Create"
    );
    click(cx, "flow-new-run-create");
    settle(cx);
    for _ in 0..6 {
        settle(cx);
    }
    assert!(
        repo.join(".scratch/my-special-slug-2/spec.md").is_file(),
        "the second run is unique under .scratch/"
    );
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn new_run_title_and_slug_fall_back_when_blank_or_unsafe(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("title-slug-fallback");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo");
    let handle = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_new_run(cx);
    cx.simulate_input("Fallback naming run");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Keep the derived folder and title.");
    settle(cx);
    replace_field(cx, "flow-new-run-title-field", "");
    replace_field(cx, "flow-new-run-slug-field", "");
    assert_eq!(
        state_cx(handle, cx, |app, cx| app
            .new_run_resolved_title_for_probe(cx)),
        Some("Fallback naming run".to_owned()),
        "a blank title falls back to the request"
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_folder_for_probe()),
        Some(".scratch/fallback-naming-run".to_owned()),
        "a blank slug falls back to the derived slug"
    );
    click(cx, "flow-new-run-create");
    settle(cx);
    for _ in 0..6 {
        settle(cx);
    }
    assert_eq!(
        fs::read_to_string(repo.join(".scratch/fallback-naming-run/spec.md")).expect("spec.md"),
        "---\ntitle: Fallback naming run\n---\n# Fallback naming run\n\n\
         Keep the derived folder and title.\n"
    );

    // A path-like slug cannot escape `.scratch/`; it falls back to the title's
    // slug and writes only the safe folder.
    open_new_run(cx);
    cx.simulate_input("Escape attempt");
    settle(cx);
    replace_field(cx, "flow-new-run-title-field", "Only the title");
    replace_field(cx, "flow-new-run-slug-field", "../../outside");
    assert_eq!(
        state(handle, cx, |app| app.new_run_folder_for_probe()),
        Some(".scratch/only-the-title".to_owned()),
        "an unsafe slug falls back to the effective title's slug"
    );
    click(cx, "flow-new-run-create");
    settle(cx);
    for _ in 0..6 {
        settle(cx);
    }
    assert!(repo.join(".scratch/only-the-title/spec.md").is_file());
    assert!(
        !repo.join("outside").exists(),
        "nothing is written outside .scratch/"
    );
    assert_eq!(
        fs::read_to_string(repo.join(".scratch/only-the-title/spec.md")).expect("spec.md"),
        "---\ntitle: Only the title\n---\n# Only the title\n\nEscape attempt\n"
    );

    // A title with only punctuation also falls back, as does a punctuation
    // slug beside a blank title.
    open_new_run(cx);
    cx.simulate_input("Punctuation fallback");
    settle(cx);
    replace_field(cx, "flow-new-run-title-field", "!!!");
    replace_field(cx, "flow-new-run-slug-field", "!!!");
    assert_eq!(
        state_cx(handle, cx, |app, cx| app
            .new_run_resolved_title_for_probe(cx)),
        Some("Punctuation fallback".to_owned())
    );
    assert_eq!(
        state(handle, cx, |app| app.new_run_folder_for_probe()),
        Some(".scratch/punctuation-fallback".to_owned())
    );
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn flowless_new_run_opens_the_example_flow_editor_in_one_click(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let scratch = scratch_home("empty-example");
    let home = scratch.clone();
    fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: this probe binary holds HOME_LOCK for its scenario; first-save
    // materialization (not exercised here) would stay in the scratch home.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
        std::env::set_var("DSH_HOME", home.join(".dsh"));
    }
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo-empty");
    fs::remove_file(warp_flow_core::layout::workflow_file(&repo)).expect("remove the only flow");
    let handle = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_new_run(cx);
    assert!(
        cx.debug_bounds("flow-new-run-example-flow").is_some(),
        "a flowless repository offers the one-click example flow"
    );
    assert!(
        cx.debug_bounds("flow-new-run-create-flow").is_some(),
        "the existing Create a flow first path stays"
    );
    assert!(
        !state_cx(handle, cx, |app, cx| app.new_run_ready_for_probe(cx)),
        "the no-flow guard still keeps Create off"
    );

    click(cx, "flow-new-run-example-flow");
    for _ in 0..6 {
        settle(cx);
    }
    assert!(
        cx.debug_bounds("flow-new-run").is_none(),
        "the example flow action leaves the New run page"
    );
    assert!(
        cx.debug_bounds("flow-workflow").is_some(),
        "it lands on the flow-scoped editor"
    );
    assert!(cx.debug_bounds("flow-workflow-page-bar").is_some());
    assert!(cx.debug_bounds("flow-workflow-page-save").is_some());
    let graph = handle
        .read_with(cx, |app, cx| {
            app.screens_for_probe()
                .workflow_for_probe()
                .read(cx)
                .graph_for_probe()
                .cloned()
        })
        .expect("the window is open")
        .expect("the default menu is loaded");
    assert_eq!(
        graph.steps.len(),
        15,
        "the manual first-flow editor carries the shipped example menu"
    );
    assert!(
        graph.steps.iter().all(|step| !step.enabled),
        "the shipped menu starts with its steps disabled until edited"
    );
    cleanup(&home);
}

#[gpui_kit::gpui::test]
fn run_setting_names_a_model_missing_from_the_catalog(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("run-setting-no-catalog");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo");
    seed_effort_flow(&repo, "implement", 1, "max");
    let handle = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_new_run(cx);
    assert_eq!(
        state(handle, cx, |app| app.new_run_settings_summary_for_probe()).as_deref(),
        Some("Flow: implement · Max effort: unavailable"),
        "the summary names an unavailable effort"
    );
    expand_settings(cx);
    let note = state(handle, cx, |app| app.new_run_effort_note_for_probe())
        .expect("the unavailable message");
    assert!(note.contains("no model `m/a`"), "{note}");
    assert!(note.contains("opencode-v2"), "{note}");
    assert!(cx.debug_bounds("flow-new-run-run-setting-note").is_some());
    assert!(cx.debug_bounds("flow-new-run-effort-low").is_none());
    assert!(state(handle, cx, |app| { app.new_run_effort_plan_for_probe() }).is_none());
    cleanup(&home);
}
