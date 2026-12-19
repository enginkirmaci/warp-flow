//! Headless probes for the run screen: the step bands and task lanes, the task
//! dependency strip's levels, answering a select question through the file
//! protocol, and Back returning to the board with the run still selected.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use gpui::{Modifiers, Point, TestAppContext, VisualTestContext, WindowHandle, px, size};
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
    (handle, page.expect("the window entity exists"))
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
fn the_run_screen_shows_the_harness_sessions_newest_last(cx: &mut TestAppContext) {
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
    assert!(cx.debug_bounds("flow-run-sessions").is_some());

    // a session per step, in the order they settled: analyze first, code last
    assert!(cx.debug_bounds("flow-run-session-0").is_some());
    assert!(cx.debug_bounds("flow-run-session-1").is_some());
    // every session can be read whole, in the tab that lists the folder
    assert!(
        cx.debug_bounds("flow-run-session-0-read").is_some(),
        "the session card offers its record"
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
fn the_run_screen_draws_a_step_row_and_a_lane_cell_per_task(cx: &mut TestAppContext) {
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
        cx.debug_bounds("flow-board").is_some(),
        "the run column stays beside the run, the board read downwards"
    );
    assert!(
        cx.debug_bounds("flow-run-workflow-note").is_none(),
        "a readable workflow.toml needs no fallback note"
    );

    // One band per workflow step, in topological order.
    for step in ["analyze", "code", "test"] {
        let name = format!("flow-run-step-{step}");
        assert!(
            cx.debug_bounds(selector(&name)).is_some(),
            "step {step} has a band"
        );
    }
    // One lane per task under the per_task step, and none under a single step.
    for number in 1..=3 {
        let name = format!("flow-run-lane-code-{number:02}");
        assert!(
            cx.debug_bounds(selector(&name)).is_some(),
            "task {number:02} has a code lane"
        );
    }
    assert!(
        cx.debug_bounds("flow-run-lane-analyze-01").is_none(),
        "a single step has no task lanes"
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

/// The workflow card is one matrix: a header of task columns carried once and
/// one compact row per step, where each `per_task` step used to hang a 36 px
/// lane under its 44 px band for every task.
#[gpui_kit::gpui::test]
fn the_workflow_is_one_matrix_with_tasks_across_and_steps_down(cx: &mut TestAppContext) {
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

    // The task header: one column per task, carrying the number once.
    let head = bounds(cx, "flow-run-matrix-head");
    for number in 1..=3 {
        let name = format!("flow-run-matrix-task-{number:02}");
        assert!(
            cx.debug_bounds(selector(&name)).is_some(),
            "task {number:02} has a header column"
        );
    }

    // One compact row per step, stacked in workflow order under the header.
    let analyze = bounds(cx, "flow-run-step-analyze");
    let code = bounds(cx, "flow-run-step-code");
    let review = bounds(cx, "flow-run-step-review");
    let test = bounds(cx, "flow-run-step-test");
    assert!(
        head.origin.y + head.size.height <= analyze.origin.y + px(1.),
        "the header sits over the first step row"
    );
    for (name, row) in [
        ("analyze", analyze),
        ("code", code),
        ("review", review),
        ("test", test),
    ] {
        assert!(
            row.size.height <= px(theme::scaled(30.)),
            "step {name}'s row is one compact line, not a band plus lanes: {:?}",
            row.size.height
        );
    }
    assert!(
        analyze.origin.y + analyze.size.height <= code.origin.y + px(1.)
            && code.origin.y + code.size.height <= review.origin.y + px(1.)
            && review.origin.y + review.size.height <= test.origin.y + px(1.),
        "the rows stack in workflow order"
    );

    // A per-task step carries one cell per task, aligned under its column; a
    // step that runs once keeps its single state pill instead.
    let code_01 = bounds(cx, "flow-run-lane-code-01");
    let review_01 = bounds(cx, "flow-run-lane-review-01");
    assert!(
        (code_01.origin.x - review_01.origin.x).abs() <= px(1.),
        "task 01 is one column across the steps"
    );
    assert!(
        review_01.origin.y > code_01.origin.y,
        "the later step's cell sits below the earlier one"
    );
    assert!(
        code_01.size.width <= px(theme::scaled(28.)),
        "a lane cell is a small square: {:?}",
        code_01.size
    );
    assert!(
        cx.debug_bounds("flow-run-state-code-01").is_some(),
        "the cell carries its state element"
    );
    assert!(
        cx.debug_bounds("flow-run-state-code").is_none(),
        "a per-task step has cells, not an aggregate pill"
    );
    assert!(
        cx.debug_bounds("flow-run-state-test").is_some(),
        "a step that runs once keeps its state pill"
    );
    let card = bounds(cx, "flow-run-workflow");
    let last = bounds(cx, "flow-run-lane-code-03");
    assert!(
        last.origin.x + last.size.width <= card.origin.x + card.size.width + px(1.),
        "the last task's cell stays inside the workflow card"
    );

    cleanup(home);
}

/// A `per_task` step in a run whose plan has not written its task files yet:
/// the row stays, the matrix has no columns, and one note says why.
#[gpui_kit::gpui::test]
fn a_per_task_step_with_no_task_files_has_no_matrix_columns(cx: &mut TestAppContext) {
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
        cx.debug_bounds("flow-run-step-plan").is_some()
            && cx.debug_bounds("flow-run-step-code").is_some(),
        "both step rows still draw"
    );
    assert!(
        cx.debug_bounds("flow-run-matrix-head").is_none(),
        "no tasks means no task columns"
    );
    assert!(
        cx.debug_bounds("flow-run-matrix-note").is_some(),
        "one note says why the per-task row carries no cells"
    );
    assert!(
        cx.debug_bounds("flow-run-lane-code-01").is_none(),
        "no cell is invented for a task that does not exist"
    );

    cleanup(home);
}

/// A run with more tasks than a titled column fits: the columns shrink to their
/// floor and the cells stay inside the reading column, in task order, with no
/// horizontal scroll to trap the wheel.
#[gpui_kit::gpui::test]
fn a_many_task_run_shrinks_the_columns_instead_of_overflowing(cx: &mut TestAppContext) {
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

    let card = bounds(cx, "flow-run-workflow");
    let mut previous: Option<gpui::Bounds<gpui::Pixels>> = None;
    for number in 1..=10 {
        let name = format!("flow-run-lane-code-{number:02}");
        let cell = bounds(cx, selector(&name));
        assert!(
            cell.origin.x >= card.origin.x
                && cell.origin.x + cell.size.width <= card.origin.x + card.size.width + px(1.),
            "task {number:02}'s cell stays inside the workflow card"
        );
        if let Some(previous) = previous {
            assert!(
                previous.origin.x + previous.size.width <= cell.origin.x + px(1.),
                "task {number:02}'s cell comes after task {:02}'s",
                number - 1
            );
        }
        previous = Some(cell);
    }
    assert!(
        cx.debug_bounds("flow-run-matrix-task-10").is_some(),
        "the tenth task still has its header column"
    );

    cleanup(home);
}

/// The shipped template: twelve steps, seven of them per task, over five tasks.
/// The matrix is one row per step — twelve rows and a header, about eight of the
/// old 44 px band rows tall — where the bands and their 35 lane rows were forty.
#[gpui_kit::gpui::test]
fn twelve_steps_over_five_tasks_fit_in_about_eight_band_rows(cx: &mut TestAppContext) {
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

    // One row per step, in workflow order, with no lane row in between.
    let mut previous: Option<gpui::Bounds<gpui::Pixels>> = None;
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
        let name = format!("flow-run-step-{step}");
        let row = bounds(cx, selector(&name));
        assert!(
            row.size.height <= px(theme::scaled(30.)),
            "step {step} is one compact row: {:?}",
            row.size.height
        );
        if let Some(previous) = previous {
            let gap = row.origin.y - (previous.origin.y + previous.size.height);
            assert!(
                gap.abs() <= px(1.),
                "no lane rows sit between {step} and the step above it: {gap:?}"
            );
        }
        previous = Some(row);
    }

    // Every task has its column once and a merge cell under it.
    for number in 1..=5 {
        let column = format!("flow-run-matrix-task-{number:02}");
        assert!(
            cx.debug_bounds(selector(&column)).is_some(),
            "task {number:02} has its header column"
        );
        let cell = format!("flow-run-lane-merge-{number:02}");
        assert!(
            cx.debug_bounds(selector(&cell)).is_some(),
            "task {number:02} has a merge cell"
        );
    }

    // The matrix is a header plus twelve rows: about eight 44 px band rows.
    let head = bounds(cx, "flow-run-matrix-head");
    let last = previous.expect("twelve step rows were measured");
    let matrix_height = last.origin.y + last.size.height - head.origin.y;
    assert!(
        matrix_height <= px(theme::scaled(44. * 8.)),
        "twelve steps fit in about eight band rows, not forty: {matrix_height:?}"
    );
    let card = bounds(cx, "flow-run-workflow");
    let last_cell = bounds(cx, "flow-run-lane-merge-05");
    assert!(
        last_cell.origin.x + last_cell.size.width <= card.origin.x + card.size.width + px(1.),
        "the fifth task's cell stays inside the workflow card"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_task_strip_orders_tasks_by_blocker_level(cx: &mut TestAppContext) {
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

    let (handle, _page) = open_app(cx, vec![repo]);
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

    let level0 = bounds(cx, "flow-run-level-0");
    let level1 = bounds(cx, "flow-run-level-1");
    let task1 = bounds(cx, "flow-run-task-01");
    let task2 = bounds(cx, "flow-run-task-02");
    let task3 = bounds(cx, "flow-run-task-03");
    assert!(
        level1.origin.x > level0.origin.x + level0.size.width - px(1.),
        "the blocked class starts after the independent class"
    );
    assert!(
        task1.origin.x < task2.origin.x,
        "independent tasks keep task order inside their level"
    );
    assert!(
        task3.origin.x >= level1.origin.x
            && task3.origin.x + task3.size.width <= level1.origin.x + level1.size.width + px(1.),
        "task 03 sits inside the second level"
    );
    assert!(
        cx.debug_bounds("flow-run-parallel-0").is_some(),
        "two independent tasks are joined by ∥"
    );
    assert!(
        cx.debug_bounds("flow-run-arrow-1").is_some(),
        "the second level is introduced by →"
    );
    assert!(
        cx.debug_bounds("flow-run-task-rule").is_some(),
        "the strip states the blocker rule in words"
    );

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
        "an approve question offers Yes"
    );
    assert!(
        cx.debug_bounds("flow-answer-no").is_some(),
        "an approve question offers No"
    );
    click(cx, "flow-answer-yes");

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
