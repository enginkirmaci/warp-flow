//! Headless probes for the run screen: the selected-step record's task
//! selector, real sessions, the question controls through the file protocol (a
//! select writes its label, a multi joins its ticks, an unknown kind reads the
//! field, and an approval chooses a side then presses Answer), and Back
//! returning to the board with the run still selected.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use gpui::{Modifiers, Point, TestAppContext, VisualTestContext, WindowHandle, px, size};
use gpui_kit::test::TestQueryExt as _;
use warp_flow::app::Launch;
use warp_flow::store::{self, Column};
use warp_flow::theme;
use warp_flow::ui::window::FlowApp;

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
    let home =
        std::env::temp_dir().join(format!("warpflow-run-probe-{name}-{}", std::process::id()));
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

fn seed_repo(home: &Path, name: &str) -> PathBuf {
    let repo = home.join(name);
    std::fs::create_dir_all(repo.join(".scratch")).expect("repository folder");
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

fn seed_run(repo: &Path, id: &str, status: &str, step: &str, rows: &[(&str, &str, u32, &str)]) {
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
            "---\nissue: {id}\nworkflow: implement\nrevision: 3\nstep: {step}\n\
             status: {status}\nstarted: 2026-11-21 11:00\nupdated: 2026-11-21 12:00\n---\n{body}"
        ),
    )
    .expect("run.md");
}

fn seed_workflow(repo: &Path, id: &str, steps: &str) {
    let dir = issue_dir(repo, id);
    std::fs::write(
        warp_flow_core::layout::pinned_workflow(&dir),
        format!("schema = 3\nname = \"implement\"\nrevision = 3\n\n{steps}"),
    )
    .expect("workflow.toml");
}

fn seed_task(repo: &Path, id: &str, number: u32, title: &str, status: &str, blocked_by: &str) {
    let dir = issue_dir(repo, id);
    let issues = dir.join("issues");
    std::fs::create_dir_all(&issues).expect("issues folder");
    std::fs::write(
        issues.join(format!("{number:02}-task.md")),
        format!(
            "# {number:02}: {title}\n\n\
             **What to build:** one paragraph.\n\
             **Blocked by:** {blocked_by}\n\
             **Status:** {status}\n\
             **Category:** feature\n\n\
             - [ ] Acceptance criterion\n"
        ),
    )
    .expect("task file");
}

fn seed_question(
    repo: &Path,
    id: &str,
    number: u32,
    kind: &str,
    options: &str,
    asked_by: &str,
    title: &str,
) {
    let dir = issue_dir(repo, id);
    let questions = dir.join("questions");
    std::fs::create_dir_all(&questions).expect("questions folder");
    std::fs::write(
        questions.join(format!("{number:02}.md")),
        format!(
            "---\nkind: {kind}\noptions: {options}\nasked_by: {asked_by}\nstate: open\n---\n\n\
             # Question {number:02}: {title}\n\nPick the one that keeps the probe honest.\n"
        ),
    )
    .expect("question file");
}

fn open_app(
    cx: &mut TestAppContext,
    repos: Vec<PathBuf>,
) -> (WindowHandle<FlowApp>, gpui::Entity<FlowApp>) {
    let mut page = None;
    let handle = cx.open_window(size(px(1500.), px(1600.)), |window, cx| {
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
    (handle, page)
}

/// Let the background scan land, then paint the frame it changed.
fn settle(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));
    }
}

fn selector(selector: &str) -> &'static str {
    Box::leak(selector.to_string().into_boxed_str())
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

/// Let a background record read land, then paint the frame it changed.
fn wait_for_bounds(cx: &mut VisualTestContext, name: &str) {
    for _ in 0..30 {
        settle(cx);
        if cx.debug_bounds(selector(name)).is_some() {
            return;
        }
    }
    panic!("{name} did not arrive");
}

/// Open the phase group holding `step` when the design's default left it
/// folded (Plan and Close fold unless they hold the current step).
fn reveal_rail_step(cx: &mut VisualTestContext, group: &str, step: &str) {
    let step_selector = format!("flow-rail-step-{step}");
    if cx.debug_bounds(selector(&step_selector)).is_none() {
        click(cx, &format!("flow-rail-group-{group}"));
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "a probe seeds a file field by field; one call per session reads better than a builder"
)]
fn seed_session(
    repo: &Path,
    id: &str,
    name: &str,
    session: &str,
    step: &str,
    task: Option<&str>,
    attempt: u32,
    status: &str,
    updated: &str,
    text: &str,
) {
    let dir = repo.join(".scratch").join(id).join("sessions");
    std::fs::create_dir_all(&dir).expect("sessions folder");
    let mut front = format!("---\nsession: {session}\nharness: opencode\nstep: {step}\n");
    if let Some(task) = task {
        front.push_str(&format!("task: {task}\n"));
    }
    front.push_str(&format!(
        "attempt: {attempt}\nstatus: {status}\nupdated: {updated}\n---\n\n# Session: {step}\n\n{text}\n"
    ));
    std::fs::write(dir.join(name), front).expect("session file");
}

