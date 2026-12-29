//! Headless probe for the Documents screen: the real issue-folder documents,
//! their approved order and labels, the reader/editor split, atomic saves,
//! drafts, engine ownership, reveal and history/scroll restoration.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use gpui::prelude::*;
use gpui::{
    Bounds, Entity, IntoElement, Modifiers, Pixels, Point, Render, Role, ScrollDelta, ScrollEvent,
    ScrollSource, SharedString, TestAppContext, VisualTestContext, Window, WindowHandle, div, px,
    size,
};
use gpui_kit::test::TestQueryExt as _;
use warp_flow::app::Launch;
use warp_flow::host::Host;
use warp_flow::store;
use warp_flow::theme;
use warp_flow::ui::screens::{DocumentsScreen, ScreenRun};
use warp_flow::ui::window::FlowApp;
use warpui_kit_markdown::LiveEditorState;

static HOME_LOCK: Mutex<()> = Mutex::new(());

fn hold_home() -> MutexGuard<'static, ()> {
    HOME_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn scratch_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!(
        "warpflow-documents-probe-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: the probe holds HOME_LOCK for its whole scenario.
    unsafe { std::env::set_var("HOME", &home) };
    home
}

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("document folder");
    }
    std::fs::write(path, text).expect("document file");
}

/// A committed throwaway repository with one issue folder holding every real
/// document kind, plus a workflow file and an attachment that must stay out of
/// the Documents list.
fn seed_repo(home: &Path) -> (PathBuf, PathBuf) {
    let repo = home.join("repo-a");
    let issue = repo.join(".scratch/demo");
    std::fs::create_dir_all(issue.join("issues")).expect("issue folder");
    std::fs::create_dir_all(issue.join("questions")).expect("questions folder");
    std::fs::create_dir_all(issue.join("sessions")).expect("sessions folder");
    std::fs::create_dir_all(issue.join("repairs")).expect("repairs folder");
    std::fs::create_dir_all(issue.join("attachments")).expect("attachments folder");
    let mut spec = String::from(
        "---\nstatus: ready-for-agent\n---\n\n# A demoted title\n\n\
         The body a person edits.\n\n",
    );
    for line in 1..=100 {
        spec.push_str(&format!("Line {line:03} of the spec body.\n\n"));
    }
    write(&issue.join("spec.md"), &spec);
    write(
        &issue.join("tasks.md"),
        "# Tasks\n\n- [ ] 01 Demo\n- [x] 00 Foundation\n",
    );
    write(
        &issue.join("issues/01-task.md"),
        "# 01: The task\n\n- [ ] a task checkbox\n\n**What to build:** a thing.\n\
         **Blocked by:** None\n**Status:** ready-for-agent\n**Category:** feature\n",
    );
    write(
        &issue.join("other-notes.md"),
        "# Notes\n\nA produced file this build does not know by name.\n",
    );
    write(
        &issue.join("review-01.md"),
        "---\nverdict: changes\n---\n\n# Review\n\nThe branch leaves the retry unguarded.\n",
    );
    write(
        &issue.join("summary.md"),
        "# Summary: demo\n\nThe run landed one task.\n",
    );
    write(
        &issue.join("run.md"),
        "---\nissue: demo\nworkflow: implement\nrevision: 1\nstep: analyze\n\
         status: paused\nstarted: 2026-11-21 11:00\nupdated: 2026-11-21 12:00\n---\n\n\
         # Run: implement\n\n## Log\n\n| Step | Task | Attempt | Outcome | At |\n\
         | --- | --- | --- | --- | --- |\n| analyze | - | 1 | done | 2026-11-21 12:00 |\n",
    );
    write(
        &issue.join("questions/01.md"),
        "---\nkind: approve\nstate: open\n---\n\n# Question 01: may I?\n",
    );
    write(
        &issue.join("sessions/analyze.md"),
        "---\nsession: session-1\nharness: dsh\nstep: analyze\nattempt: 1\nstatus: done\n\
         updated: 2026-11-22T10:00:00Z\n---\n# Session: analyze\n\n\
         **Warning:** the working tree outside `.scratch/` is dirty.\n",
    );
    write(
        &issue.join("repairs/01.md"),
        "---\nstep: analyze\nattempt: 1\nof: 3\noutcome: blocked\n\
         at: 2026-11-22T10:01:00Z\n---\n# Repair 01: analyze (attempt 1 of 3)\n\n\
         the harness reported an error: rate limited\n",
    );
    write(
        &issue.join("workflow.toml"),
        "schema = 3\nname = \"implement\"\nrevision = 1\n\n[[step]]\nid = \"analyze\"\n\
         kind = \"harness\"\nskill = \"analyze\"\n",
    );
    write(
        &issue.join("attachments/input.md"),
        "# Input\n\nAn attachment, not a document.\n",
    );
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
    (repo, issue)
}

