//! Headless probe for the artifacts screen: the tabs a run's folder produces,
//! the text they load, the one write they make, and the refusal while the
//! engine drives the run.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use gpui::prelude::*;
use gpui::{
    Entity, IntoElement, Modifiers, Point, Render, TestAppContext, VisualTestContext, Window, div,
    px, size,
};
use warp_flow::host::Host;
use warp_flow::store;
use warp_flow::theme;
use warp_flow::ui::screens::{ArtifactsScreen, ScreenRun};

/// The revision a run pinned into its own issue folder.
const PINNED_WORKFLOW: &str = r#"schema = 3
name = "implement"
revision = 1

[[step]]
id = "pinned-gate"
kind = "gate"
command = "cargo test --pinned"
per_task = true
"#;

/// The repository template, edited after the run pinned its copy.
const TEMPLATE_WORKFLOW: &str = r#"schema = 3
name = "implement"
revision = 2

[[step]]
id = "template-gate"
kind = "gate"
command = "cargo test --template"
per_task = true
"#;

static HOME_LOCK: Mutex<()> = Mutex::new(());

fn hold_home() -> MutexGuard<'static, ()> {
    HOME_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn scratch_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!(
        "warpflow-artifacts-probe-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: the probe holds HOME_LOCK for its whole scenario.
    unsafe { std::env::set_var("HOME", &home) };
    home
}

