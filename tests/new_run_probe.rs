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

/// A throwaway git repository with real repository documents (root README.md
/// and docs/**/*.md) and the workflow folder a run needs, but no issue folder:
/// the page is the only way a run appears.
fn seed_repo(home: &Path, name: &str) -> PathBuf {
    let repo = home.join(name);
    fs::create_dir_all(&repo).expect("repository folder");
    git(&repo, &["init", "--initial-branch=main", "--quiet"]);
    git(&repo, &["config", "user.email", "probe@example.com"]);
    git(&repo, &["config", "user.name", "UI Probe"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    fs::write(
        repo.join("README.md"),
        "# Probe repo\n\nA probe repository for the new run page.\n",
    )
    .expect("readme");
    fs::create_dir_all(repo.join("docs/nested")).expect("docs folders");
    fs::write(
        repo.join("docs/guide.md"),
        "# User guide\n\nHow to use it.\n\n- [ ] unchecked step\n- [x] checked step\n",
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
    cx.open_window(size(px(1500.), px(960.)), |window, cx| {
        FlowApp::new(Launch { repos }, window, cx)
    })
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
        "flow-new-run-context",
        "flow-new-run-attach",
        "flow-new-run-document",
        "flow-new-run-triage-note",
        "flow-new-run-branch",
        "flow-new-run-folder",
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
    assert_eq!(
        state(handle, cx, |app| app.new_run_repo_for_probe()),
        Some(repo.clone()),
        "the page defaults to the first configured repository"
    );
    assert_eq!(
        history_len(handle, cx),
        1,
        "opening the page pushes the view it replaced"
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
        "# Probe the new run form\n\nCreate a run from the screen.\n"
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

    click(cx, "flow-new-run-create");
    settle(cx);
    for _ in 0..6 {
        settle(cx);
    }
    assert!(cx.debug_bounds("flow-new-run").is_none());

    let issue = repo.join(".scratch/user-guide");
    assert_eq!(
        fs::read_to_string(issue.join("spec.md")).expect("spec.md"),
        "# User guide\n\nThis run was created from the selected source: `docs/guide.md`.\n\n## Attachments\n\n- [attachments/guide.md](attachments/guide.md) — text/plain\n"
    );
    assert_eq!(
        fs::read(issue.join("attachments/guide.md")).expect("copied document"),
        fs::read(repo.join("docs/guide.md")).expect("real document"),
        "the actual repository document is copied into attachments"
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
        "# Probe the attached request\n\nCreate a run with attachments.\n\n## Attachments\n\n![](attachments/shot.png)\n- [attachments/notes.txt](attachments/notes.txt) — text/plain\n"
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
    click(cx, "flow-new-run-create");
    settle(cx);

    assert!(
        first
            .join(".scratch/a-run-for-the-second-repository/spec.md")
            .is_file(),
        "the picked repository receives the issue folder"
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
        "# Fix the nested checkout\n\nWrite the issue at the git root.\n"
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