/// The window root: a screen is a child entity, not a window.
struct ScreenHost(Entity<DocumentsScreen>);

impl Render for ScreenHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut gpui::Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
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
        source: ScrollSource::Pointer,
        touch_phase: gpui::TouchPhase::Moved,
    });
    settle(cx);
}

/// The run as the board would see it.
fn screen_run(repo: &Path, driving: bool) -> ScreenRun {
    screen_run_named(repo, "demo", driving)
}

fn screen_run_named(repo: &Path, id: &str, driving: bool) -> ScreenRun {
    let snapshot = store::scan(&[repo.to_path_buf()]);
    let run = snapshot
        .runs()
        .find(|run| run.key.id == id)
        .unwrap_or_else(|| panic!("the seeded run {id} is scanned"))
        .clone();
    ScreenRun {
        run: Arc::new(run),
        repo: repo.to_path_buf(),
        driving,
        read_only: false,
    }
}

fn open_screen(
    cx: &mut TestAppContext,
    host: Arc<Host>,
    run: ScreenRun,
) -> WindowHandle<ScreenHost> {
    cx.open_window(size(px(1200.), px(860.)), |_window, cx| {
        let screen = cx.new(|cx| DocumentsScreen::new(Arc::clone(&host), cx));
        screen.update(cx, |screen, cx| screen.show(run.clone(), cx));
        ScreenHost(screen)
    })
}

fn active_editor(
    handle: WindowHandle<ScreenHost>,
    cx: &mut VisualTestContext,
) -> Entity<LiveEditorState> {
    handle
        .read_with(cx, |host, cx| host.0.read(cx).editor_for_probe())
        .expect("the window is open")
        .expect("the active document has an editor")
}

fn set_editor(
    editor: &Entity<LiveEditorState>,
    text: impl Into<String>,
    cx: &mut VisualTestContext,
) {
    let text = SharedString::from(text.into());
    cx.update(|window, cx| {
        editor.update(cx, |state, cx| {
            state.set_value(text, window, cx);
        });
    });
    settle(cx);
}

fn active_document(handle: WindowHandle<ScreenHost>, cx: &mut VisualTestContext) -> Option<String> {
    handle
        .read_with(cx, |host, cx| host.0.read(cx).active_document_for_probe())
        .expect("the window is open")
}

fn row_labels(cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|window, _| {
        window
            .find_all_by_role(Role::Tab)
            .into_iter()
            .filter_map(|element| element.label().map(str::to_owned))
            .collect()
    })
}

fn flow_state<T>(
    handle: WindowHandle<FlowApp>,
    cx: &mut VisualTestContext,
    read: impl FnOnce(&FlowApp, &gpui::App) -> T,
) -> T {
    handle
        .read_with(cx, |app, cx| read(app, cx))
        .expect("the window is open")
}

fn flow_active_document(
    handle: WindowHandle<FlowApp>,
    cx: &mut VisualTestContext,
) -> Option<String> {
    flow_state(handle, cx, |app, cx| {
        app.screens_for_probe()
            .documents_for_probe()
            .read(cx)
            .active_document_for_probe()
    })
}