#[gpui_kit::gpui::test]
fn the_selected_step_record_shows_only_its_own_sessions_and_expands_them(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("sessions");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo-a");
    seed_spec(
        &repo,
        "run-sessions",
        "ready-for-agent",
        "Sessions beside the log",
        "Body.",
    );
    seed_run(
        &repo,
        "run-sessions",
        "running",
        "code",
        &[("analyze", "-", 1, "done"), ("code", "01", 1, "running")],
    );
    seed_workflow(
        &repo,
        "run-sessions",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\nproduces = \"spec.md\"\n\n\
         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\ndepends_on = [\"analyze\"]\n",
    );
    seed_task(
        &repo,
        "run-sessions",
        1,
        "The task",
        "ready-for-agent",
        "None",
    );
    seed_session(
        &repo,
        "run-sessions",
        "analyze.md",
        "ses_analyze",
        "analyze",
        None,
        1,
        "done",
        "2026-11-22T09:00:00Z",
        "I read the request and distilled it.",
    );
    seed_session(
        &repo,
        "run-sessions",
        "code-task-01.md",
        "ses_code",
        "code",
        Some("01"),
        1,
        "done",
        "2026-11-22T09:20:00Z",
        "I changed the rail and left the tests alone.",
    );

    let (handle, _page) = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    click(cx, "flow-card-repo-a-run-sessions");
    assert!(cx.debug_bounds("flow-run").is_some());
    assert!(cx.debug_bounds("flow-run-sessions").is_none());
    wait_for_bounds(cx, "flow-record-artifact-sessions-code-task-01-md");
    assert!(
        cx.debug_bounds("flow-record-artifact-sessions-analyze-md")
            .is_none(),
        "another step's session never appears in the code task's record"
    );

    // The session expands inline through the shared markdown reader.
    click(cx, "flow-record-artifact-sessions-code-task-01-md");
    assert!(
        cx.debug_bounds("flow-record-artifact-body-sessions-code-task-01-md")
            .is_some(),
        "the session expands inline"
    );
    assert!(
        cx.debug_bounds("flow-record-artifact-markdown-sessions-code-task-01-md")
            .is_some(),
        "the session renders its real markdown"
    );

    // Selecting the analyze step brings only its own session.
    reveal_rail_step(cx, "plan", "analyze");
    click(cx, "flow-rail-step-analyze");
    wait_for_bounds(cx, "flow-record-artifact-sessions-analyze-md");
    assert!(
        cx.debug_bounds("flow-record-artifact-sessions-code-task-01-md")
            .is_none()
    );

    let sessions = {
        let snapshot = warp_flow::store::scan(std::slice::from_ref(&repo));
        snapshot
            .runs()
            .next()
            .map(|run| {
                run.sessions
                    .iter()
                    .map(|session| (session.step.clone(), session.session.clone()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    assert_eq!(
        sessions,
        vec![
            ("analyze".to_owned(), "ses_analyze".to_owned()),
            ("code".to_owned(), "ses_code".to_owned())
        ],
        "oldest first, newest last"
    );

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn the_run_screen_lists_the_pinned_workflow_in_the_steps_rail(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("bands");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo-a");
    seed_spec(
        &repo,
        "run-bands",
        "ready-for-agent",
        "Bands and lanes",
        "Body.",
    );
    seed_run(
        &repo,
        "run-bands",
        "running",
        "code",
        &[("analyze", "-", 1, "done"), ("code", "01", 1, "running")],
    );
    seed_workflow(
        &repo,
        "run-bands",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\nproduces = \"spec.md\"\n\n\
         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\ndepends_on = [\"analyze\"]\n\n\
         [[step]]\nid = \"test\"\nkind = \"gate\"\ncommand = \"cargo test\"\ndepends_on = [\"code\"]\n",
    );
    for number in 1..=3 {
        seed_task(
            &repo,
            "run-bands",
            number,
            &format!("Task {number:02}"),
            "ready-for-agent",
            "None",
        );
    }

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    click(cx, "flow-card-repo-a-run-bands");
    assert!(
        cx.debug_bounds("flow-detail").is_some(),
        "the card still opens the detail pane"
    );
    assert!(
        cx.debug_bounds("flow-run").is_some(),
        "Open run opens the run screen"
    );
    assert!(
        cx.debug_bounds("flow-runs-all").is_some(),
        "the Runs scope list stays beside the open run"
    );
    reveal_rail_step(cx, "plan", "analyze");
    assert!(
        cx.debug_bounds("flow-run-workflow-note").is_none(),
        "a readable workflow.toml needs no fallback note"
    );

    // Every pinned step is a row of the Steps rail, in its derived group.
    for step in ["analyze", "code", "test"] {
        let name = format!("flow-rail-step-{step}");
        assert!(
            cx.debug_bounds(selector(&name)).is_some(),
            "step {step} has a rail row"
        );
    }
    for group in ["plan", "build", "verify"] {
        let name = format!("flow-rail-group-{group}");
        assert!(
            cx.debug_bounds(selector(&name)).is_some(),
            "the {group} group comes from the pinned graph"
        );
    }
    // The old matrix is gone from the Run tab: no header, row or lane cells.
    for old in [
        "flow-run-matrix-head",
        "flow-run-step-analyze",
        "flow-run-lane-code-01",
        "flow-run-lane-analyze-01",
    ] {
        assert!(
            cx.debug_bounds(old).is_none(),
            "the old matrix selector {old} is gone"
        );
    }
    assert!(
        cx.debug_bounds("flow-selected-step-code").is_some(),
        "the running step is selected in the main column"
    );
    page.read_with(cx, |page, _| {
        assert_eq!(
            page.run_screen_for_probe().map(|key| key.id.as_str()),
            Some("run-bands"),
            "the run screen keeps its key"
        );
    });

    cleanup(home);
}
/// The workflow is the Steps rail now: the pinned graph's steps in derived
/// Plan/Build/Verify groups, never a tasks-across/steps-down matrix.
#[gpui_kit::gpui::test]
fn the_rail_derives_the_phases_and_keeps_the_old_matrix_out(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("matrix");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo-a");
    seed_spec(
        &repo,
        "run-matrix",
        "ready-for-agent",
        "One matrix",
        "Body.",
    );
    seed_run(
        &repo,
        "run-matrix",
        "running",
        "review",
        &[
            ("analyze", "-", 1, "done"),
            ("code", "01", 1, "done"),
            ("review", "01", 1, "running"),
        ],
    );
    seed_workflow(
        &repo,
        "run-matrix",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\nproduces = \"spec.md\"\n\n\
         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\ndepends_on = [\"analyze\"]\n\n\
         [[step]]\nid = \"review\"\nkind = \"harness\"\nskill = \"review\"\nper_task = true\ndepends_on = [\"code\"]\n\n\
         [[step]]\nid = \"test\"\nkind = \"gate\"\ncommand = \"cargo test\"\ndepends_on = [\"review\"]\n",
    );
    for number in 1..=3 {
        seed_task(
            &repo,
            "run-matrix",
            number,
            &format!("Task {number:02}"),
            "ready-for-agent",
            "None",
        );
    }

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-matrix");

    reveal_rail_step(cx, "plan", "analyze");
    for step in ["analyze", "code", "review", "test"] {
        let name = format!("flow-rail-step-{step}");
        assert!(
            cx.debug_bounds(selector(&name)).is_some(),
            "step {step} is listed in the rail"
        );
    }
    for group in ["plan", "build", "verify"] {
        let name = format!("flow-rail-group-{group}");
        assert!(
            cx.debug_bounds(selector(&name)).is_some(),
            "the {group} group is derived"
        );
    }
    for old in [
        "flow-run-matrix-head",
        "flow-run-matrix-task-01",
        "flow-run-lane-code-01",
        "flow-run-lane-review-01",
        "flow-run-state-code-01",
        "flow-run-step-test",
    ] {
        assert!(
            cx.debug_bounds(old).is_none(),
            "the old matrix selector {old} is gone"
        );
    }
    assert!(
        cx.debug_bounds("flow-selected-step-review").is_some(),
        "the running step is what the main column selects"
    );

    cleanup(home);
}
/// A `per_task` step in a run whose plan has not written its task files yet:
/// the pinned steps still list in the rail, and the old matrix note is gone.
#[gpui_kit::gpui::test]
fn a_per_task_step_with_no_task_files_still_lists_its_rail_step(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("no-tasks");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo-a");
    seed_spec(
        &repo,
        "run-no-tasks",
        "ready-for-agent",
        "No tasks yet",
        "Body.",
    );
    seed_run(
        &repo,
        "run-no-tasks",
        "running",
        "plan",
        &[("plan", "-", 1, "running")],
    );
    seed_workflow(
        &repo,
        "run-no-tasks",
        "[[step]]\nid = \"plan\"\nkind = \"harness\"\nskill = \"analyze\"\nproduces = \"tasks.md\"\n\n\
         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\ndepends_on = [\"plan\"]\n",
    );

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-no-tasks");

    assert!(
        cx.debug_bounds("flow-rail-step-plan").is_some()
            && cx.debug_bounds("flow-rail-step-code").is_some(),
        "both pinned steps still list in the rail"
    );
    assert!(
        cx.debug_bounds("flow-run-matrix-head").is_none()
            && cx.debug_bounds("flow-run-matrix-note").is_none()
            && cx.debug_bounds("flow-run-lane-code-01").is_none(),
        "no matrix column, note or cell is drawn without task files"
    );
    assert!(
        cx.debug_bounds("flow-selected-step-plan").is_some()
            && cx.debug_bounds("flow-record-what-happened").is_some(),
        "the selected plan step still has its real record"
    );
    for old in [
        "flow-tasks",
        "flow-run-attempts",
        "flow-run-engine-log",
        "flow-run-sessions",
    ] {
        assert!(
            cx.debug_bounds(old).is_none(),
            "the old global card {old} is gone from the Run tab"
        );
    }
    assert!(
        cx.debug_bounds("flow-record-task-selector").is_none(),
        "a step with no task files has no task selector"
    );
    assert!(
        cx.update(
            |window, _| window.find_by_label("code: waits for plan").role()
                == Some(gpui::Role::Status)
        ),
        "a per-task step with no tasks waits on its real dependency"
    );

    cleanup(home);
}
/// A run with more tasks than a titled column fits: the rail stays beside the
/// main column, inside the detail, and every pinned step remains reachable.
#[gpui_kit::gpui::test]
fn a_many_task_run_keeps_its_rail_beside_the_tasks(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("many-tasks");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-many", "ready-for-agent", "Many tasks", "Body.");
    seed_run(&repo, "run-many", "running", "code", &[]);
    seed_workflow(
        &repo,
        "run-many",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\nproduces = \"spec.md\"\n\n\
         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\ndepends_on = [\"analyze\"]\n",
    );
    for number in 1..=10 {
        seed_task(
            &repo,
            "run-many",
            number,
            &format!("Task {number:02}"),
            "ready-for-agent",
            "None",
        );
    }

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-many");

    let run = bounds(cx, "flow-run");
    let main = bounds(cx, "flow-run-scroll");
    let rail = bounds(cx, "flow-run-rail");
    assert!(
        f32::from(rail.origin.x) >= f32::from(main.origin.x + main.size.width) - 1.0,
        "the rail never overlaps the main column"
    );
    assert!(
        f32::from(rail.origin.x + rail.size.width)
            <= f32::from(run.origin.x + run.size.width) + 1.0,
        "the rail stays inside the Run tab"
    );
    assert!(
        cx.debug_bounds("flow-rail-step-analyze").is_some()
            && cx.debug_bounds("flow-rail-step-code").is_some(),
        "every pinned step stays listed with ten tasks"
    );
    click(cx, "flow-rail-step-code");
    assert!(
        cx.debug_bounds("flow-record-task-selector").is_some()
            && cx.debug_bounds("flow-record-task-01").is_some()
            && cx.debug_bounds("flow-record-task-10").is_some(),
        "the selected-step task selector carries the ten real tasks"
    );
    assert!(cx.debug_bounds("flow-tasks").is_none());
    assert!(
        cx.debug_bounds("flow-run-lane-code-01").is_none()
            && cx.debug_bounds("flow-run-matrix-task-10").is_none(),
        "ten tasks no longer draw matrix columns"
    );

    cleanup(home);
}
/// A record that says running while no worker in this window drives the run
/// is a takeover, not motion: the rail row and the record tile keep their
/// static glyphs and the record's word, and the per-task step still shows its
/// task lanes.
#[gpui_kit::gpui::test]
fn a_record_that_says_running_without_a_worker_shows_static_glyphs_and_lanes(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("running-spinner");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-spin", "ready-for-agent", "Spinning", "Body.");
    seed_run(
        &repo,
        "run-spin",
        "running",
        "code@02",
        &[
            ("analyze", "-", 1, "done"),
            ("code", "01", 1, "done"),
            ("code", "02", 1, "running"),
        ],
    );
    seed_workflow(
        &repo,
        "run-spin",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\nproduces = \"spec.md\"\n\n\
         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n",
    );
    for number in 1..=3 {
        seed_task(
            &repo,
            "run-spin",
            number,
            &format!("Task {number:02}"),
            "ready-for-agent",
            "None",
        );
    }

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-spin");

    assert!(
        cx.debug_bounds("flow-rail-spinner-code").is_none(),
        "a record that says running with no worker behind it is a takeover, not motion"
    );
    assert!(
        cx.debug_bounds("flow-record-state-spinner").is_none(),
        "the selected step's tile keeps its static glyph too"
    );
    assert_eq!(
        cx.update(|window, _| window.find_by_label("code: running").role()),
        Some(gpui::Role::Status),
        "the row keeps the record's own word beside the static glyph"
    );
    assert!(
        cx.debug_bounds("flow-rail-outcome-code").is_some(),
        "the takeover row shows the outcome line"
    );
    assert!(
        cx.debug_bounds("flow-rail-lanes-code").is_none(),
        "the bare running word is not repeated as a live-lanes label"
    );
    assert!(
        cx.debug_bounds("flow-rail-lane-code-02").is_some(),
        "the per-task step still shows its running task's lane as a sub-row"
    );
    assert!(
        cx.debug_bounds("flow-rail-spinner-analyze").is_none(),
        "a done step keeps its static check"
    );
    // The Plan group folds by default while another step is current; open it
    // to read the finished step's own row.
    reveal_rail_step(cx, "plan", "analyze");
    assert!(
        cx.debug_bounds("flow-rail-outcome-analyze").is_some(),
        "a finished step still carries its outcome sentence"
    );

    cleanup(home);
}
/// The shipped template: twelve steps, seven of them per task, over five tasks.
/// The rail lists every pinned step once, in its derived phase, instead of the
/// old twelve-row matrix with its thirty-five lane cells.
#[gpui_kit::gpui::test]
fn the_shipped_template_lists_every_pinned_step_once_in_its_phases(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("twelve");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo-a");
    seed_spec(
        &repo,
        "run-twelve",
        "ready-for-agent",
        "Twelve steps",
        "Body.",
    );
    seed_run(
        &repo,
        "run-twelve",
        "running",
        "code",
        &[("analyze", "-", 1, "done"), ("code", "01", 1, "running")],
    );
    seed_workflow(
        &repo,
        "run-twelve",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\nproduces = \"spec.md\"\n\n\
         [[step]]\nid = \"approve-plan\"\nkind = \"question\"\n\n\
         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n\n\
         [[step]]\nid = \"review\"\nkind = \"harness\"\nskill = \"review\"\nper_task = true\nproduces = \"review.md\"\n\n\
         [[step]]\nid = \"fmt\"\nkind = \"gate\"\ncommand = \"cargo fmt --all --check\"\nper_task = true\n\n\
         [[step]]\nid = \"clippy\"\nkind = \"gate\"\ncommand = \"cargo clippy --all-targets\"\nper_task = true\n\n\
         [[step]]\nid = \"test\"\nkind = \"gate\"\ncommand = \"cargo test\"\nper_task = true\n\n\
         [[step]]\nid = \"bump\"\nkind = \"gate\"\ncommand = \"python3 scripts/bump.py\"\nper_task = false\n\n\
         [[step]]\nid = \"merge\"\nkind = \"merge\"\nper_task = true\n\n\
         [[step]]\nid = \"resolve-conflict\"\nkind = \"harness\"\nskill = \"merge-conflict\"\nper_task = true\ndepends_on = [\"merge\"]\n\n\
         [[step]]\nid = \"summary\"\nkind = \"harness\"\nskill = \"summary\"\nproduces = \"summary.md\"\ndepends_on = [\"merge\"]\n\n\
         [[step]]\nid = \"cleanup\"\nkind = \"cleanup\"\nper_task = false\ndepends_on = [\"merge\"]\n",
    );
    for number in 1..=5 {
        seed_task(
            &repo,
            "run-twelve",
            number,
            &format!("Task {number:02}"),
            "ready-for-agent",
            "None",
        );
    }

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-twelve");

    reveal_rail_step(cx, "plan", "analyze");
    reveal_rail_step(cx, "close", "cleanup");
    for step in [
        "analyze",
        "approve-plan",
        "code",
        "review",
        "fmt",
        "clippy",
        "test",
        "bump",
        "merge",
        "resolve-conflict",
        "summary",
        "cleanup",
    ] {
        let name = format!("flow-rail-step-{step}");
        assert!(
            cx.debug_bounds(selector(&name)).is_some(),
            "pinned step {step} has one rail row"
        );
    }
    for group in ["plan", "build", "verify", "merge", "close"] {
        let name = format!("flow-rail-group-{group}");
        assert!(
            cx.debug_bounds(selector(&name)).is_some(),
            "the template derives the {group} group"
        );
    }
    for old in [
        "flow-run-matrix-head",
        "flow-run-matrix-task-01",
        "flow-run-lane-merge-01",
        "flow-run-step-merge",
    ] {
        assert!(
            cx.debug_bounds(old).is_none(),
            "the old matrix selector {old} is gone"
        );
    }
    assert!(
        cx.update(|window, _| window.try_find_by_label("1 / 12 done").is_some()),
        "the rail counts the real done steps"
    );

    cleanup(home);
}
#[gpui_kit::gpui::test]
fn the_record_task_selector_lists_real_tasks_and_selecting_scopes_history(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("levels");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-levels", "ready-for-agent", "Levels", "Body.");
    seed_run(
        &repo,
        "run-levels",
        "running",
        "code",
        &[("code", "01", 1, "running")],
    );
    seed_workflow(
        &repo,
        "run-levels",
        "[[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n",
    );
    seed_task(&repo, "run-levels", 1, "One", "ready-for-agent", "None");
    seed_task(&repo, "run-levels", 2, "Two", "ready-for-agent", "None");
    seed_task(&repo, "run-levels", 3, "Three", "ready-for-agent", "02");

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    // Enter opens the detail pane; the second Enter opens the run screen.
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-detail").is_some(),
        "the first Enter opens the detail pane"
    );
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-run").is_some(),
        "Enter while the pane is open opens the run screen"
    );

    // The task selector lists the real tasks in number order, one full-width
    // row each, and the selected task's title and intent are shown below it.
    assert!(cx.debug_bounds("flow-record-task-selector").is_some());
    let task1 = bounds(cx, "flow-record-task-01");
    let task2 = bounds(cx, "flow-record-task-02");
    let task3 = bounds(cx, "flow-record-task-03");
    assert!(
        task1.origin.y < task2.origin.y && task2.origin.y < task3.origin.y,
        "the real tasks are listed in number order, top to bottom"
    );
    assert!(
        (task1.size.width - task2.size.width).abs() <= px(1.)
            && (task2.size.width - task3.size.width).abs() <= px(1.),
        "every task row is a full-width row of the same width"
    );
    assert!(
        cx.update(|window, _| window.try_find_by_label("Task 03: Three").is_some()),
        "each selector entry names its real task"
    );
    let before = page.read_with(cx, |page, _| page.history_len_for_probe());
    click(cx, "flow-record-task-03");
    assert_eq!(
        page.read_with(cx, |page, _| page.history_len_for_probe()),
        before + 1,
        "selecting a task pushes history"
    );
    page.read_with(cx, |page, _| {
        let key = page.selected_run_for_probe().expect("a run is open");
        assert_eq!(
            page.view_state_for_probe()
                .selected_task_for_step(key, "code"),
            Some(3)
        );
    });
    assert!(cx.update(|window, _| window.try_find_by_label("Task 03 · Three").is_some()));

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn answering_a_select_question_writes_the_file_and_the_scan_moves_the_run(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("answer");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo-a");
    seed_spec(
        &repo,
        "run-answer",
        "ready-for-agent",
        "A question to answer",
        "Body.",
    );
    // The log says waiting; the open question is what makes the board say it.
    seed_run(
        &repo,
        "run-answer",
        "running",
        "approve-plan",
        &[("approve-plan", "-", 1, "waiting")],
    );
    seed_workflow(
        &repo,
        "run-answer",
        "[[step]]\nid = \"approve-plan\"\nkind = \"question\"\n",
    );
    seed_question(
        &repo,
        "run-answer",
        1,
        "select",
        "keep the rail, drop the rail",
        "approve-plan",
        "Which rail should survive?",
    );
    seed_task(
        &repo,
        "run-answer",
        1,
        "Keep the rail",
        "ready-for-agent",
        "None",
    );

    let (handle, page) = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    page.read_with(cx, |page, _| {
        let run = page
            .snapshot_for_probe()
            .runs()
            .find(|run| run.key.id == "run-answer")
            .expect("the run is scanned");
        assert_eq!(run.column, Column::Waiting, "the open question waits");
        assert_eq!(
            run.question.as_ref().map(|q| q.kind.as_str()),
            Some("select")
        );
    });

    click(cx, "flow-card-repo-a-run-answer");
    assert!(
        cx.debug_bounds("flow-run-question").is_some(),
        "the open question is on the run screen"
    );
    assert!(
        cx.debug_bounds("flow-answer-option-0").is_some(),
        "the first options: entry renders"
    );
    assert!(
        cx.debug_bounds("flow-answer-option-1").is_some(),
        "the second options: entry renders"
    );

    click(cx, "flow-answer-option-1");

    let question_path = repo
        .join(".scratch")
        .join("run-answer")
        .join("questions")
        .join("01.md");
    let text = std::fs::read_to_string(&question_path).expect("the question file");
    assert!(
        text.contains("state: open") && !text.contains("answer:"),
        "choosing an option waits for the Answer press:\n{text}"
    );
    click(cx, "flow-answer-submit");
    let text = std::fs::read_to_string(&question_path).expect("the question file");
    assert!(
        text.contains("answer: drop the rail"),
        "the chosen label is written as the answer:\n{text}"
    );
    assert!(
        text.contains("state: answered"),
        "the question is marked answered:\n{text}"
    );

    // The following scan adopts the changed file and moves the run.
    cx.executor()
        .advance_clock(store::POLL_INTERVAL + std::time::Duration::from_millis(1));
    settle(cx);
    page.read_with(cx, |page, _| {
        let run = page
            .snapshot_for_probe()
            .runs()
            .find(|run| run.key.id == "run-answer")
            .expect("the run is still scanned");
        assert!(run.question.is_none(), "the answered question is closed");
        assert_eq!(run.column, Column::Running, "run.md still says running");
    });
    assert!(
        cx.debug_bounds("flow-answer-option-0").is_none(),
        "the question card leaves the run screen after the scan"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn closing_the_run_returns_to_the_column_with_nothing_selected(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("back");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-back", "ready-for-agent", "Back home", "Body.");
    seed_run(
        &repo,
        "run-back",
        "running",
        "code",
        &[("code", "-", 1, "running")],
    );
    seed_workflow(
        &repo,
        "run-back",
        "[[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\n",
    );

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    click(cx, "flow-card-repo-a-run-back");
    assert!(cx.debug_bounds("flow-run").is_some());

    // the ✕ closes the run pane; the column it sits beside is still the window
    click(cx, "flow-run-back");
    assert!(
        cx.debug_bounds("flow-detail").is_none(),
        "closing the run takes its pane away"
    );
    assert!(
        cx.debug_bounds("flow-board").is_some(),
        "the run column is still there"
    );
    page.read_with(cx, |page, _| {
        assert!(page.selected_run_for_probe().is_none());
        assert!(page.run_screen_for_probe().is_none());
    });

    // the keyboard path works the same way: Enter opens the run under the
    // cursor, Escape closes it
    let focus = page.read_with(cx, |page, _| page.board_focus_handle());
    cx.update(|window, cx| window.focus(&focus, cx));
    settle(cx);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-run").is_some(),
        "Enter opens the run under the cursor"
    );
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-detail").is_none(),
        "Escape closes the run"
    );
    assert!(
        cx.debug_bounds("flow-board").is_some(),
        "Escape leaves the column"
    );
}

/// The run's head shows its title, not whatever heading the brief's body
/// happens to start with: a spec that opens `# Implementation plan` keeps the
/// name its front matter gives it, and a spec without that key keeps the
/// heading it always read (audit F1).
#[gpui_kit::gpui::test]
fn the_run_head_names_the_specs_title_not_its_first_section(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("run-title");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo-a");
    let titled = issue_dir(&repo, "run-titled");
    std::fs::write(
        titled.join("spec.md"),
        "---\ntitle: Copy rendered images\nstatus: ready-for-agent\n---\n\n\
         # Implementation plan\n\nStep one.\n",
    )
    .expect("spec.md");

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let title_of = |id: &str| {
        page.read_with(cx, |page, _| {
            page.snapshot_for_probe()
                .runs()
                .find(|run| run.key.id == id)
                .map(|run| run.title.clone())
                .expect("the scan sees the seeded run")
        })
    };
    assert_eq!(
        title_of("run-titled"),
        "Copy rendered images",
        "the front matter names the run, not the brief's first section heading"
    );

    click(cx, "flow-card-repo-a-run-titled");
    assert!(cx.debug_bounds("flow-run").is_some());
    let labels = cx.update(|window, _| {
        window
            .elements()
            .into_iter()
            .filter_map(|element| element.label().map(str::to_owned))
            .collect::<Vec<_>>()
    });
    assert!(
        labels.iter().any(|label| label == "Copy rendered images"),
        "the head names the run by its title: {labels:?}"
    );
    assert!(
        !labels.iter().any(|label| label == "Implementation plan"),
        "the brief's own section heading never becomes the run's name: {labels:?}"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_multi_question_joins_the_ticked_options(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("multi");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-multi", "ready-for-agent", "Pick two", "Body.");
    seed_run(
        &repo,
        "run-multi",
        "running",
        "approve-plan",
        &[("approve-plan", "-", 1, "waiting")],
    );
    seed_workflow(
        &repo,
        "run-multi",
        "[[step]]\nid = \"approve-plan\"\nkind = \"question\"\n",
    );
    seed_question(
        &repo,
        "run-multi",
        1,
        "multi",
        "keep the rail, drop the rail, defer the decision",
        "approve-plan",
        "Which rail changes should land?",
    );

    let (handle, _page) = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    click(cx, "flow-card-repo-a-run-multi");
    click(cx, "flow-answer-option-0");
    click(cx, "flow-answer-option-2");
    click(cx, "flow-answer-submit");

    let text = std::fs::read_to_string(
        repo.join(".scratch")
            .join("run-multi")
            .join("questions")
            .join("01.md"),
    )
    .expect("the question file");
    assert!(
        text.contains("answer: keep the rail, defer the decision"),
        "the ticked labels are joined with `, `:\n{text}"
    );
    assert!(text.contains("state: answered"), "{text}");

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn an_approve_question_answers_yes_or_no(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("approve");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-approve", "ready-for-agent", "Say yes", "Body.");
    seed_run(
        &repo,
        "run-approve",
        "running",
        "approve-plan",
        &[("approve-plan", "-", 1, "waiting")],
    );
    seed_workflow(
        &repo,
        "run-approve",
        "[[step]]\nid = \"approve-plan\"\nkind = \"question\"\n",
    );
    seed_question(
        &repo,
        "run-approve",
        1,
        "approve",
        "yes, no",
        "approve-plan",
        "Approve the plan?",
    );

    let (handle, _page) = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    click(cx, "flow-card-repo-a-run-approve");
    assert!(
        cx.debug_bounds("flow-answer-yes").is_some(),
        "an approve question offers its approve side"
    );
    assert!(
        cx.debug_bounds("flow-answer-no").is_some(),
        "an approve question offers its reject side"
    );
    click(cx, "flow-answer-yes");
    let text = std::fs::read_to_string(
        repo.join(".scratch")
            .join("run-approve")
            .join("questions")
            .join("01.md"),
    )
    .expect("the question file");
    assert!(
        text.contains("state: open") && !text.contains("answer:"),
        "choosing a side alone waits for the Answer press:\n{text}"
    );
    click(cx, "flow-answer-submit");

    let text = std::fs::read_to_string(
        repo.join(".scratch")
            .join("run-approve")
            .join("questions")
            .join("01.md"),
    )
    .expect("the question file");
    assert!(text.contains("answer: yes"), "{text}");
    assert!(text.contains("state: answered"), "{text}");

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn an_unknown_question_kind_falls_back_to_text(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("text");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-text", "ready-for-agent", "Say it", "Body.");
    seed_run(
        &repo,
        "run-text",
        "running",
        "approve-plan",
        &[("approve-plan", "-", 1, "waiting")],
    );
    seed_workflow(
        &repo,
        "run-text",
        "[[step]]\nid = \"approve-plan\"\nkind = \"question\"\n",
    );
    seed_question(
        &repo,
        "run-text",
        1,
        "rating",
        "",
        "approve-plan",
        "How should this land, in your words?",
    );

    let (handle, _page) = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    click(cx, "flow-card-repo-a-run-text");
    assert!(
        cx.debug_bounds("flow-answer-field").is_some(),
        "an unknown kind renders the single-line field"
    );
    click(cx, "flow-answer-field");
    cx.simulate_keystrokes("proceed");
    settle(cx);
    click(cx, "flow-answer-submit");

    let text = std::fs::read_to_string(
        repo.join(".scratch")
            .join("run-text")
            .join("questions")
            .join("01.md"),
    )
    .expect("the question file");
    assert!(
        text.contains("answer: proceed"),
        "the typed text is the answer:\n{text}"
    );
    assert!(text.contains("state: answered"), "{text}");

    cleanup(home);
}

/// The window owns one answer field for every run and question. A draft typed
/// for run A's question must not be visible — or submittable — on run B's
/// question, and closing the pane drops the draft too.
#[gpui_kit::gpui::test]
fn an_answer_draft_belongs_to_one_run_question(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("draft");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo-a");
    for (id, title) in [("run-a", "First run"), ("run-b", "Second run")] {
        seed_spec(&repo, id, "ready-for-agent", title, "Body.");
        seed_run(
            &repo,
            id,
            "running",
            "approve-plan",
            &[("approve-plan", "-", 1, "waiting")],
        );
        seed_workflow(
            &repo,
            id,
            "[[step]]\nid = \"approve-plan\"\nkind = \"question\"\n",
        );
        seed_question(
            &repo,
            id,
            1,
            "rating",
            "",
            "approve-plan",
            &format!("Answer for {id}"),
        );
    }
    let question_file = |id: &str| {
        repo.join(".scratch")
            .join(id)
            .join("questions")
            .join("01.md")
    };

    let (handle, page) = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    click(cx, "flow-card-repo-a-run-a");
    assert!(cx.debug_bounds("flow-answer-field").is_some());
    click(cx, "flow-answer-field");
    cx.simulate_input("draft for run a");
    settle(cx);
    let draft = page.read_with(cx, |page, cx| page.answer_draft_for_probe(cx));
    assert_eq!(draft, "draft for run a", "the field holds what was typed");

    // Run B has its own open question. The field must not carry run A's text.
    // The board fills the detail pane, so run A is closed before opening run B.
    click(cx, "flow-run-back");
    click(cx, "flow-card-repo-a-run-b");
    assert!(
        cx.debug_bounds("flow-answer-field").is_some(),
        "run B's question card is drawn"
    );
    let draft = page.read_with(cx, |page, cx| page.answer_draft_for_probe(cx));
    assert!(
        draft.is_empty(),
        "run A's draft is not shown for run B's question: {draft:?}"
    );
    // Submitting without typing must not write run A's draft into run B.
    click(cx, "flow-answer-submit");
    let second = std::fs::read_to_string(question_file("run-b")).expect("run B's question");
    assert!(
        second.contains("state: open") && !second.contains("answer:"),
        "run A's draft was not submitted as run B's answer:\n{second}"
    );

    // Closing the pane drops the text; reopening the same question shows an
    // empty field, not the draft from before the close.
    click(cx, "flow-answer-field");
    cx.simulate_input("draft for run b");
    settle(cx);
    click(cx, "flow-run-back");
    click(cx, "flow-card-repo-a-run-b");
    let draft = page.read_with(cx, |page, cx| page.answer_draft_for_probe(cx));
    assert!(
        draft.is_empty(),
        "closing the pane clears the draft: {draft:?}"
    );

    // The text typed for the question it belongs to is still written.
    click(cx, "flow-answer-field");
    cx.simulate_input("answer for run b");
    settle(cx);
    click(cx, "flow-answer-submit");
    let second = std::fs::read_to_string(question_file("run-b")).expect("run B's question");
    assert!(
        second.contains("answer: answer for run b") && second.contains("state: answered"),
        "the answer written is the one typed for this question:\n{second}"
    );
    let first = std::fs::read_to_string(question_file("run-a")).expect("run A's question");
    assert!(
        first.contains("state: open") && !first.contains("answer:"),
        "run A's question is untouched:\n{first}"
    );

    cleanup(home);
}

/// The ⋯ menu's `Copy run id` keycap is honest: the column really answers `C`
/// with the cursor's run id on the clipboard.
#[gpui_kit::gpui::test]
fn c_copies_the_cursors_run_id(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("copy-key");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-copy", "ready-for-agent", "Copy me", "Body.");
    seed_run(
        &repo,
        "run-copy",
        "running",
        "code",
        &[("code", "-", 1, "running")],
    );

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);
    let focus = page.read_with(cx, |page, _| page.board_focus_handle());
    cx.update(|window, cx| window.focus(&focus, cx));
    settle(cx);

    cx.simulate_keystrokes("c");
    settle(cx);
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("run-copy"));

    let _ = std::fs::remove_dir_all(&home);
}

/// A run whose step could not start because warp-agent's door is missing is a
/// warning about the environment, not a person's turn: it shows the engine's
/// reason and Resume instead of the Waiting on you focus.
#[gpui_kit::gpui::test]
fn a_door_wait_shows_a_warning_with_the_engine_reason(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("door-warning");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-door", "ready-for-agent", "Door wait", "Body.");
    let dir = issue_dir(&repo, "run-door");
    std::fs::write(
        dir.join("run.md"),
        "---\nissue: run-door\nworkflow: implement\nrevision: 1\nstatus: waiting\n\
         waiting_for: warp-agent\nmax_attempts: 3\nstarted: 2026-11-21 11:00\n\
         updated: 2026-11-21 12:00\n---\n\n\
         # Run: implement\n\n## Log\n\n| Step | Task | Attempt | Outcome | At |\n\
         | --- | --- | --- | --- | --- |\n\n\
         **Run stopped:** waiting for the warp-agent door: the door endpoint file \
         /home/test/.warp/agent/ipc.token is missing or empty\n",
    )
    .expect("run.md");

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    let run = page.read_with(cx, |page, _| {
        page.snapshot_for_probe()
            .runs()
            .find(|run| run.key.id == "run-door")
            .cloned()
            .expect("the scan sees the waiting run")
    });
    assert!(run.waiting_for_door);
    assert_eq!(
        run.column,
        Column::Running,
        "the warning stays out of the attention lanes"
    );
    assert!(
        cx.debug_bounds("flow-card-edge-repo-a-run-door").is_none(),
        "the card takes no attention edge"
    );

    click(cx, "flow-card-repo-a-run-door");
    settle(cx);
    assert!(cx.debug_bounds("flow-run").is_some());
    assert!(
        cx.debug_bounds("flow-run-warning").is_some(),
        "the door wait is drawn as a warning card"
    );
    assert!(
        cx.debug_bounds("flow-run-warning-reason").is_some(),
        "the warning carries the engine's own reason"
    );
    assert!(cx.debug_bounds("flow-run-focus-waiting").is_none());
    assert!(
        cx.debug_bounds("flow-run-focus-resume").is_some(),
        "Resume starts the headless companion on demand and continues the run"
    );
    assert!(
        cx.update(|window, _| window
            .try_find_by_label("Warp Agent headless runtime is unavailable")
            .is_some()),
        "the warning names the headless runtime"
    );
    assert!(
        cx.update(|window, _| window
            .try_find_by_label(
                "The run waits for the headless Warp Agent runtime. Resume starts the \
                 registered `warp-agent-cli` on demand; if the runtime is stopped, run \
                 `warp-agent-cli start`, or update/reinstall Warp Agent if the companion \
                 is missing or old, then Resume."
            )
            .is_some()),
        "the guidance names the companion autostart and the CLI repair path"
    );
    assert!(
        cx.update(|window, _| window
            .try_find_by_label("Warp Agent is not running")
            .is_none()),
        "the warning no longer says the GUI must be running"
    );

    cleanup(home);
}

/// The running band's Next step line is one step id, not the id followed by
/// its own kind word: a cleanup step reads `Next step cleanup`, never
/// `Next step cleanup cleanup`.
#[gpui_kit::gpui::test]
fn the_next_step_band_names_one_step_id_without_repeating_its_kind(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("next-step");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-next", "running", "Next step", "Body.");
    seed_run(
        &repo,
        "run-next",
        "running",
        "merge",
        &[("merge", "01", 1, "running")],
    );
    seed_workflow(
        &repo,
        "run-next",
        "[[step]]\nid = \"merge\"\nkind = \"merge\"\nper_task = true\n\n\
         [[step]]\nid = \"cleanup\"\nkind = \"cleanup\"\nper_task = false\n\
         depends_on = [\"merge\"]\n",
    );
    seed_task(
        &repo,
        "run-next",
        1,
        "First task",
        "ready-for-agent",
        "None",
    );

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-next");

    assert!(cx.debug_bounds("flow-run-focus-running").is_some());
    let labels = cx.update(|window, _| {
        window
            .elements()
            .into_iter()
            .filter_map(|element| element.label().map(str::to_owned))
            .collect::<Vec<String>>()
    });
    assert!(
        labels.iter().any(|label| label == "Next step: cleanup"),
        "the Next step line names the cleanup step once: {labels:?}"
    );
    assert!(
        labels
            .iter()
            .all(|label| !label.contains("cleanup cleanup")),
        "the step id is not followed by its own kind word: {labels:?}"
    );

    cleanup(home);
}