/// A committed throwaway repository with one issue folder.
fn seed_repo(home: &Path) -> (PathBuf, PathBuf) {
    let repo = home.join("repo");
    let issue = repo.join(".scratch/demo");
    std::fs::create_dir_all(issue.join("issues")).expect("issue folder");
    std::fs::create_dir_all(issue.join("questions")).expect("questions folder");
    std::fs::create_dir_all(issue.join("sessions")).expect("sessions folder");
    std::fs::create_dir_all(issue.join("repairs")).expect("repairs folder");
    std::fs::write(
        issue.join("spec.md"),
        "---\nstatus: ready-for-agent\n---\n\n# A demoted title\n\nThe body a person edits.\n",
    )
    .expect("spec.md");
    std::fs::write(
        issue.join("issues/01-task.md"),
        "# 01: The task\n\n**What to build:** a thing.\n**Blocked by:** None\n\
         **Status:** ready-for-agent\n**Category:** feature\n",
    )
    .expect("task file");
    std::fs::write(
        issue.join("run.md"),
        "---\nissue: demo\nstatus: paused\n---\n\n# Run\n",
    )
    .expect("run.md");
    std::fs::write(
        warp_flow_core::layout::pinned_workflow(&issue),
        "schema = 3\nname = \"implement\"\nrevision = 1\n\n[[step]]\nid = \"code\"\n\
         kind = \"harness\"\nskill = \"code\"\n",
    )
    .expect("workflow.toml");
    std::fs::write(
        issue.join("questions/01.md"),
        "---\nkind: approve\nstate: open\n---\n\n# Question 01: may I?\n",
    )
    .expect("question file");
    // What the steps wrote: a review with a verdict, the run's summary, a
    // session's account with a warning, and the repair that explains a stop.
    std::fs::write(
        issue.join("review-01.md"),
        "---\nverdict: changes\n---\n\n# Review\n\nThe branch leaves the retry unguarded.\n",
    )
    .expect("review file");
    std::fs::write(
        issue.join("summary.md"),
        "# Summary: demo\n\nThe run landed one task.\n",
    )
    .expect("summary");
    std::fs::write(
        issue.join("sessions/analyze.md"),
        "---\nsession: session-1\nharness: dsh\nstep: analyze\nattempt: 1\nstatus: done\n\
         updated: 2026-11-22T10:00:00Z\n---\n# Session: analyze\n\n\
         **Warning:** the working tree outside `.scratch/` is dirty.\n",
    )
    .expect("session file");
    std::fs::write(
        issue.join("repairs/01.md"),
        "---\nstep: analyze\nattempt: 1\nof: 3\noutcome: blocked\n\
         at: 2026-11-22T10:01:00Z\n---\n# Repair 01: analyze (attempt 1 of 3)\n\n\
         the harness reported an error: rate limited\n",
    )
    .expect("repair file");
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
struct ScreenHost(Entity<ArtifactsScreen>);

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

/// The run as the board would see it.
fn screen_run(repo: &Path, driving: bool) -> ScreenRun {
    let snapshot = store::scan(&[repo.to_path_buf()]);
    let run = snapshot
        .runs()
        .next()
        .expect("the seeded run is scanned")
        .clone();
    ScreenRun {
        run: Arc::new(run),
        repo: repo.to_path_buf(),
        driving,
        read_only: false,
    }
}

#[gpui_kit::gpui::test]
fn the_artifacts_tabs_load_and_save(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("tabs");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, issue) = seed_repo(&home);
    let run = screen_run(&repo, false);

    let host = Arc::new(Host::new());
    let handle = cx.open_window(size(px(1200.), px(860.)), |_window, cx| {
        let screen = cx.new(|cx| ArtifactsScreen::new(Arc::clone(&host), cx));
        screen.update(cx, |screen, cx| screen.show(run.clone(), cx));
        ScreenHost(screen)
    });
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // the folder's documents become tabs, the person's first
    let tabs = handle
        .read_with(cx, |host, cx| host.0.read(cx).tabs_for_probe())
        .expect("the window is open");
    assert_eq!(
        tabs,
        vec![
            "Spec",
            "Task 01",
            "Review 01",
            "Summary",
            "Run record",
            "Session analyze",
            "Repair 01",
            "Workflow file",
            "Q01",
        ],
        "the strip lists the plan, what the steps wrote, the record, the session, the repair, \
         the graph and the question"
    );
    assert!(cx.debug_bounds("flow-artifact-tab-0").is_some());
    assert!(cx.debug_bounds("flow-artifact-tab-8").is_some());

    // the spec's text is in the editor, front matter and all
    let spec_path = issue.join("spec.md");
    let spec = std::fs::read_to_string(&spec_path).expect("spec.md");
    let editor = handle
        .read_with(cx, |host, cx| host.0.read(cx).editor_for_probe())
        .expect("the window is open");
    let editor = editor.expect("the editor exists");
    let loaded = editor.read_with(cx, |state, _| state.value().to_string());
    assert!(
        loaded.contains("The body a person edits."),
        "the editor holds the file: {loaded:?}"
    );
    assert!(
        loaded.starts_with("---"),
        "front matter is kept: {loaded:?}"
    );

    // a change makes the tab dirty and offers Save
    let edited = format!("{spec}\nAppended by a person.\n");
    cx.update(|window, cx| {
        editor.update(cx, |state, cx| {
            state.set_value(gpui::SharedString::from(edited.clone()), window, cx);
        });
    });
    settle(cx);
    assert!(cx.debug_bounds("flow-artifacts-dirty").is_some());
    assert!(cx.debug_bounds("flow-artifacts-save").is_some());

    // saving writes the file back
    click(cx, "flow-artifacts-save");
    let written = std::fs::read_to_string(&spec_path).expect("spec.md after save");
    assert!(written.contains("Appended by a person."), "{written}");
    assert!(
        written.starts_with("---"),
        "front matter survived: {written}"
    );
    assert!(cx.debug_bounds("flow-artifacts-status").is_some());
    assert!(
        cx.debug_bounds("flow-artifacts-dirty").is_none(),
        "a saved tab is clean again"
    );

    // a read-only tab says why it is read-only
    click(cx, "flow-artifact-tab-4");
    assert!(cx.debug_bounds("flow-artifacts-lock").is_some());
    assert!(cx.debug_bounds("flow-artifacts-save").is_none());

    // a document a step wrote is readable too, and never a draft
    click(cx, "flow-artifact-tab-2");
    let review = handle
        .read_with(cx, |host, cx| host.0.read(cx).editor_for_probe())
        .expect("the window is open")
        .expect("the review has an editor");
    let text = review.read_with(cx, |state, _| state.value().to_string());
    assert!(
        text.contains("unguarded") && text.contains("verdict: changes"),
        "the review's findings are on screen: {text:?}"
    );
    assert!(
        cx.debug_bounds("flow-artifacts-save").is_none(),
        "a produced document is not a draft"
    );

    // the harness's own files are readable documents, not hidden ones
    click(cx, "flow-artifact-tab-5");
    let session = handle
        .read_with(cx, |host, cx| host.0.read(cx).editor_for_probe())
        .expect("the window is open")
        .expect("the session has an editor");
    let text = session.read_with(cx, |state, _| state.value().to_string());
    assert!(
        text.contains("Warning:") && text.contains("dirty"),
        "the session's warning is on screen: {text:?}"
    );

    // a control that names a file lands on that file, not on the first tab
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.reveal(issue.join("repairs/01.md"), cx);
            });
        })
        .expect("the window is open");
    settle(cx);
    assert_eq!(
        handle
            .read_with(cx, |host, cx| host.0.read(cx).active_tab_for_probe())
            .expect("the window is open"),
        Some("Repair 01".to_owned()),
        "the reveal opens the repair the failed attempt names"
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
    let handle = cx.open_window(size(px(1200.), px(860.)), |_window, cx| {
        let screen = cx.new(|cx| ArtifactsScreen::new(Arc::clone(&host), cx));
        screen.update(cx, |screen, cx| screen.show(run.clone(), cx));
        ScreenHost(screen)
    });
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    assert!(
        cx.debug_bounds("flow-artifacts-lock").is_some(),
        "a driven run says why the folder is not editable"
    );
    let before = std::fs::read_to_string(issue.join("spec.md")).expect("spec.md");
    assert!(before.contains("The body a person edits."));

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn a_missing_spec_can_be_created_from_the_artifacts_tab(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("missing-spec");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, issue) = seed_repo(&home);
    std::fs::remove_file(issue.join("spec.md")).expect("remove spec");
    let run = screen_run(&repo, false);

    let host = Arc::new(Host::new());
    let handle = cx.open_window(size(px(1200.), px(860.)), |_window, cx| {
        let screen = cx.new(|cx| ArtifactsScreen::new(Arc::clone(&host), cx));
        screen.update(cx, |screen, cx| screen.show(run.clone(), cx));
        ScreenHost(screen)
    });
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let editor = handle
        .read_with(cx, |host, cx| host.0.read(cx).editor_for_probe())
        .expect("the window is open")
        .expect("the spec tab has an editor");
    cx.update(|window, cx| {
        editor.update(cx, |state, cx| {
            state.set_value(gpui::SharedString::from("# Created spec\n"), window, cx);
        });
    });
    settle(cx);
    assert!(
        cx.debug_bounds("flow-artifacts-save").is_some(),
        "typing into a missing spec makes it savable"
    );
    click(cx, "flow-artifacts-save");
    assert_eq!(
        std::fs::read_to_string(issue.join("spec.md")).expect("the first save creates spec.md"),
        "# Created spec\n"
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
    let handle = cx.open_window(size(px(1200.), px(860.)), |_window, cx| {
        let screen = cx.new(|cx| ArtifactsScreen::new(Arc::clone(&host), cx));
        screen.update(cx, |screen, cx| screen.show(run.clone(), cx));
        ScreenHost(screen)
    });
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    std::fs::write(
        issue.join("sessions/code.md"),
        "---\nsession: session-2\nharness: dsh\nstep: code\nattempt: 1\nstatus: done\n\
         updated: 2026-11-22T11:00:00Z\n---\n# Session: code\n\nnew session text\n",
    )
    .expect("new session");
    let refreshed = screen_run(&repo, false);
    handle
        .update(cx, |host, _, cx| {
            host.0
                .update(cx, |screen, cx| screen.show(refreshed.clone(), cx));
        })
        .expect("the window is open");
    settle(cx);
    let tabs = handle
        .read_with(cx, |host, cx| host.0.read(cx).tabs_for_probe())
        .expect("the window is open");
    assert!(
        tabs.contains(&"Session code".to_owned()),
        "the new session reached the strip: {tabs:?}"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// The workflow tab names the file the run reads: its pinned copy, not the
/// repository template someone edited after the run started.
#[gpui_kit::gpui::test]
fn the_workflow_tab_shows_the_pinned_revision_not_the_template(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("pinned-workflow");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, issue) = seed_repo(&home);
    std::fs::write(
        warp_flow_core::layout::pinned_workflow(&issue),
        PINNED_WORKFLOW,
    )
    .expect("the run's pinned workflow");
    std::fs::create_dir_all(warp_flow_core::layout::dir(&repo)).expect("the .flow folder");
    std::fs::write(
        warp_flow_core::layout::workflow_file(&repo),
        TEMPLATE_WORKFLOW,
    )
    .expect("the template edited after the run started");
    let run = screen_run(&repo, false);

    let host = Arc::new(Host::new());
    let handle = cx.open_window(size(px(1200.), px(860.)), |_window, cx| {
        let screen = cx.new(|cx| ArtifactsScreen::new(Arc::clone(&host), cx));
        screen.update(cx, |screen, cx| screen.show(run.clone(), cx));
        ScreenHost(screen)
    });
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    click(cx, "flow-artifact-tab-7");
    assert_eq!(
        handle
            .read_with(cx, |host, cx| host.0.read(cx).active_tab_for_probe())
            .expect("the window is open"),
        Some("Workflow file".to_owned())
    );
    assert!(
        cx.debug_bounds("flow-artifacts-lock").is_some(),
        "the workflow file keeps its read-only line"
    );
    assert!(cx.debug_bounds("flow-artifacts-save").is_none());
    let editor = handle
        .read_with(cx, |host, cx| host.0.read(cx).editor_for_probe())
        .expect("the window is open")
        .expect("the workflow tab has an editor");
    let text = editor.read_with(cx, |state, _| state.value().to_string());
    assert!(
        text.contains("revision = 1") && text.contains("pinned-gate"),
        "the tab shows the revision the run reads: {text:?}"
    );
    assert!(
        !text.contains("template-gate"),
        "the edited template does not leak into a pinned run: {text:?}"
    );

    // A later template edit after the run is already open changes nothing:
    // the tab still reads the pinned copy, not the repository template.
    let later = format!(
        "{TEMPLATE_WORKFLOW}\n[[step]]\nid = \"later-gate\"\nkind = \"gate\"\n\
         command = \"cargo test --later\"\nper_task = true\n"
    );
    std::fs::write(warp_flow_core::layout::workflow_file(&repo), later)
        .expect("the template edited again after the run started");
    let refreshed = screen_run(&repo, false);
    handle
        .update(cx, |host, _, cx| {
            host.0
                .update(cx, |screen, cx| screen.show(refreshed.clone(), cx));
        })
        .expect("the window is open");
    settle(cx);
    let editor = handle
        .read_with(cx, |host, cx| host.0.read(cx).editor_for_probe())
        .expect("the window is open")
        .expect("the workflow tab has an editor");
    let text = editor.read_with(cx, |state, _| state.value().to_string());
    assert!(
        text.contains("revision = 1") && text.contains("pinned-gate"),
        "the tab keeps the pinned revision after the template changes: {text:?}"
    );
    assert!(
        !text.contains("template-gate") && !text.contains("later-gate"),
        "neither template edit leaks into a pinned run: {text:?}"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// A run started without a pinned copy reads the repository template, and the
/// workflow tab shows that same file.
#[gpui_kit::gpui::test]
fn a_template_backed_run_shows_the_template_workflow(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("template-workflow");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, issue) = seed_repo(&home);
    std::fs::remove_file(warp_flow_core::layout::pinned_workflow(&issue))
        .expect("remove the run's pinned copy");
    std::fs::create_dir_all(warp_flow_core::layout::dir(&repo)).expect("the .flow folder");
    std::fs::write(
        warp_flow_core::layout::workflow_file(&repo),
        TEMPLATE_WORKFLOW,
    )
    .expect("the repository template");
    let run = screen_run(&repo, false);

    let host = Arc::new(Host::new());
    let handle = cx.open_window(size(px(1200.), px(860.)), |_window, cx| {
        let screen = cx.new(|cx| ArtifactsScreen::new(Arc::clone(&host), cx));
        screen.update(cx, |screen, cx| screen.show(run.clone(), cx));
        ScreenHost(screen)
    });
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    click(cx, "flow-artifact-tab-7");
    assert_eq!(
        handle
            .read_with(cx, |host, cx| host.0.read(cx).active_tab_for_probe())
            .expect("the window is open"),
        Some("Workflow file".to_owned())
    );
    assert!(
        cx.debug_bounds("flow-artifacts-lock").is_some(),
        "the template-backed tab keeps its read-only line"
    );
    let editor = handle
        .read_with(cx, |host, cx| host.0.read(cx).editor_for_probe())
        .expect("the window is open")
        .expect("the workflow tab has an editor");
    let text = editor.read_with(cx, |state, _| state.value().to_string());
    assert!(
        text.contains("revision = 2") && text.contains("template-gate"),
        "the tab shows the template the run reads: {text:?}"
    );
    assert!(
        !text.contains("pinned-gate"),
        "there is no pinned copy to show: {text:?}"
    );

    // Editing the template updates what the template-backed run reads.
    let later = format!(
        "{TEMPLATE_WORKFLOW}\n[[step]]\nid = \"later-gate\"\nkind = \"gate\"\n\
         command = \"cargo test --later\"\nper_task = true\n"
    );
    std::fs::write(warp_flow_core::layout::workflow_file(&repo), later)
        .expect("the template edited for the template-backed run");
    let refreshed = screen_run(&repo, false);
    handle
        .update(cx, |host, _, cx| {
            host.0
                .update(cx, |screen, cx| screen.show(refreshed.clone(), cx));
        })
        .expect("the window is open");
    settle(cx);
    let editor = handle
        .read_with(cx, |host, cx| host.0.read(cx).editor_for_probe())
        .expect("the window is open")
        .expect("the workflow tab has an editor");
    let text = editor.read_with(cx, |state, _| state.value().to_string());
    assert!(
        text.contains("revision = 2") && text.contains("later-gate"),
        "a template-backed run shows the template it reads now: {text:?}"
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
    std::fs::write(
        issue.join("run.md"),
        "---\nissue: demo\nstatus: running\n---\n\n# Run\n",
    )
    .expect("a running record");
    let run = screen_run(&repo, false);
    assert_eq!(run.run.status, store::RunState::Running);
    assert!(!run.driving, "this window's host is not driving the run");

    let host = Arc::new(Host::new());
    let handle = cx.open_window(size(px(1200.), px(860.)), |_window, cx| {
        let screen = cx.new(|cx| ArtifactsScreen::new(Arc::clone(&host), cx));
        screen.update(cx, |screen, cx| screen.show(run.clone(), cx));
        ScreenHost(screen)
    });
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    assert!(
        cx.debug_bounds("flow-artifacts-lock").is_some(),
        "a record that says running is read-only without a window worker"
    );
    let editor = handle
        .read_with(cx, |host, cx| host.0.read(cx).editor_for_probe())
        .expect("the window is open")
        .expect("the spec tab has an editor");
    assert!(
        editor.read_with(cx, |state, _| state.read_only()),
        "the document editor is read-only while the record says running"
    );
    assert!(
        cx.debug_bounds("flow-artifacts-save").is_none(),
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

    // Paused: the record is a person's again; the editor is editable and saves.
    std::fs::write(
        issue.join("run.md"),
        "---\nissue: demo\nstatus: paused\n---\n\n# Run\n",
    )
    .expect("a paused record");
    let paused = screen_run(&repo, false);
    handle
        .update(cx, |host, _, cx| {
            host.0
                .update(cx, |screen, cx| screen.show(paused.clone(), cx));
        })
        .expect("the window is open");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-artifacts-lock").is_none(),
        "a paused record is editable"
    );
    let editor = handle
        .read_with(cx, |host, cx| host.0.read(cx).editor_for_probe())
        .expect("the window is open")
        .expect("the spec tab has an editor");
    assert!(
        !editor.read_with(cx, |state, _| state.read_only()),
        "the editor becomes editable again once the run is paused"
    );
    cx.update(|window, cx| {
        editor.update(cx, |state, cx| {
            state.set_value(
                gpui::SharedString::from("# Edited while paused\n"),
                window,
                cx,
            );
        });
    });
    settle(cx);
    assert!(cx.debug_bounds("flow-artifacts-save").is_some());
    click(cx, "flow-artifacts-save");
    assert_eq!(
        std::fs::read_to_string(&spec_path).expect("spec.md"),
        "# Edited while paused\n"
    );

    // Blocked: also a person's record.
    std::fs::write(
        issue.join("run.md"),
        "---\nissue: demo\nstatus: blocked\n---\n\n# Run\n",
    )
    .expect("a blocked record");
    let blocked = screen_run(&repo, false);
    handle
        .update(cx, |host, _, cx| {
            host.0
                .update(cx, |screen, cx| screen.show(blocked.clone(), cx));
        })
        .expect("the window is open");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-artifacts-lock").is_none(),
        "a blocked record is editable"
    );
    let editor = handle
        .read_with(cx, |host, cx| host.0.read(cx).editor_for_probe())
        .expect("the window is open")
        .expect("the spec tab has an editor");
    assert!(
        !editor.read_with(cx, |state, _| state.read_only()),
        "the editor is not read-only for a blocked record"
    );

    let _ = std::fs::remove_dir_all(&home);
}