fn flow_documents_scroll(
    handle: WindowHandle<FlowApp>,
    cx: &mut VisualTestContext,
) -> Point<Pixels> {
    flow_state(handle, cx, |app, cx| {
        app.screens_for_probe()
            .documents_for_probe()
            .read(cx)
            .scroll_for_probe()
            .0
    })
}

fn history_len(handle: WindowHandle<FlowApp>, cx: &mut VisualTestContext) -> usize {
    flow_state(handle, cx, |app, _| app.history_len_for_probe())
}

const EXPECTED_DOCUMENTS: [&str; 10] = [
    "spec.md",
    "tasks.md",
    "issues/01-task.md",
    "other-notes.md",
    "review-01.md",
    "summary.md",
    "run.md",
    "questions/01.md",
    "sessions/analyze.md",
    "repairs/01.md",
];

#[gpui_kit::gpui::test]
fn the_documents_load_render_edit_and_save(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("main");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, issue) = seed_repo(&home);
    let run = screen_run(&repo, false);

    let host = Arc::new(Host::new());
    let handle = open_screen(cx, Arc::clone(&host), run.clone());
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // Real issue-folder documents only, in the approved order.
    let documents = handle
        .read_with(cx, |host, cx| host.0.read(cx).documents_for_probe())
        .expect("the window is open");
    assert_eq!(
        documents, EXPECTED_DOCUMENTS,
        "the list is the real folder in the approved order, without workflow.toml or attachments/"
    );
    assert!(cx.debug_bounds("flow-document-tab-0").is_some());
    assert!(cx.debug_bounds("flow-document-tab-9").is_some());
    assert!(cx.debug_bounds("flow-document-tab-10").is_none());

    // Rows show relative paths; the open question carries its state tag.
    let labels = row_labels(cx);
    assert_eq!(labels.len(), EXPECTED_DOCUMENTS.len());
    for (label, relative) in labels.iter().zip(EXPECTED_DOCUMENTS) {
        assert!(
            label.starts_with(&format!("{relative}: ")),
            "the row label shows the relative path: {label:?}"
        );
    }
    assert!(
        labels[7].contains("(open)"),
        "the open question says its state: {:?}",
        labels[7]
    );
    assert!(
        cx.debug_bounds("flow-document-state-7").is_some(),
        "the open question draws its state tag"
    );
    assert!(
        cx.update(|window, _| window.try_find_by_label("10 documents").is_some()),
        "the header count is the real count"
    );

    // The reader is the default: read-only markdown, with an Edit affordance
    // for a person's file while the engine is idle.
    let editor = active_editor(handle, cx);
    let (loaded, read_only) = editor.read_with(cx, |state, _| {
        (state.value().to_string(), state.read_only())
    });
    assert!(
        loaded.starts_with("---"),
        "front matter is kept: {loaded:?}"
    );
    assert!(
        loaded.contains("The body a person edits."),
        "the spec is in the reader: {loaded:?}"
    );
    assert!(read_only, "the reader starts read-only");
    assert!(
        bounds(cx, "flow-documents-measure").size.height > px(10.),
        "the family markdown renderer draws the read-only document"
    );
    assert!(cx.debug_bounds("flow-documents-edit").is_some());
    assert!(cx.debug_bounds("flow-documents-read-only").is_none());
    assert!(cx.debug_bounds("flow-documents-save").is_none());

    // Edit opens the live editor, and typing makes the document dirty.
    click(cx, "flow-documents-edit");
    let editor = active_editor(handle, cx);
    assert!(
        !editor.read_with(cx, |state, _| state.read_only()),
        "Edit opens the writable live editor"
    );
    let spec_path = issue.join("spec.md");
    let original = std::fs::read_to_string(&spec_path).expect("spec.md");
    let edited = format!("{original}\nAppended by a person.\n");
    set_editor(&editor, edited.clone(), cx);
    assert!(cx.debug_bounds("flow-documents-dirty").is_some());
    assert!(cx.debug_bounds("flow-documents-save").is_some());
    assert!(
        cx.debug_bounds("flow-documents-cancel").is_some(),
        "Cancel is offered while editing"
    );

    // Save writes the whole file back atomically and clears the dirty state.
    click(cx, "flow-documents-save");
    let written = std::fs::read_to_string(&spec_path).expect("spec.md after save");
    assert_eq!(written, edited, "the saved text is exactly the buffer");
    assert!(
        !issue.join(".spec.md.tmp-warp-flow").exists(),
        "Save replaces the target through a temp file and rename, leaving no temp behind"
    );
    assert!(cx.debug_bounds("flow-documents-status").is_some());
    assert!(
        cx.debug_bounds("flow-documents-dirty").is_none(),
        "a saved document is clean again"
    );

    // Cancel leaves edit mode without writing and restores the disk text.
    let editor = active_editor(handle, cx);
    set_editor(&editor, format!("{written}\nDiscarded by Cancel.\n"), cx);
    assert!(cx.debug_bounds("flow-documents-dirty").is_some());
    click(cx, "flow-documents-cancel");
    assert_eq!(
        std::fs::read_to_string(&spec_path).expect("spec.md after cancel"),
        written,
        "Cancel never writes"
    );
    assert!(cx.debug_bounds("flow-documents-dirty").is_none());
    assert!(cx.debug_bounds("flow-documents-edit").is_some());
    let editor = active_editor(handle, cx);
    assert!(editor.read_with(cx, |state, _| state.read_only()));
    assert_eq!(
        editor.read_with(cx, |state, _| state.value().to_string()),
        written,
        "Cancel returns the reader to the file on disk"
    );

    // An engine-owned document is always read-only, with the existing lock note.
    click(cx, "flow-document-tab-6");
    assert_eq!(
        active_document(handle, cx).as_deref(),
        Some("run.md"),
        "selecting a document opens its real path"
    );
    assert!(cx.debug_bounds("flow-documents-lock").is_some());
    assert!(cx.debug_bounds("flow-documents-read-only").is_some());
    assert!(cx.debug_bounds("flow-documents-edit").is_none());
    assert!(cx.debug_bounds("flow-documents-save").is_none());
    let editor = active_editor(handle, cx);
    assert!(editor.read_with(cx, |state, _| state.read_only()));
    assert!(
        editor
            .read_with(cx, |state, _| state.value().to_string())
            .contains("issue: demo")
    );

    // Task lists and task files render as markdown through the family renderer.
    click(cx, "flow-document-tab-1");
    let editor = active_editor(handle, cx);
    assert!(editor.read_with(cx, |state, _| state.read_only()));
    let tasks = editor.read_with(cx, |state, _| state.value().to_string());
    assert!(
        tasks.contains("- [ ] 01 Demo") && tasks.contains("- [x] 00 Foundation"),
        "the task checkboxes reach the renderer: {tasks:?}"
    );
    let measure = bounds(cx, "flow-documents-measure");
    assert!(
        measure.size.height > px(10.),
        "the rendered document has height: {:?}",
        measure.size
    );

    // A control that names a file lands on that file, not on the first row.
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.reveal(issue.join("repairs/01.md"), cx);
            });
        })
        .expect("the window is open");
    settle(cx);
    assert_eq!(
        active_document(handle, cx).as_deref(),
        Some("repairs/01.md"),
        "reveal opens the repair the failed attempt names"
    );

    // A reveal naming a missing path falls back to the first real document.
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.reveal(issue.join("missing.md"), cx);
            });
        })
        .expect("the window is open");
    settle(cx);
    assert_eq!(
        active_document(handle, cx).as_deref(),
        Some("spec.md"),
        "an invalid selection falls back to the first document"
    );

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn a_request_that_lands_before_the_read_completes_selects_its_document(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("still-loading");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, issue) = seed_repo(&home);
    let run = screen_run(&repo, false);

    let host = Arc::new(Host::new());
    let handle = open_screen(cx, Arc::clone(&host), run);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();

    // The request arrives while the folder read is still in flight.
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.reveal(issue.join("repairs/01.md"), cx);
            });
        })
        .expect("the window is open");
    settle(cx);
    assert_eq!(
        active_document(handle, cx).as_deref(),
        Some("repairs/01.md"),
        "the pending reveal lands when the read completes"
    );

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn a_draft_survives_switching_documents_and_cancel_discards_it(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("draft");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, issue) = seed_repo(&home);
    let run = screen_run(&repo, false);

    let host = Arc::new(Host::new());
    let handle = open_screen(cx, Arc::clone(&host), run);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let spec_path = issue.join("spec.md");
    let original = std::fs::read_to_string(&spec_path).expect("spec.md");
    click(cx, "flow-documents-edit");
    let editor = active_editor(handle, cx);
    set_editor(
        &editor,
        format!("{original}\nDraft kept across a switch.\n"),
        cx,
    );
    assert!(cx.debug_bounds("flow-documents-dirty").is_some());

    // Switching documents keeps the unsaved draft and marks its row.
    click(cx, "flow-document-tab-1");
    assert_eq!(active_document(handle, cx).as_deref(), Some("tasks.md"));
    assert!(
        cx.debug_bounds("flow-document-draft-0").is_some(),
        "the unsaved spec row keeps its draft mark"
    );
    assert!(
        cx.debug_bounds("flow-documents-dirty").is_none(),
        "the clean tasks document is not marked dirty"
    );
    assert_eq!(
        std::fs::read_to_string(&spec_path).expect("spec.md"),
        original,
        "switching documents never writes"
    );

    // Coming back shows the draft and lets it be saved or cancelled.
    click(cx, "flow-document-tab-0");
    let editor = active_editor(handle, cx);
    assert!(
        !editor.read_with(cx, |state, _| state.read_only()),
        "a drafted document returns in edit mode"
    );
    assert!(
        editor
            .read_with(cx, |state, _| state.value().to_string())
            .contains("Draft kept across a switch."),
        "the draft text survived the switch"
    );
    assert!(cx.debug_bounds("flow-documents-dirty").is_some());
    assert!(cx.debug_bounds("flow-documents-save").is_some());

    click(cx, "flow-documents-cancel");
    assert_eq!(
        std::fs::read_to_string(&spec_path).expect("spec.md"),
        original,
        "Cancel discards the draft without writing"
    );
    assert!(cx.debug_bounds("flow-document-draft-0").is_none());
    assert!(cx.debug_bounds("flow-documents-dirty").is_none());
    assert!(cx.debug_bounds("flow-documents-edit").is_some());
    let editor = active_editor(handle, cx);
    assert!(editor.read_with(cx, |state, _| state.read_only()));
    assert_eq!(
        editor.read_with(cx, |state, _| state.value().to_string()),
        original
    );

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn a_driven_run_refuses_the_edit(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("driving");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, issue) = seed_repo(&home);
    let run = screen_run(&repo, true);

    let host = Arc::new(Host::new());
    let handle = open_screen(cx, Arc::clone(&host), run);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    assert!(
        cx.debug_bounds("flow-documents-lock").is_some(),
        "a driven run says why the folder is not editable"
    );
    let statuses = cx.update(|window, _| {
        window
            .find_all_by_role(Role::Status)
            .into_iter()
            .filter_map(|element| element.label().map(str::to_owned))
            .collect::<Vec<_>>()
    });
    assert!(
        statuses
            .iter()
            .any(|label| label.contains("Warp Flow is driving this run")),
        "the refusal keeps the existing engine-driving sentence: {statuses:?}"
    );
    assert!(cx.debug_bounds("flow-documents-read-only").is_some());
    assert!(
        cx.debug_bounds("flow-documents-edit").is_none(),
        "a driven run offers no Edit action"
    );
    assert!(cx.debug_bounds("flow-documents-save").is_none());
    let editor = active_editor(handle, cx);
    assert!(editor.read_with(cx, |state, _| state.read_only()));
    let before = std::fs::read_to_string(issue.join("spec.md")).expect("spec.md");
    assert!(before.contains("The body a person edits."));
    assert_eq!(
        std::fs::read_to_string(issue.join("spec.md")).expect("spec.md"),
        before,
        "a driven run never writes"
    );

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn an_empty_folder_and_a_read_error_are_honest_states(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("states");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = home.join("repo-a");
    // A scanned run with an issue folder that holds no documents.
    std::fs::create_dir_all(repo.join(".scratch/empty/issues")).expect("empty issue folder");
    let run = screen_run_named(&repo, "empty", false);
    let host = Arc::new(Host::new());
    let handle = open_screen(cx, Arc::clone(&host), run);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    assert!(
        handle
            .read_with(cx, |host, cx| host.0.read(cx).documents_for_probe())
            .expect("the window is open")
            .is_empty(),
        "an empty folder invents no spec or run rows"
    );
    assert!(cx.debug_bounds("flow-documents-empty").is_some());
    assert!(cx.debug_bounds("flow-document-tab-0").is_none());
    assert!(
        cx.update(|window, _| window.try_find_by_label("0 documents").is_some()),
        "the count is honestly zero"
    );

    // A broken folder read is one inline sentence, not a blank pane.
    let broken = repo.join(".scratch/broken");
    write(
        &broken.join("run.md"),
        "---\nissue: broken\nstatus: paused\n---\n\n# Run\n",
    );
    write(&broken.join("issues"), "a file where the folder should be");
    let run = screen_run_named(&repo, "broken", false);
    let handle = open_screen(cx, Arc::clone(&host), run);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    assert!(cx.debug_bounds("flow-documents-error").is_some());
    let statuses = cx.update(|window, _| {
        window
            .find_all_by_role(Role::Status)
            .into_iter()
            .filter_map(|element| element.label().map(str::to_owned))
            .collect::<Vec<_>>()
    });
    assert!(
        statuses.iter().any(|label| label.contains("issues")),
        "the read error names the path and reason in one line: {statuses:?}"
    );
    assert_eq!(
        handle
            .read_with(cx, |host, cx| host.0.read(cx).documents_for_probe())
            .expect("the window is open"),
        vec!["run.md".to_owned()],
        "the real file that did read is still shown"
    );

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn a_new_session_on_the_same_run_appears_after_a_refresh(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("refresh");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, issue) = seed_repo(&home);
    let run = screen_run(&repo, false);

    let host = Arc::new(Host::new());
    let handle = open_screen(cx, Arc::clone(&host), run);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    write(
        &issue.join("sessions/code.md"),
        "---\nsession: session-2\nharness: dsh\nstep: code\nattempt: 1\nstatus: done\n\
         updated: 2026-11-22T11:00:00Z\n---\n# Session: code\n\nnew session text\n",
    );
    let refreshed = screen_run(&repo, false);
    handle
        .update(cx, |host, _, cx| {
            host.0
                .update(cx, |screen, cx| screen.show(refreshed.clone(), cx));
        })
        .expect("the window is open");
    settle(cx);
    let documents = handle
        .read_with(cx, |host, cx| host.0.read(cx).documents_for_probe())
        .expect("the window is open");
    assert!(
        documents.contains(&"sessions/code.md".to_owned()),
        "the new session reached the list: {documents:?}"
    );
    let labels = row_labels(cx);
    assert!(
        labels
            .iter()
            .any(|label| label.starts_with("sessions/code.md: ")),
        "the new session row shows its relative path: {labels:?}"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// A run whose record says `running` is the engine's even when this window's
/// host is not driving it (a CLI or another process owns the run). A paused or
/// blocked record stays a person's to edit.
#[gpui_kit::gpui::test]
fn a_running_record_without_a_host_worker_refuses_edits(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("external-running");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, issue) = seed_repo(&home);
    write(
        &issue.join("run.md"),
        "---\nissue: demo\nstatus: running\n---\n\n# Run\n",
    );
    let run = screen_run(&repo, false);
    assert_eq!(run.run.status, store::RunState::Running);
    assert!(!run.driving, "this window's host is not driving the run");

    let host = Arc::new(Host::new());
    let handle = open_screen(cx, Arc::clone(&host), run.clone());
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    assert!(
        cx.debug_bounds("flow-documents-lock").is_some(),
        "a record that says running is read-only without a window worker"
    );
    assert!(cx.debug_bounds("flow-documents-edit").is_none());
    let editor = active_editor(handle, cx);
    assert!(
        editor.read_with(cx, |state, _| state.read_only()),
        "the document editor is read-only while the record says running"
    );
    assert!(
        cx.debug_bounds("flow-documents-save").is_none(),
        "no Save is offered for a record the engine owns"
    );

    // The write itself refuses, with the engine-owns sentence, and the file
    // stays untouched.
    let spec_path = issue.join("spec.md");
    let before = std::fs::read_to_string(&spec_path).expect("spec.md");
    let error = warp_flow::ui::screens::write_artifact(
        &host,
        &run.run,
        &spec_path,
        "# overwritten from outside\n",
    )
    .expect_err("an externally running record refuses writes");
    assert!(
        error.contains("engine owns"),
        "the refusal names the engine's ownership: {error}"
    );
    assert_eq!(
        std::fs::read_to_string(&spec_path).expect("spec.md"),
        before,
        "a refused write leaves the artifact alone"
    );

    // Paused: the record is a person's again; Edit opens the editor and saves.
    write(
        &issue.join("run.md"),
        "---\nissue: demo\nstatus: paused\n---\n\n# Run\n",
    );
    let paused = screen_run(&repo, false);
    handle
        .update(cx, |host, _, cx| {
            host.0
                .update(cx, |screen, cx| screen.show(paused.clone(), cx));
        })
        .expect("the window is open");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-documents-lock").is_none(),
        "a paused record is editable"
    );
    assert!(cx.debug_bounds("flow-documents-edit").is_some());
    click(cx, "flow-documents-edit");
    let editor = active_editor(handle, cx);
    assert!(
        !editor.read_with(cx, |state, _| state.read_only()),
        "the editor becomes editable once the run is paused"
    );
    set_editor(&editor, "# Edited while paused\n", cx);
    assert!(cx.debug_bounds("flow-documents-save").is_some());
    click(cx, "flow-documents-save");
    assert_eq!(
        std::fs::read_to_string(&spec_path).expect("spec.md"),
        "# Edited while paused\n"
    );

    // Blocked: also a person's record.
    write(
        &issue.join("run.md"),
        "---\nissue: demo\nstatus: blocked\n---\n\n# Run\n",
    );
    let blocked = screen_run(&repo, false);
    handle
        .update(cx, |host, _, cx| {
            host.0
                .update(cx, |screen, cx| screen.show(blocked.clone(), cx));
        })
        .expect("the window is open");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-documents-lock").is_none(),
        "a blocked record is editable"
    );
    let editor = active_editor(handle, cx);
    assert!(
        !editor.read_with(cx, |state, _| state.read_only()),
        "the editor is not read-only for a blocked record"
    );

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn selecting_and_revealing_documents_follow_history_and_restore_scroll(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("history");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home);
    let host = Arc::new(Host::new());
    let mut page = None;
    let handle = cx.open_window(size(px(1500.), px(1600.)), |window, cx| {
        let app = FlowApp::with_host(
            Launch {
                repos: vec![repo.clone()],
            },
            Arc::clone(&host),
            window,
            cx,
        );
        page = Some(cx.entity());
        app
    });
    let page = page.expect("the window entity exists");
    cx.update(|app| {
        page.update(app, |page, cx| {
            page.set_filter_for_probe(store::RunFilter::All, cx);
        });
    });
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    click(cx, "flow-card-repo-a-demo");
    assert!(cx.debug_bounds("flow-run").is_some());
    let opened = history_len(handle, cx);

    click(cx, "flow-nav-documents");
    assert!(cx.debug_bounds("flow-screen-documents").is_some());
    assert_eq!(history_len(handle, cx), opened + 1);
    assert_eq!(flow_active_document(handle, cx).as_deref(), Some("spec.md"));

    // Scrolling the document is not navigation; it is captured by the snapshot.
    let body = bounds(cx, "flow-documents-body");
    let at = Point {
        x: body.origin.x + px(20.),
        y: body.origin.y + body.size.height / 2.,
    };
    wheel(cx, at, -400.);
    let scrolled = flow_documents_scroll(handle, cx);
    assert!(
        scrolled.y < px(0.),
        "the document reader scrolled: {scrolled:?}"
    );
    assert_eq!(
        history_len(handle, cx),
        opened + 1,
        "scrolling creates no history entry"
    );

    // Selecting another document pushes one step.
    click(cx, "flow-document-tab-1");
    assert_eq!(
        flow_active_document(handle, cx).as_deref(),
        Some("tasks.md")
    );
    assert_eq!(
        history_len(handle, cx),
        opened + 2,
        "selecting a document pushes history"
    );
    assert_eq!(
        flow_documents_scroll(handle, cx),
        Point::default(),
        "a newly selected document starts at the top"
    );

    // Back restores the selection and its scroll offset.
    click(cx, "flow-back");
    assert_eq!(flow_active_document(handle, cx).as_deref(), Some("spec.md"));
    assert_eq!(history_len(handle, cx), opened + 1);
    let restored = flow_documents_scroll(handle, cx);
    assert!(
        (restored.y - scrolled.y).abs() <= px(1.),
        "Back restored the document scroll: {restored:?} vs {scrolled:?}"
    );

    // "Open in Documents" from the Run tab switches tabs, selects the real
    // path and pushes one history step; Back returns to the Run view.
    click(cx, "flow-nav-run");
    assert!(cx.debug_bounds("flow-run").is_some());
    for _ in 0..30 {
        settle(cx);
        if cx.debug_bounds("flow-record-tab-artifacts").is_some() {
            break;
        }
    }
    click(cx, "flow-record-tab-artifacts");
    for _ in 0..30 {
        settle(cx);
        if cx
            .debug_bounds(selector("flow-record-artifact-sessions-analyze-md"))
            .is_some()
        {
            break;
        }
    }
    assert!(
        cx.debug_bounds("flow-record-artifact-sessions-analyze-md")
            .is_some(),
        "the selected step's artifact row is in the record"
    );
    click(cx, "flow-record-artifact-sessions-analyze-md");
    assert!(
        cx.debug_bounds("flow-record-artifact-open-sessions-analyze-md")
            .is_some(),
        "the expanded artifact offers its Open in Documents control"
    );
    let before_reveal = history_len(handle, cx);
    click(cx, "flow-record-artifact-open-sessions-analyze-md");
    assert!(cx.debug_bounds("flow-screen-documents").is_some());
    assert_eq!(
        flow_active_document(handle, cx).as_deref(),
        Some("sessions/analyze.md"),
        "Open in Documents selects the session's real path"
    );
    assert_eq!(
        history_len(handle, cx),
        before_reveal + 1,
        "Open in Documents pushes one history step"
    );

    click(cx, "flow-back");
    assert!(cx.debug_bounds("flow-run").is_some());
    assert!(cx.debug_bounds("flow-screen-documents").is_none());
    assert_eq!(history_len(handle, cx), before_reveal);

    let _ = std::fs::remove_dir_all(&home);
}
