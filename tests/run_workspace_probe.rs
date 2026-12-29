//! Headless probes for the Run tab's workspace frame: the resizable 60/40
//! main/Steps split, the pinned-workflow rail, step selection and history, and
//! the state-focus cards that read the real record.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use gpui::{
    Modifiers, MouseButton, Point, Role, SharedString, TestAppContext, VisualTestContext,
    WindowHandle, px, size,
};
use gpui_kit::test::TestQueryExt as _;
use gpui_kit::test::TestWindowExt as _;
use warp_flow::app::Launch;
use warp_flow::host::{Driver, Host};
use warp_flow::store;
use warp_flow::theme;
use warp_flow::ui::screens::Screen;
use warp_flow::ui::window::{FlowApp, Section};
use warp_flow_core::evidence::StepEvidence;

/// `HOME` is process-global and the settings document resolves from it, so the
/// scenarios take turns on one lock.
static HOME_LOCK: Mutex<()> = Mutex::new(());

fn hold_home() -> MutexGuard<'static, ()> {
    HOME_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn scratch_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!(
        "warpflow-workspace-probe-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: every probe holds HOME_LOCK for its whole scenario.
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

/// One run record whose log rows carry explicit, real timestamps.
fn seed_run(
    repo: &Path,
    id: &str,
    status: &str,
    step: &str,
    rows: &[(&str, &str, u32, &str, &str)],
) {
    let dir = issue_dir(repo, id);
    let mut body = format!(
        "# Run: implement\n\n**Issue:** `{id}`\n\n**Workflow:** `implement` revision 7\n\n\
         ## Log\n\n| Step | Task | Attempt | Outcome | At |\n\
         | --- | --- | --- | --- | --- |\n"
    );
    for (row_step, task, attempt, outcome, at) in rows {
        body.push_str(&format!(
            "| {row_step} | {task} | {attempt} | {outcome} | {at} |\n"
        ));
    }
    std::fs::write(
        dir.join("run.md"),
        format!(
            "---\nissue: {id}\nworkflow: implement\nrevision: 7\nstep: {step}\n\
             status: {status}\nstarted: 2026-11-21T11:00:00Z\nupdated: 2026-11-21T12:00:00Z\n---\n{body}"
        ),
    )
    .expect("run.md");
}

fn seed_workflow(repo: &Path, id: &str, steps: &str) {
    let dir = issue_dir(repo, id);
    std::fs::write(
        warp_flow_core::layout::pinned_workflow(&dir),
        format!("schema = 3\nname = \"implement\"\nrevision = 7\n\n{steps}"),
    )
    .expect("workflow.toml");
}

/// Rename a seeded run's recorded/pinned workflow so Template matching sees a
/// named repository flow rather than the default `implement` record.
fn set_run_workflow_name(repo: &Path, id: &str, name: &str) {
    let dir = issue_dir(repo, id);
    let run_path = dir.join("run.md");
    let text = std::fs::read_to_string(&run_path).expect("run.md");
    let text = text
        .replace("workflow: implement", &format!("workflow: {name}"))
        .replace(
            "**Workflow:** `implement`",
            &format!("**Workflow:** `{name}`"),
        );
    std::fs::write(&run_path, text).expect("run.md");
    let pinned = warp_flow_core::layout::pinned_workflow(&dir);
    let text = std::fs::read_to_string(&pinned).expect("workflow.toml");
    std::fs::write(
        &pinned,
        text.replacen("name = \"implement\"", &format!("name = \"{name}\""), 1),
    )
    .expect("workflow.toml");
}

fn seed_task(repo: &Path, id: &str, number: u32, title: &str) {
    let dir = issue_dir(repo, id);
    let issues = dir.join("issues");
    std::fs::create_dir_all(&issues).expect("issues folder");
    std::fs::write(
        issues.join(format!("{number:02}-task.md")),
        format!(
            "# {number:02}: {title}\n\n\
             **What to build:** one paragraph.\n\
             **Blocked by:** None\n\
             **Status:** ready-for-agent\n\
             **Category:** feature\n\n\
             - [ ] Acceptance criterion\n"
        ),
    )
    .expect("task file");
}

fn seed_question(repo: &Path, id: &str, number: u32, kind: &str, asked_by: &str, title: &str) {
    let dir = issue_dir(repo, id);
    let questions = dir.join("questions");
    std::fs::create_dir_all(&questions).expect("questions folder");
    std::fs::write(
        questions.join(format!("{number:02}.md")),
        format!(
            "---\nkind: {kind}\noptions: yes, no\nasked_by: {asked_by}\nstate: open\n---\n\n\
             # Question {number:02}: {title}\n\nPick the one that keeps the probe honest.\n"
        ),
    )
    .expect("question file");
}

fn seed_session(repo: &Path, id: &str, name: &str, step: &str, attempt: u32, text: &str) {
    let dir = issue_dir(repo, id).join("sessions");
    std::fs::create_dir_all(&dir).expect("sessions folder");
    std::fs::write(
        dir.join(name),
        format!(
            "---\nsession: ses_{step}\nharness: opencode\nstep: {step}\nattempt: {attempt}\n\
             status: done\nupdated: 2026-11-21T12:05:30Z\n---\n\n# Session: {step}\n\n{text}\n"
        ),
    )
    .expect("session file");
}

#[expect(
    clippy::too_many_arguments,
    reason = "a probe seeds one repair record field by field; one call reads better than a builder"
)]
fn seed_repair(
    repo: &Path,
    id: &str,
    number: u32,
    step: &str,
    attempt: u32,
    of: u32,
    outcome: &str,
    at: &str,
    summary: &str,
) {
    let dir = issue_dir(repo, id).join("repairs");
    std::fs::create_dir_all(&dir).expect("repairs folder");
    std::fs::write(
        dir.join(format!("{number:02}.md")),
        format!(
            "---\nstep: {step}\nattempt: {attempt}\nof: {of}\noutcome: {outcome}\nat: {at}\n---\n\n\
             # Repair {number:02}\n\n{summary}\n"
        ),
    )
    .expect("repair file");
}

fn run_git(dir: &Path, args: &[&str]) {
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

/// The shipped result shape: a closing report, the result gate and cleanup.
const RESULT_WORKFLOW: &str = "[[step]]\nid = \"summary\"\nkind = \"harness\"\nskill = \"summary\"\n\
     produces = \"summary.md\"\n\n\
     [[step]]\nid = \"approve-result\"\nkind = \"question\"\ndepends_on = [\"summary\"]\n\n\
     [[step]]\nid = \"cleanup\"\nkind = \"cleanup\"\ndepends_on = [\"approve-result\"]\n";

/// One run record whose result is durably on hold, with the engine's stop note.
fn seed_held_run(
    repo: &Path,
    id: &str,
    status: &str,
    step: &str,
    rows: &[(&str, &str, u32, &str, &str)],
) {
    let dir = issue_dir(repo, id);
    let mut body = format!(
        "# Run: implement\n\n**Issue:** `{id}`\n\n**Workflow:** `implement` revision 7\n\n\
         ## Log\n\n| Step | Task | Attempt | Outcome | At |\n\
         | --- | --- | --- | --- | --- |\n"
    );
    for (row_step, task, attempt, outcome, at) in rows {
        body.push_str(&format!(
            "| {row_step} | {task} | {attempt} | {outcome} | {at} |\n"
        ));
    }
    body.push_str(
        "\n**Run stopped:** result held at `approve-result`; approve the held result to continue to cleanup\n",
    );
    std::fs::write(
        dir.join("run.md"),
        format!(
            "---\nissue: {id}\nworkflow: implement\nrevision: 7\nstep: {step}\n\
             status: {status}\nheld_result: true\nmax_attempts: 4\n\
             started: 2026-11-21T11:00:00Z\nupdated: 2026-11-21T12:00:00Z\n---\n{body}"
        ),
    )
    .expect("run.md");
}

/// A committed repository whose result is durably held: the approve-result
/// `no` was consumed, `held_result: true` is recorded, cleanup has not started
/// and the merged task's branch still exists.
fn seed_held_repo(home: &Path) -> PathBuf {
    let repo = home.join("repo-held");
    std::fs::create_dir_all(repo.join("src")).expect("repository folder");
    run_git(&repo, &["init", "--initial-branch=main", "--quiet"]);
    run_git(&repo, &["config", "user.email", "probe@example.com"]);
    run_git(&repo, &["config", "user.name", "UI Probe"]);
    run_git(&repo, &["config", "commit.gpgsign", "false"]);
    std::fs::write(repo.join("src/lib.rs"), "alpha\n").expect("main's file");

    let issue = repo.join(".scratch/demo");
    std::fs::create_dir_all(issue.join("questions")).expect("questions folder");
    std::fs::create_dir_all(issue.join("issues")).expect("issues folder");
    std::fs::write(
        issue.join("spec.md"),
        "---\nstatus: ready-for-agent\n---\n\n# Held run\n\nBody.\n",
    )
    .expect("spec.md");
    std::fs::write(issue.join("summary.md"), "# Summary\n\nOne landed task.\n")
        .expect("summary.md");
    std::fs::write(
        warp_flow_core::layout::pinned_workflow(&issue),
        format!("schema = 3\nname = \"implement\"\nrevision = 7\n\n{RESULT_WORKFLOW}"),
    )
    .expect("workflow.toml");
    std::fs::write(
        issue.join("issues/01-demo.md"),
        "# 01: Demo\n\n**What to build:** the first task.\n**Blocked by:** None\n\
         **Status:** resolved\n**Category:** feature\n**Branch:** agent/01-demo\n\n\
         - [x] Acceptance criterion\n",
    )
    .expect("task file");
    std::fs::write(
        issue.join("questions/01.md"),
        "---\nkind: approve\noptions: yes, no\nasked_by: approve-result\n\
         state: consumed\nanswer: no\n---\n\n# Question 01: Approve the result?\n",
    )
    .expect("consumed question");
    seed_held_run(
        &repo,
        "demo",
        "blocked",
        "approve-result",
        &[
            ("summary", "-", 1, "done", "2026-11-21T12:00:00Z"),
            ("approve-result", "-", 1, "waiting", "2026-11-21T12:02:00Z"),
            ("approve-result", "-", 1, "held", "2026-11-21T12:03:00Z"),
        ],
    );
    run_git(&repo, &["add", "-A"]);
    run_git(&repo, &["commit", "--quiet", "-m", "the held fixture"]);

    run_git(&repo, &["checkout", "-b", "agent/01-demo"]);
    std::fs::write(repo.join("src/lib.rs"), "alpha\nbeta\n").expect("branch file");
    run_git(&repo, &["add", "-A"]);
    run_git(&repo, &["commit", "--quiet", "-m", "the task's work"]);
    run_git(&repo, &["checkout", "main"]);
    repo
}

/// A driver that stops immediately: a review action is applied by the real
/// engine before the continuation driver runs, so the UI probe never reaches
/// warp-agent's door.
struct ProbeDriver;

impl Driver for ProbeDriver {
    fn run(&mut self) -> warp_flow_core::Result<warp_flow_core::run::RunStatus> {
        Ok(warp_flow_core::run::RunStatus::Blocked)
    }
}

fn probe_host() -> Arc<Host> {
    Arc::new(Host::with_factory(|_| Ok(Box::new(ProbeDriver))))
}

fn open_probe_app(
    cx: &mut TestAppContext,
    repos: Vec<PathBuf>,
) -> (WindowHandle<FlowApp>, gpui::Entity<FlowApp>) {
    let mut page = None;
    let handle = cx.open_window(size(px(1500.), px(1000.)), |window, cx| {
        let app = FlowApp::with_host(Launch { repos }, probe_host(), window, cx);
        page = Some(cx.entity());
        app
    });
    (handle, page.expect("the window entity exists"))
}

fn open_app(
    cx: &mut TestAppContext,
    repos: Vec<PathBuf>,
) -> (WindowHandle<FlowApp>, gpui::Entity<FlowApp>) {
    let mut page = None;
    let handle = cx.open_window(size(px(1500.), px(1000.)), |window, cx| {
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

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));
    }
}

/// Paint the frame the state has right now, without running the executor: the
/// triage band's background `spec.md` read is an executor task, so it is still
/// in flight and the frame is exactly what a person sees first.
fn paint(cx: &mut VisualTestContext) {
    cx.update(|window, cx| drop(window.draw(cx)));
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

/// Open the phase group holding `step` when the design's default left it
/// folded (Plan and Close fold unless they hold the current step).
fn reveal_rail_step(cx: &mut VisualTestContext, group: &str, step: &str) {
    let step_selector = format!("flow-rail-step-{step}");
    if cx.debug_bounds(selector(&step_selector)).is_none() {
        click(cx, &format!("flow-rail-group-{group}"));
    }
}

/// Open a card whose lane is off screen at the probe's 1500 px width.
///
/// With no run open the board fills the detail pane, and the right-hand lanes
/// need a horizontal scroll. Walking the board's cursor from the last card
/// leftwards uses the real keyboard path and reveals each card before Enter
/// opens it.
fn open_card_from_end(cx: &mut VisualTestContext, page: &gpui::Entity<FlowApp>, lefts: usize) {
    let focus = page.read_with(cx, |page, _| page.board_focus_handle());
    cx.update(|window, cx| window.focus(&focus, cx));
    settle(cx);
    cx.simulate_keystrokes("end");
    for _ in 0..lefts {
        cx.simulate_keystrokes("left");
    }
    cx.simulate_keystrokes("enter");
    settle(cx);
}

fn drag(cx: &mut VisualTestContext, from: Point<gpui::Pixels>, to: Point<gpui::Pixels>) {
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    settle(cx);
    cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::default());
    settle(cx);
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    settle(cx);
}

fn ratio_of(cx: &mut VisualTestContext, page: &gpui::Entity<FlowApp>) -> f32 {
    page.read_with(cx, |page, _| page.view_state_for_probe().rail_ratio())
}

fn selected_step(cx: &mut VisualTestContext, page: &gpui::Entity<FlowApp>) -> Option<String> {
    page.read_with(cx, |page, _| {
        let key = page.selected_run_for_probe()?;
        page.view_state_for_probe()
            .selected_step(key)
            .map(str::to_owned)
    })
}

fn history_len(cx: &mut VisualTestContext, page: &gpui::Entity<FlowApp>) -> usize {
    page.read_with(cx, |page, _| page.history_len_for_probe())
}

/// The rail fraction the live bounds show: rail width over main + separator +
/// rail, which is the whole Run tab body.
fn bounded_ratio(cx: &mut VisualTestContext) -> f32 {
    let main = bounds(cx, "flow-run-scroll");
    let separator = bounds(cx, "flow-rail-separator");
    let rail = bounds(cx, "flow-run-rail");
    let total =
        f32::from(main.size.width) + f32::from(separator.size.width) + f32::from(rail.size.width);
    f32::from(rail.size.width) / total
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

fn has_label_containing(cx: &mut VisualTestContext, needle: &str) -> bool {
    labels(cx).iter().any(|label| label.contains(needle))
}

fn advance_scan(cx: &mut VisualTestContext) {
    cx.executor()
        .advance_clock(store::POLL_INTERVAL + Duration::from_millis(1));
    settle(cx);
}

/// Advance the host poll and paint until `name` is in the frame.
fn pump_until_bounds(cx: &mut VisualTestContext, name: &str, what: &str) {
    let selector = selector(name);
    let deadline = Instant::now() + Duration::from_secs(10);
    while cx.debug_bounds(selector).is_none() {
        cx.executor().advance_clock(warp_flow::host::POLL_INTERVAL);
        settle(cx);
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The standard structural workflow: a Plan question, a per-task Build, a
/// per-task gate Verify, a Merge with both named repairs, and a Close chain.
const PHASED_WORKFLOW: &str = "[[step]]\nid = \"draft\"\nkind = \"harness\"\nskill = \"analyze\"\n\
     produces = \"spec.md\"\n\n\
     [[step]]\nid = \"sign-off\"\nkind = \"question\"\n\n\
     [[step]]\nid = \"build-all\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n\n\
     [[step]]\nid = \"lint\"\nkind = \"gate\"\ncommand = \"cargo clippy\"\nper_task = true\n\n\
     [[step]]\nid = \"unit\"\nkind = \"gate\"\ncommand = \"cargo test\"\nper_task = true\n\n\
     [[step]]\nid = \"off\"\nkind = \"gate\"\nenabled = false\ncommand = \"true\"\nper_task = true\n\n\
     [[step]]\nid = \"docs\"\nkind = \"gate\"\ncommand = \"cargo doc\"\nper_task = false\n\
     depends_on = [\"unit\"]\n\n\
     [[step]]\nid = \"land\"\nkind = \"merge\"\nper_task = true\n\
     on_conflict = \"resolve\"\n on_gate_failed = \"mend\"\n\n\
     [[step]]\nid = \"resolve\"\nkind = \"harness\"\nskill = \"merge-conflict\"\nper_task = true\n\
     depends_on = [\"land\"]\n\n\
     [[step]]\nid = \"mend\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n\
     depends_on = [\"land\"]\n\n\
     [[step]]\nid = \"report\"\nkind = \"harness\"\nskill = \"summary\"\n\
     depends_on = [\"land\"]\n produces = \"summary.md\"\n\n\
     [[step]]\nid = \"confirm\"\nkind = \"question\"\ndepends_on = [\"report\"]\n\n\
     [[step]]\nid = \"tidy\"\nkind = \"cleanup\"\ndepends_on = [\"confirm\"]\n";

/// The graph rail's pinned workflow: a chain with a done step, a running
/// per-task step, a gate not run yet, an open question and a disabled gate.
const GRAPH_RAIL_WORKFLOW: &str = "[[step]]\nid = \"draft\"\nkind = \"harness\"\nskill = \"analyze\"\n\n\
     [[step]]\nid = \"build\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n\n\
     [[step]]\nid = \"check\"\nkind = \"gate\"\ncommand = \"cargo test\"\n\
     depends_on = [\"build\"]\n\n\
     [[step]]\nid = \"sign-off\"\nkind = \"question\"\ndepends_on = [\"check\"]\n\n\
     [[step]]\nid = \"off\"\nkind = \"gate\"\nenabled = false\ncommand = \"true\"\n\
     depends_on = [\"sign-off\"]\n";

#[gpui_kit::gpui::test]
fn the_run_tab_is_a_sixty_forty_split_with_a_sticky_full_height_rail(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("split");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-split", "ready-for-agent", "Split", "Body.");
    seed_run(
        &repo,
        "run-split",
        "running",
        "code",
        &[
            ("draft", "-", 1, "done", "2026-11-21T12:00:00Z"),
            ("code", "01", 1, "running", "2026-11-21T12:05:00Z"),
        ],
    );
    seed_workflow(
        &repo,
        "run-split",
        "[[step]]\nid = \"draft\"\nkind = \"harness\"\nskill = \"analyze\"\nproduces = \"spec.md\"\n\n\
         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n\n\
         [[step]]\nid = \"verify\"\nkind = \"gate\"\ncommand = \"cargo test\"\nper_task = true\n\
         depends_on = [\"code\"]\n",
    );
    seed_task(&repo, "run-split", 1, "The task");

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-split");

    assert!(cx.debug_bounds("flow-run").is_some());
    assert!(cx.debug_bounds("flow-run-rail").is_some());
    assert!(
        cx.debug_bounds("flow-run-workflow").is_some(),
        "the rail owns the Run screen's workflow selector"
    );
    assert!(
        cx.debug_bounds("flow-rail-mode").is_some()
            && cx.debug_bounds("flow-rail-mode-workflow").is_some()
            && cx.debug_bounds("flow-rail-mode-steps").is_some()
            && cx.debug_bounds("flow-rail-mode-timeline").is_some(),
        "the rail header carries the text segment for Steps, Flow and Time"
    );
    assert!(cx.debug_bounds("flow-run-workflow-note").is_none());
    for old in [
        "flow-run-matrix-head",
        "flow-run-matrix-task-01",
        "flow-run-lane-code-01",
        "flow-run-step-code",
    ] {
        assert!(
            cx.debug_bounds(old).is_none(),
            "the old matrix selector {old} is gone from the Run tab"
        );
    }

    let run = bounds(cx, "flow-run");
    let main = bounds(cx, "flow-run-scroll");
    let separator = bounds(cx, "flow-rail-separator");
    let rail = bounds(cx, "flow-run-rail");
    let total =
        f32::from(main.size.width) + f32::from(separator.size.width) + f32::from(rail.size.width);
    assert!(
        (total - f32::from(run.size.width)).abs() <= 1.5,
        "the split fills the detail width: {total} vs {}",
        f32::from(run.size.width)
    );
    assert!(
        (bounded_ratio(cx) - 0.40).abs() <= 0.02,
        "the rail starts at 40%: {}",
        bounded_ratio(cx)
    );
    assert_eq!(ratio_of(cx, &page), 0.40);

    assert!(
        (f32::from(rail.size.height) - f32::from(main.size.height)).abs() <= 1.0,
        "the rail fills the detail height beside the main column"
    );
    assert!(
        (f32::from(rail.origin.y + rail.size.height) - f32::from(run.origin.y + run.size.height))
            .abs()
            <= 1.5,
        "the rail reaches the bottom of the Run tab"
    );
    assert!(
        f32::from(main.origin.x + main.size.width) <= f32::from(separator.origin.x) + 1.0,
        "the main column ends at the separator"
    );
    assert!(
        f32::from(separator.origin.x + separator.size.width) <= f32::from(rail.origin.x) + 1.0,
        "the separator sits between the columns and never overlaps the rail"
    );
    assert!(
        (f32::from(separator.size.height) - f32::from(rail.size.height)).abs() <= 1.0,
        "the separator runs the full height of the rail"
    );

    let separator = cx.update(|window, _| window.find_by_label("Resize the Steps rail"));
    assert_eq!(separator.role(), Some(Role::Splitter));
    assert!(
        separator
            .numeric_value()
            .is_some_and(|value| (value - 40.0).abs() < 0.5),
        "the separator exposes the current rail fraction: {:?}",
        separator.numeric_value()
    );
    assert_eq!(separator.value(), Some("40%"));

    cleanup(home);
}

/// The split is a share of the detail actually drawn: when the Runs list
/// auto-folds below 1180 px the rail must not keep subtracting a width the
/// window is not laying out, and widening must restore the visible list and
/// the split together.
#[gpui_kit::gpui::test]
fn the_run_split_uses_the_effective_auto_folded_list_width(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("narrow-split");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(
        &repo,
        "run-narrow",
        "ready-for-agent",
        "Narrow split",
        "Body.",
    );
    seed_run(
        &repo,
        "run-narrow",
        "running",
        "code",
        &[("code", "01", 1, "running", "2026-11-21T12:05:00Z")],
    );
    seed_workflow(
        &repo,
        "run-narrow",
        "[[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n",
    );
    seed_task(&repo, "run-narrow", 1, "The task");

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);
    click(cx, "flow-card-repo-a-run-narrow");
    assert!(cx.debug_bounds("flow-run").is_some());
    assert!(
        cx.debug_bounds("flow-list").is_some(),
        "the Runs list is open"
    );
    assert!(
        (bounded_ratio(cx) - 0.40).abs() <= 0.02,
        "the visible list leaves the rail at 40% of the detail: {}",
        bounded_ratio(cx)
    );

    // Below 1180 px the list folds away, so the detail is wider by the list
    // width and the rail must be 40% of that wider detail.
    cx.simulate_resize(size(px(1179.), px(960.)));
    settle(cx);
    assert!(
        cx.debug_bounds("flow-list").is_none(),
        "the Runs list auto-folds below 1180 px"
    );
    let ratio = bounded_ratio(cx);
    assert!(
        (ratio - 0.40).abs() <= 0.02,
        "the auto-folded detail's rail is 40% of the width actually drawn, not a width \
         that subtracted the hidden list: {ratio}"
    );
    let run = bounds(cx, "flow-run");
    let main = bounds(cx, "flow-run-scroll");
    let separator = bounds(cx, "flow-rail-separator");
    let rail = bounds(cx, "flow-run-rail");
    let total =
        f32::from(main.size.width) + f32::from(separator.size.width) + f32::from(rail.size.width);
    assert!(
        (total - f32::from(run.size.width)).abs() <= 1.5,
        "the split fills the auto-folded detail width: {total} vs {}",
        f32::from(run.size.width)
    );

    // Widening restores the list and the split is a share of the narrower
    // detail again; the stored fraction never moved.
    cx.simulate_resize(size(px(1500.), px(960.)));
    settle(cx);
    assert!(
        cx.debug_bounds("flow-list").is_some(),
        "widening past 1180 px restores the Runs list"
    );
    let ratio = bounded_ratio(cx);
    assert!(
        (ratio - 0.40).abs() <= 0.02,
        "the visible list is subtracted again after widening: {ratio}"
    );
    assert!(
        (ratio_of(cx, &page) - 0.40).abs() < 0.001,
        "auto-fold and widening never rewrite the stored rail fraction"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_rail_toggles_between_steps_and_the_pinned_graph_with_real_node_states(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("graph-rail");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-graph", "ready-for-agent", "Graph rail", "Body.");
    seed_run(
        &repo,
        "run-graph",
        "running",
        "build@01",
        &[
            ("draft", "-", 1, "done", "2026-11-21T12:00:00Z"),
            ("build", "01", 1, "running", "2026-11-21T12:05:00Z"),
        ],
    );
    seed_workflow(&repo, "run-graph", GRAPH_RAIL_WORKFLOW);
    seed_task(&repo, "run-graph", 1, "The task");
    seed_question(&repo, "run-graph", 1, "approve", "sign-off", "Sign off?");

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);
    click(cx, "flow-card-repo-a-run-graph");
    assert_eq!(history_len(cx, &page), 1);

    // Steps is the default view and the toggle lives in the rail header.
    assert!(cx.debug_bounds("flow-rail-mode").is_some());
    assert!(cx.debug_bounds("flow-rail-list").is_some());
    assert!(cx.debug_bounds("flow-rail-graph").is_none());
    assert!(
        cx.debug_bounds("flow-rail-template").is_none(),
        "the Template action belongs to the Workflow rail header"
    );
    assert!(
        cx.debug_bounds("flow-nav-workflow").is_none(),
        "there is no top-level Workflow tab: the pinned graph is reached from the Run rail"
    );
    assert_eq!(
        cx.update(|window, _| window.within("flow-rail-mode").find_by_label("Flow").role()),
        Some(Role::Button),
        "the rail segment's Flow tab is a real button"
    );
    assert!(
        cx.update(|window, _| {
            window
                .within("flow-rail-mode")
                .try_find_by_label("Steps")
                .is_some_and(|item| item.role() == Some(Role::Button))
        }),
        "the rail segment's Steps tab stays visible while Steps is open"
    );

    // Workflow draws the pinned graph with the shared ui::graph layout.
    click(cx, "flow-rail-mode-workflow");
    assert_eq!(
        history_len(cx, &page),
        1,
        "the mode toggle is view state, not navigation"
    );
    assert!(cx.debug_bounds("flow-rail-graph-scroll").is_some());
    assert!(cx.debug_bounds("flow-rail-graph").is_some());
    assert!(cx.debug_bounds("flow-rail-list").is_none());
    assert!(
        cx.debug_bounds("flow-rail-step-draft").is_none(),
        "the graph replaces the step rows"
    );
    assert!(
        cx.debug_bounds("flow-rail-template").is_some(),
        "the Workflow rail header carries Template"
    );
    assert_eq!(
        cx.update(|window, _| window
            .within("flow-rail-mode")
            .find_by_label("Steps")
            .role()),
        Some(Role::Button),
        "the rail segment's Steps tab returns to Steps"
    );
    for id in ["draft", "build", "check", "sign-off", "off"] {
        let name = format!("flow-rail-node-{id}");
        assert!(
            cx.debug_bounds(selector(&name)).is_some(),
            "pinned graph step {id} is a node in the rail"
        );
    }

    // The node states are the run's real states, labelled like the rows.
    for (id, word) in [
        ("draft", "done"),
        ("build", "running"),
        ("check", "idle"),
        ("sign-off", "waiting on you"),
        ("off", "skipped"),
    ] {
        let state = cx.update(|window, _| window.find_by_label(&format!("{id}: {word}")));
        assert_eq!(
            state.role(),
            Some(Role::Status),
            "node {id} reports its real state {word}"
        );
        let name = format!("flow-rail-node-{id}-state");
        assert!(
            cx.debug_bounds(selector(&name)).is_some(),
            "node {id} draws its state"
        );
    }

    // The nodes sit at the shared ui::graph layout's size and spacing.
    let draft = bounds(cx, "flow-rail-node-draft");
    let build = bounds(cx, "flow-rail-node-build");
    assert!(
        (f32::from(draft.size.width) - warp_flow::ui::graph::NODE_W).abs() < 1.0,
        "the node is the shared layout's width"
    );
    let rank_step = f32::from(build.origin.y) - f32::from(draft.origin.y);
    assert!(
        (rank_step - (warp_flow::ui::graph::NODE_H + warp_flow::ui::graph::GAP_Y)).abs() < 1.0,
        "the node rows follow the shared layout's rank spacing: {rank_step}"
    );

    // The current step starts selected, and selecting a node selects the same
    // step in the main panel and pushes history like a row does.
    let build_node = cx.update(|window, _| window.find_by_label("Step build"));
    assert_eq!(build_node.role(), Some(Role::ListBoxOption));
    assert_eq!(build_node.selected(), Some(true));
    assert!(cx.debug_bounds("flow-rail-node-selected-build").is_some());
    click(cx, "flow-rail-node-draft");
    assert_eq!(history_len(cx, &page), 2);
    assert_eq!(selected_step(cx, &page).as_deref(), Some("draft"));
    assert!(cx.debug_bounds("flow-selected-step-draft").is_some());
    assert!(cx.debug_bounds("flow-selected-step-build").is_none());
    let draft_node = cx.update(|window, _| window.find_by_label("Step draft"));
    assert_eq!(draft_node.selected(), Some(true));
    assert!(cx.debug_bounds("flow-rail-node-selected-draft").is_some());
    assert!(cx.debug_bounds("flow-rail-node-selected-build").is_none());

    // Switching back to Steps preserves the selection.
    click(cx, "flow-rail-mode-steps");
    assert_eq!(history_len(cx, &page), 2);
    assert!(cx.debug_bounds("flow-rail-list").is_some());
    assert!(cx.debug_bounds("flow-rail-graph").is_none());
    assert_eq!(selected_step(cx, &page).as_deref(), Some("draft"));
    assert!(cx.debug_bounds("flow-selected-step-draft").is_some());
    reveal_rail_step(cx, "plan", "draft");
    let row = cx.update(|window, _| window.find_by_label("Step draft"));
    assert_eq!(row.selected(), Some(true));
    assert!(cx.debug_bounds("flow-rail-step-draft").is_some());

    // A row selection survives the switch back to Workflow too.
    click(cx, "flow-rail-step-check");
    assert_eq!(selected_step(cx, &page).as_deref(), Some("check"));
    let row_history = history_len(cx, &page);
    click(cx, "flow-rail-mode-workflow");
    assert_eq!(history_len(cx, &page), row_history);
    assert_eq!(selected_step(cx, &page).as_deref(), Some("check"));
    assert!(cx.debug_bounds("flow-selected-step-check").is_some());
    let check_node = cx.update(|window, _| window.find_by_label("Step check"));
    assert_eq!(check_node.selected(), Some(true));
    assert!(cx.debug_bounds("flow-rail-node-selected-check").is_some());

    // Switching through the text segment and back restores the graph view.
    click(cx, "flow-rail-mode-steps");
    assert!(cx.debug_bounds("flow-rail-list").is_some());
    assert!(cx.debug_bounds("flow-rail-graph").is_none());
    click(cx, "flow-rail-mode-workflow");
    assert!(cx.debug_bounds("flow-rail-graph").is_some());
    assert!(
        cx.debug_bounds("flow-rail-graph-scroll").is_some(),
        "returning to Flow restores the Workflow view"
    );
    let check_node = cx.update(|window, _| window.find_by_label("Step check"));
    assert_eq!(
        check_node.selected(),
        Some(true),
        "the selection survives collapse and restore"
    );

    // The rail is read-only: no editor controls or graph mutations exist.
    for control in [
        "flow-workflow-add",
        "flow-workflow-save",
        "flow-workflow-save-button",
    ] {
        assert!(
            cx.debug_bounds(control).is_none(),
            "the rail graph offers no editor control {control}"
        );
    }

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_workflow_rail_template_opens_the_repository_editor_and_back_restores_the_graph(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("graph-template");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(
        &repo,
        "run-graph-template",
        "ready-for-agent",
        "Graph template",
        "Body.",
    );
    seed_run(
        &repo,
        "run-graph-template",
        "running",
        "build@01",
        &[
            ("draft", "-", 1, "done", "2026-11-21T12:00:00Z"),
            ("build", "01", 1, "running", "2026-11-21T12:05:00Z"),
        ],
    );
    seed_workflow(&repo, "run-graph-template", GRAPH_RAIL_WORKFLOW);
    seed_task(&repo, "run-graph-template", 1, "The task");
    // The repository's own template is distinct from the pinned graph so the
    // probe proves Template opens the repository's workflow editor.
    std::fs::create_dir_all(warp_flow_core::layout::dir(&repo)).expect("flow folder");
    std::fs::write(
        warp_flow_core::layout::workflow_file(&repo),
        "schema = 3\nname = \"implement\"\nrevision = 9\n\n\
         [[step]]\nid = \"repo-only\"\nkind = \"harness\"\nskill = \"code\"\n",
    )
    .expect("repository template");

    let (handle, page) = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);
    click(cx, "flow-card-repo-a-run-graph-template");
    assert_eq!(history_len(cx, &page), 1);

    click(cx, "flow-rail-mode-workflow");
    click(cx, "flow-rail-node-draft");
    assert_eq!(history_len(cx, &page), 2);
    assert_eq!(selected_step(cx, &page).as_deref(), Some("draft"));
    let template = cx.update(|window, _| window.find_by_label("Open flow"));
    assert_eq!(template.role(), Some(Role::Button));

    click(cx, "flow-rail-template");
    page.read_with(cx, |page, _| {
        assert_eq!(page.section_for_probe(), Section::Repos);
        assert_eq!(
            page.screen_for_probe(),
            Some(Screen::Workflow),
            "Template opens the repository's existing Workflow editor"
        );
        assert_eq!(
            page.selected_repo_for_probe(),
            Some(repo.as_path()),
            "the editor is on the open run's repository"
        );
        assert_eq!(
            page.history_len_for_probe(),
            3,
            "opening the template pushes one history entry"
        );
    });
    assert!(cx.debug_bounds("flow-repo-detail").is_some());
    assert!(cx.debug_bounds("flow-workflow-column").is_some());
    assert!(
        cx.update(
            |window, _| window.find_by_label("Step repo-only, harness").role()
                == Some(Role::ListBoxOption)
        ),
        "the editor opened the repository's template, not the run's pinned copy"
    );

    // Back restores the run, its Workflow rail and the selected node.
    click(cx, "flow-back");
    page.read_with(cx, |page, _| {
        assert_eq!(page.section_for_probe(), Section::Runs);
        assert_eq!(page.screen_for_probe(), Some(Screen::Run));
        assert_eq!(page.history_len_for_probe(), 2);
    });
    assert!(cx.debug_bounds("flow-run").is_some());
    assert!(cx.debug_bounds("flow-rail-graph").is_some());
    assert_eq!(selected_step(cx, &page).as_deref(), Some("draft"));
    let draft_node = cx.update(|window, _| window.find_by_label("Step draft"));
    assert_eq!(draft_node.selected(), Some(true));
    assert!(cx.debug_bounds("flow-rail-node-selected-draft").is_some());
    assert!(
        cx.debug_bounds("flow-nav-workflow").is_none(),
        "the top-level Workflow tab is gone; the pinned graph stays in the Run rail"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_workflow_rail_template_opens_the_matching_named_flow_else_the_default(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("graph-template-named");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");

    // Two repository flows: the legacy default and a named delivery flow.
    let flow_dir = warp_flow_core::layout::dir(&repo);
    std::fs::create_dir_all(&flow_dir).expect("flow folder");
    std::fs::write(
        warp_flow_core::layout::workflow_file(&repo),
        "schema = 3\nname = \"implement\"\nrevision = 9\n\n\
         [[step]]\nid = \"legacy-only\"\nkind = \"harness\"\nskill = \"code\"\n",
    )
    .expect("legacy flow");
    let delivery = warp_flow_core::flows::flow_path(
        &repo,
        &warp_flow_core::flows::FlowRef::Named("delivery".to_owned()),
    );
    std::fs::create_dir_all(delivery.parent().expect("flow folder")).expect("flow folder");
    std::fs::write(
        &delivery,
        "schema = 3\nname = \"delivery\"\nrevision = 3\n\n\
         [[step]]\nid = \"named-only\"\nkind = \"harness\"\nskill = \"code\"\n",
    )
    .expect("named flow");

    for (id, workflow_name) in [("run-named", "delivery"), ("run-default", "unmatched")] {
        seed_spec(&repo, id, "ready-for-agent", "Template run", "Body.");
        seed_run(
            &repo,
            id,
            "running",
            "code",
            &[("code", "-", 1, "running", "2026-11-21T12:05:00Z")],
        );
        seed_workflow(
            &repo,
            id,
            "[[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\n",
        );
        set_run_workflow_name(&repo, id, workflow_name);
        seed_task(&repo, id, 1, "The task");
    }

    let (handle, page) = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    // The run's recorded "delivery" workflow opens the named delivery flow.
    click(cx, "flow-card-repo-a-run-named");
    click(cx, "flow-rail-mode-workflow");
    click(cx, "flow-rail-template");
    page.read_with(cx, |page, _| {
        assert_eq!(page.section_for_probe(), Section::Repos);
        assert_eq!(page.screen_for_probe(), Some(Screen::Workflow));
        assert_eq!(
            page.flow_route_for_probe(),
            Some((
                repo.clone(),
                Some(warp_flow_core::flows::FlowRef::Named("delivery".to_owned())),
                delivery.clone()
            )),
            "Template scopes the editor to the run's named flow"
        );
    });
    assert!(cx.debug_bounds("flow-workflow-column").is_some());
    assert!(
        cx.update(
            |window, _| window.find_by_label("Step named-only, harness").role()
                == Some(Role::ListBoxOption)
        ),
        "the editor opened the named delivery flow, not the legacy default"
    );
    // Back restores the run and its selected step.
    click(cx, "flow-back");
    page.read_with(cx, |page, _| {
        assert_eq!(page.section_for_probe(), Section::Runs);
        assert_eq!(page.screen_for_probe(), Some(Screen::Run));
    });
    assert!(cx.debug_bounds("flow-run").is_some());
    assert!(cx.debug_bounds("flow-rail-graph").is_some());
    // Close the restored run to return to the board for the second run.
    click(cx, "flow-back");
    assert!(cx.debug_bounds("flow-board").is_some());

    // A run naming no repository flow falls back to the legacy default.
    click(cx, "flow-card-repo-a-run-default");
    click(cx, "flow-rail-mode-workflow");
    click(cx, "flow-rail-template");
    page.read_with(cx, |page, _| {
        assert_eq!(page.screen_for_probe(), Some(Screen::Workflow));
        assert_eq!(
            page.flow_route_for_probe(),
            None,
            "Template falls back to the repository default when no flow matches"
        );
    });
    assert!(
        cx.update(
            |window, _| window.find_by_label("Step legacy-only, harness").role()
                == Some(Role::ListBoxOption)
        ),
        "the fallback editor opened the repository's legacy default flow"
    );
    click(cx, "flow-back");
    assert!(cx.debug_bounds("flow-run").is_some());
    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_separator_drags_and_clamps_between_25_and_60_percent(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("drag");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-drag", "ready-for-agent", "Drag", "Body.");
    seed_run(&repo, "run-drag", "running", "code", &[]);
    seed_workflow(
        &repo,
        "run-drag",
        "[[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n",
    );
    seed_task(&repo, "run-drag", 1, "The task");

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-drag");

    let run = bounds(cx, "flow-run");
    let separator = bounds(cx, "flow-rail-separator");
    let start = Point {
        x: separator.origin.x + separator.size.width / 2.,
        y: separator.origin.y + separator.size.height / 2.,
    };
    // Drag the divider far to the right: the rail clamps at its 25% floor.
    let floor = Point {
        x: run.origin.x + run.size.width * 0.85,
        y: start.y,
    };
    drag(cx, start, floor);
    assert!(
        (ratio_of(cx, &page) - 0.25).abs() < 0.001,
        "the rail clamps to the 25% floor: {}",
        ratio_of(cx, &page)
    );
    let rail = bounds(cx, "flow-run-rail");
    let main = bounds(cx, "flow-run-scroll");
    assert!(
        f32::from(rail.origin.x) >= f32::from(main.origin.x + main.size.width),
        "the clamped rail still sits beside the main column, not over it"
    );

    // Drag the new divider far to the left: the rail clamps at its 60% ceiling.
    let separator = bounds(cx, "flow-rail-separator");
    let start = Point {
        x: separator.origin.x + separator.size.width / 2.,
        y: separator.origin.y + separator.size.height / 2.,
    };
    let ceil = Point {
        x: run.origin.x + run.size.width * 0.25,
        y: start.y,
    };
    drag(cx, start, ceil);
    assert!(
        (ratio_of(cx, &page) - 0.60).abs() < 0.001,
        "the rail clamps to the 60% ceiling: {}",
        ratio_of(cx, &page)
    );
    assert!(
        (bounded_ratio(cx) - 0.60).abs() <= 0.02,
        "the live bounds follow the drag: {}",
        bounded_ratio(cx)
    );
    let separator = cx.update(|window, _| window.find_by_label("Resize the Steps rail"));
    assert!(
        separator
            .numeric_value()
            .is_some_and(|value| (value - 60.0).abs() < 0.5),
        "the ARIA value follows the drag: {:?}",
        separator.numeric_value()
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_separator_resizes_with_left_right_home_and_end(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("keys");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-keys", "ready-for-agent", "Keys", "Body.");
    seed_run(&repo, "run-keys", "running", "code", &[]);
    seed_workflow(
        &repo,
        "run-keys",
        "[[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n",
    );
    seed_task(&repo, "run-keys", 1, "The task");

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);
    click(cx, "flow-card-repo-a-run-keys");

    click(cx, "flow-rail-separator");
    for (keys, expected) in [
        ("left", 0.42),
        ("left", 0.44),
        ("right", 0.42),
        ("home", 0.60),
        ("end", 0.25),
        ("right", 0.25),
        ("left", 0.27),
    ] {
        cx.simulate_keystrokes(keys);
        settle(cx);
        assert!(
            (ratio_of(cx, &page) - expected).abs() < 0.001,
            "{keys} sets the rail to {expected}, got {}",
            ratio_of(cx, &page)
        );
        let separator = cx.update(|window, _| window.find_by_label("Resize the Steps rail"));
        assert!(
            separator
                .numeric_value()
                .is_some_and(|value| (value - f64::from(expected * 100.0)).abs() < 0.6),
            "the separator announces its value after {keys}: {:?}",
            separator.numeric_value()
        );
    }
    assert!(
        (bounded_ratio(cx) - 0.27).abs() <= 0.02,
        "the live layout follows the keyboard: {}",
        bounded_ratio(cx)
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_rail_switches_views_through_the_text_segment_and_keeps_its_ratio(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("collapse");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(
        &repo,
        "run-collapse",
        "ready-for-agent",
        "Collapse",
        "Body.",
    );
    seed_run(
        &repo,
        "run-collapse",
        "running",
        "code",
        &[
            ("draft", "-", 1, "done", "2026-11-21T12:00:00Z"),
            ("code", "01", 1, "running", "2026-11-21T12:05:00Z"),
        ],
    );
    seed_workflow(
        &repo,
        "run-collapse",
        "[[step]]\nid = \"draft\"\nkind = \"harness\"\nskill = \"analyze\"\n\n\
         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n\n\
         [[step]]\nid = \"verify\"\nkind = \"gate\"\ncommand = \"cargo test\"\nper_task = true\n\
         depends_on = [\"code\"]\n",
    );
    seed_task(&repo, "run-collapse", 1, "The task");

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);
    click(cx, "flow-card-repo-a-run-collapse");

    reveal_rail_step(cx, "plan", "draft");
    click(cx, "flow-rail-step-draft");
    click(cx, "flow-rail-separator");
    cx.simulate_keystrokes("left");
    settle(cx);
    let ratio = ratio_of(cx, &page);
    assert!((ratio - 0.42).abs() < 0.001);

    assert!(cx.debug_bounds("flow-rail-separator").is_some());
    for tab in [
        "flow-rail-mode-steps",
        "flow-rail-mode-workflow",
        "flow-rail-mode-timeline",
    ] {
        assert!(
            cx.debug_bounds(tab).is_some(),
            "text segment tab {tab} is always visible"
        );
    }
    assert_eq!(
        ratio_of(cx, &page),
        ratio,
        "segment header keeps the fraction"
    );

    click(cx, "flow-rail-mode-timeline");
    assert!(cx.debug_bounds("flow-rail-timeline").is_some());
    assert_eq!(selected_step(cx, &page).as_deref(), Some("draft"));

    // The chosen rail view and the selected step survive a tab switch.
    click(cx, "flow-nav-documents");
    click(cx, "flow-nav-run");
    assert!(cx.debug_bounds("flow-rail-timeline").is_some());
    assert_eq!(selected_step(cx, &page).as_deref(), Some("draft"));

    click(cx, "flow-rail-mode-steps");
    assert!(cx.debug_bounds("flow-run-rail").is_some());
    assert!(cx.debug_bounds("flow-rail-list").is_some());
    assert!(cx.debug_bounds("flow-rail-separator").is_some());
    assert!((ratio_of(cx, &page) - ratio).abs() < 0.001);
    assert!((selected_step(cx, &page).as_deref()) == Some("draft"));

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_steps_rail_lists_the_pinned_workflow_in_derived_groups_with_real_progress(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("groups");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-groups", "ready-for-agent", "Groups", "Body.");
    seed_run(
        &repo,
        "run-groups",
        "running",
        "build-all@02",
        &[
            ("draft", "-", 1, "done", "2026-11-21T12:00:00Z"),
            ("sign-off", "-", 1, "done", "2026-11-21T12:01:00Z"),
            ("build-all", "01", 1, "done", "2026-11-21T12:02:00Z"),
            ("build-all", "02", 1, "running", "2026-11-21T12:07:00Z"),
        ],
    );
    seed_workflow(&repo, "run-groups", PHASED_WORKFLOW);
    // A later repository template must never leak into this run's rail.
    std::fs::create_dir_all(warp_flow_core::layout::dir(&repo)).expect("flow folder");
    std::fs::write(
        warp_flow_core::layout::workflow_file(&repo),
        "schema = 3\nname = \"implement\"\nrevision = 8\n\n\
         [[step]]\nid = \"latest-only\"\nkind = \"harness\"\nskill = \"code\"\n",
    )
    .expect("template workflow");
    seed_task(&repo, "run-groups", 1, "First task");
    seed_task(&repo, "run-groups", 2, "Second task");
    seed_session(
        &repo,
        "run-groups",
        "draft.md",
        "draft",
        1,
        "I read the request.",
    );
    StepEvidence {
        step: "build-all".to_owned(),
        task: Some(2),
        kind: "harness".to_owned(),
        attempt: 1,
        round: None,
        outcome: "running".to_owned(),
        started: "2026-11-21T12:02:00Z".to_owned(),
        finished: "2026-11-21T12:07:00Z".to_owned(),
        duration_ms: 300_000,
        waited_ms: None,
        command: None,
        exit_code: None,
        session: None,
        agent: None,
        agent_requested: None,
        agent_fallback: None,
        commit: None,
        output: None,
        full_log: None,
        output_truncated: false,
        progress_status: None,
        progress_at: None,
    }
    .write(&issue_dir(&repo, "run-groups"))
    .expect("step evidence");

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-groups");
    reveal_rail_step(cx, "plan", "draft");
    reveal_rail_step(cx, "close", "report");

    for group in ["plan", "build", "verify", "merge", "close"] {
        let name = format!("flow-rail-group-{group}");
        assert!(
            cx.debug_bounds(selector(&name)).is_some(),
            "the {group} group is derived from the pinned graph"
        );
    }
    let group_labels = cx.update(|window, _| {
        [
            "Plan group",
            "Build group",
            "Verify group",
            "Merge group",
            "Close group",
        ]
        .map(|name| window.try_find_by_label(name).is_some())
    });
    assert!(
        group_labels.iter().all(|found| *found),
        "every phase group is named: {group_labels:?}"
    );

    let steps = [
        "draft",
        "sign-off",
        "build-all",
        "lint",
        "unit",
        "off",
        "docs",
        "land",
        "resolve",
        "mend",
        "report",
        "confirm",
        "tidy",
    ];
    let counts = cx.update(|window, _| {
        steps
            .iter()
            .map(|id| window.find_all_by_label(&format!("Step {id}")).len())
            .collect::<Vec<_>>()
    });
    assert!(
        counts.iter().all(|count| *count == 1),
        "every pinned step appears exactly once: {counts:?}"
    );
    assert!(
        cx.debug_bounds("flow-rail-step-latest-only").is_none(),
        "the latest template's step never enters the pinned rail"
    );

    let progress = cx.update(|window, _| window.find_by_label("2 / 13 done"));
    assert_eq!(progress.role(), Some(Role::Status));
    assert!(
        cx.debug_bounds("flow-rail-progress").is_some(),
        "the rail names its real done count"
    );

    let outcomes = cx.update(|window, _| {
        [
            window.find_by_label("draft: done").role(),
            window.find_by_label("sign-off: done").role(),
            window
                .find_by_label("unit: waits for build-all, lint")
                .role(),
            window.find_by_label("off: skipped").role(),
            window.find_by_label("docs: waits for unit").role(),
        ]
    });
    assert!(
        outcomes.iter().all(|role| *role == Some(Role::Status)),
        "the rail reports real outcomes and waits: {outcomes:?}"
    );
    // The record says build-all is running, but no worker in this window
    // drives the run: a takeover keeps the static glyph and the record's word
    // (motion would claim work nothing here is doing), and its task lanes are
    // still sub-rows.
    assert!(
        cx.debug_bounds("flow-rail-spinner-build-all").is_none(),
        "a record that says running with no worker behind it is a takeover, not motion"
    );
    assert_eq!(
        cx.update(|window, _| window.find_by_label("build-all: running").role()),
        Some(Role::Status),
        "the takeover row keeps the record's own word"
    );
    assert!(
        cx.debug_bounds("flow-rail-lanes-build-all").is_none(),
        "the running word is not repeated as a live-lanes label"
    );
    assert!(
        cx.debug_bounds("flow-rail-lane-build-all-02").is_some(),
        "the running task's lane is a sub-row"
    );
    assert!(
        cx.update(|window, _| window
            .try_find_by_label("build-all attention: running")
            .is_none()),
        "the attention word is not drawn for a running step"
    );

    // build-all's recorded evidence says it ran for five minutes. A step
    // with no evidence omits the duration instead of drawing a dash.
    let duration = cx.update(|window, _| window.find_by_label("build-all duration: 5m 00s"));
    assert_eq!(duration.role(), Some(Role::Status));
    assert!(
        cx.update(|window, _| window.try_find_by_label("unit duration: —").is_none()),
        "a step with no real duration draws no dash"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_run_head_shows_the_elapsed_total_and_its_phase_bar(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("timing");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-timing", "ready-for-agent", "Timing", "Body.");
    seed_run(
        &repo,
        "run-timing",
        "running",
        "build-all@02",
        &[
            ("draft", "-", 1, "done", "2026-11-21T11:03:25Z"),
            ("sign-off", "-", 1, "done", "2026-11-21T11:03:54Z"),
            ("build-all", "01", 1, "done", "2026-11-21T11:06:29Z"),
            ("build-all", "02", 1, "running", "2026-11-21T11:10:15Z"),
        ],
    );
    seed_workflow(&repo, "run-timing", PHASED_WORKFLOW);
    seed_task(&repo, "run-timing", 1, "First task");
    seed_task(&repo, "run-timing", 2, "Second task");
    for (step, task, duration_ms, waited_ms) in [
        ("draft", None, 205_000, None),
        ("sign-off", None, 0, Some(29_000)),
        ("build-all", Some(2), 226_000, None),
    ] {
        StepEvidence {
            step: step.to_owned(),
            task,
            kind: if step == "sign-off" {
                "question".to_owned()
            } else {
                "harness".to_owned()
            },
            attempt: 1,
            round: None,
            outcome: "done".to_owned(),
            started: "2026-11-21T11:00:00Z".to_owned(),
            finished: "2026-11-21T11:03:45Z".to_owned(),
            duration_ms,
            waited_ms,
            command: None,
            exit_code: None,
            session: None,
            agent: None,
            agent_requested: None,
            agent_fallback: None,
            commit: None,
            output: None,
            full_log: None,
            output_truncated: false,
            progress_status: None,
            progress_at: None,
        }
        .write(&issue_dir(&repo, "run-timing"))
        .expect("step evidence");
    }

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-timing");

    assert!(
        cx.debug_bounds("flow-run-timing").is_some(),
        "the head carries the elapsed total when run.md names a start"
    );
    assert!(cx.debug_bounds("flow-run-total").is_some());
    assert!(cx.debug_bounds("flow-run-span").is_some());
    assert!(cx.debug_bounds("flow-run-timing-updated").is_some());
    assert!(
        cx.debug_bounds("flow-run-timing-bar").is_some(),
        "the phase bar is drawn beside the total"
    );

    let timing = bounds(cx, "flow-run-timing");
    let meta = bounds(cx, "flow-run-meta");
    let head = bounds(cx, "flow-run-head");
    assert!(
        timing.origin.x >= meta.origin.x + meta.size.width,
        "the timing block sits to the right of the chips and ids"
    );
    assert!(
        timing.origin.x + timing.size.width <= head.origin.x + head.size.width,
        "the timing block stays inside the head"
    );
    assert!(
        timing.origin.y > head.origin.y,
        "the timing block sits below the title row"
    );
}

#[gpui_kit::gpui::test]
fn selecting_a_rail_step_selects_it_in_the_main_column_and_pushes_history(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("select");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-select", "ready-for-agent", "Select", "Body.");
    seed_run(
        &repo,
        "run-select",
        "running",
        "code",
        &[
            ("analyze", "-", 1, "done", "2026-11-21T12:00:00Z"),
            ("code", "01", 1, "running", "2026-11-21T12:05:00Z"),
        ],
    );
    seed_workflow(
        &repo,
        "run-select",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\n\
         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n\n\
         [[step]]\nid = \"test\"\nkind = \"gate\"\ncommand = \"cargo test\"\nper_task = true\n\
         depends_on = [\"code\"]\n",
    );
    seed_task(&repo, "run-select", 1, "The task");

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);
    click(cx, "flow-card-repo-a-run-select");
    assert_eq!(history_len(cx, &page), 1);
    assert!(
        cx.debug_bounds("flow-selected-step-code").is_some(),
        "the current step starts selected in the main column"
    );

    reveal_rail_step(cx, "plan", "analyze");
    click(cx, "flow-rail-step-analyze");
    assert_eq!(history_len(cx, &page), 2);
    assert_eq!(selected_step(cx, &page).as_deref(), Some("analyze"));
    assert!(cx.debug_bounds("flow-selected-step-analyze").is_some());
    assert!(cx.debug_bounds("flow-selected-step-code").is_none());
    let selected_row = cx.update(|window, _| window.find_by_label("Step analyze"));
    assert_eq!(selected_row.selected(), Some(true));

    click(cx, "flow-rail-step-analyze");
    assert_eq!(history_len(cx, &page), 2, "reselecting is not navigation");

    click(cx, "flow-rail-step-test");
    assert_eq!(history_len(cx, &page), 3);
    assert_eq!(selected_step(cx, &page).as_deref(), Some("test"));
    assert!(cx.debug_bounds("flow-selected-step-test").is_some());

    // Back returns one step to the selection left behind.
    click(cx, "flow-back");
    assert_eq!(history_len(cx, &page), 2);
    assert_eq!(selected_step(cx, &page).as_deref(), Some("analyze"));
    assert!(cx.debug_bounds("flow-selected-step-analyze").is_some());
    assert!(cx.debug_bounds("flow-selected-step-test").is_none());

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn collapsing_a_group_is_view_state_and_does_not_push_history(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("group-collapse");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(
        &repo,
        "run-groups-collapse",
        "ready-for-agent",
        "Groups",
        "Body.",
    );
    seed_run(&repo, "run-groups-collapse", "running", "code", &[]);
    seed_workflow(
        &repo,
        "run-groups-collapse",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\n\
         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n\n\
         [[step]]\nid = \"test\"\nkind = \"gate\"\ncommand = \"cargo test\"\nper_task = true\n",
    );
    seed_task(&repo, "run-groups-collapse", 1, "The task");

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);
    click(cx, "flow-card-repo-a-run-groups-collapse");
    assert_eq!(history_len(cx, &page), 1);
    assert!(cx.debug_bounds("flow-rail-step-code").is_some());

    click(cx, "flow-rail-group-build");
    assert!(
        cx.debug_bounds("flow-rail-step-code").is_none(),
        "a collapsed group hides its steps"
    );
    assert_eq!(
        history_len(cx, &page),
        1,
        "collapsing a group is view state, not navigation"
    );
    page.read_with(cx, |page, _| {
        let key = page.selected_run_for_probe().expect("a run is open");
        assert!(!page.view_state_for_probe().group_expanded(key, "Build"));
    });

    click(cx, "flow-nav-documents");
    click(cx, "flow-nav-run");
    assert!(
        cx.debug_bounds("flow-rail-step-code").is_none(),
        "the folded group survives a tab switch"
    );

    click(cx, "flow-rail-group-build");
    assert!(cx.debug_bounds("flow-rail-step-code").is_some());
    assert_eq!(
        history_len(cx, &page),
        3,
        "only the two tab switches pushed history"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_custom_graph_falls_back_to_one_steps_group(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("custom");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-custom", "ready-for-agent", "Custom", "Body.");
    seed_run(
        &repo,
        "run-custom",
        "running",
        "beta",
        &[
            ("alpha", "-", 1, "done", "2026-11-21T12:00:00Z"),
            ("beta", "-", 1, "running", "2026-11-21T12:05:00Z"),
        ],
    );
    seed_workflow(
        &repo,
        "run-custom",
        "[[step]]\nid = \"alpha\"\nkind = \"harness\"\nskill = \"code\"\n\n\
         [[step]]\nid = \"beta\"\nkind = \"harness\"\nskill = \"code\"\n\
         depends_on = [\"alpha\"]\n",
    );

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-custom");

    assert!(cx.debug_bounds("flow-rail-group-steps").is_some());
    for group in ["plan", "build", "verify", "merge", "close"] {
        let name = format!("flow-rail-group-{group}");
        assert!(
            cx.debug_bounds(selector(&name)).is_none(),
            "a custom graph is not forced into the {group} phase"
        );
    }
    assert!(cx.debug_bounds("flow-rail-step-alpha").is_some());
    assert!(cx.debug_bounds("flow-rail-step-beta").is_some());
    assert!(
        cx.update(|window, _| window.try_find_by_label("1 / 2 done").is_some()),
        "the fallback still reports the real progress"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_triage_band_offers_the_editable_brief_and_the_ready_card_keeps_its_summary(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("ready");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(
        &repo,
        "run-triage",
        "needs-triage",
        "Triage",
        "The real triage request.",
    );
    seed_workflow(
        &repo,
        "run-triage",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\n         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\n",
    );
    seed_spec(
        &repo,
        "run-ready",
        "ready-for-agent",
        "Ready",
        "The real ready request.",
    );
    seed_workflow(
        &repo,
        "run-ready",
        "[[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\n",
    );

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // The ready card keeps its summary focus unchanged.
    click(cx, "flow-card-repo-a-run-ready");
    assert!(cx.debug_bounds("flow-run-focus-ready").is_some());
    assert!(cx.debug_bounds("flow-run-focus-start").is_some());
    assert!(cx.debug_bounds("flow-run-start").is_some());
    assert!(cx.debug_bounds("flow-run-focus-triage").is_none());
    assert!(cx.debug_bounds("flow-run-triage").is_none());
    assert!(
        cx.update(
            |window, _| window.find_by_label("The real ready request.").role()
                == Some(Role::Status)
        ),
        "the ready card still shows the real spec summary"
    );
    pump_until_bounds(cx, "flow-selected-step", "the ready run's step record");

    click(cx, "flow-run-back");
    click(cx, "flow-card-repo-a-run-triage");
    assert!(cx.debug_bounds("flow-run-triage").is_some());
    assert!(cx.debug_bounds("flow-run-focus-start").is_some());
    assert!(cx.debug_bounds("flow-run-start").is_some());
    assert!(
        cx.debug_bounds("flow-run-focus-triage").is_none(),
        "Needs triage is the unified band, not the old summary focus card"
    );
    assert!(
        cx.debug_bounds("flow-run-focus-ready").is_none(),
        "triage and ready are distinct surfaces"
    );
    assert!(has_label_containing(cx, "Review the brief, then start"));
    assert!(has_label_containing(cx, "Nothing has run yet"));
    assert!(
        has_label_containing(cx, "it is what analyze reads"),
        "the band names the real first step"
    );
    assert!(
        has_label_containing(cx, "harness · revision 7"),
        "the entry step row shows the real kind and pinned revision"
    );
    assert!(
        has_label_containing(cx, "2 steps planned · starts at analyze"),
        "the footer names the real plan and the first step"
    );
    assert!(
        cx.debug_bounds("flow-selected-step").is_none(),
        "the band replaces the entry step's separate record"
    );

    pump_until_bounds(cx, "flow-triage-editor", "the triage brief editor");
    let editor = handle
        .read_with(cx, |page, _| page.triage_editor_for_probe())
        .expect("the window is open")
        .expect("the triage band holds the spec editor");
    assert!(
        !editor.read_with(cx, |state, _| state.read_only()),
        "the triage brief is editable"
    );
    let value = editor.read_with(cx, |state, _| state.value().to_string());
    assert!(
        value.contains("# Triage") && value.contains("The real triage request."),
        "the whole spec is the editor's buffer: {value:?}"
    );
    assert!(
        value.contains("status: needs-triage"),
        "the front matter is kept in the buffer: {value:?}"
    );
    assert!(
        bounds(cx, "flow-triage-editor").size.height > px(30.),
        "the content-sized editor has a laid-out height, not a clipped 1 px box"
    );

    // The editor takes the keyboard: typing changes the buffer, and Escape
    // leaves the editor without closing the run.
    cx.update(|window, cx| {
        editor.update(cx, |state, cx| state.focus(window, cx));
    });
    settle(cx);
    cx.simulate_input("typed ");
    settle(cx);
    let typed = editor.read_with(cx, |state, _| state.value().to_string());
    assert!(
        typed.contains("typed "),
        "typing reaches the triage editor: {typed:?}"
    );
    assert!(cx.debug_bounds("flow-triage-dirty").is_some());
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-run-triage").is_some(),
        "Escape in the editor leaves the editor, not the run"
    );

    // Selecting another rail step brings that step's record back below the band.
    click(cx, "flow-rail-step-code");
    pump_until_bounds(cx, "flow-selected-step-code", "the selected step's record");
    assert!(
        cx.debug_bounds("flow-run-triage").is_some(),
        "the band stays above another selected step"
    );

    // Open in Documents leaves the Run tab for the same real file.
    click(cx, "flow-triage-open-documents");
    assert!(cx.debug_bounds("flow-screen-documents").is_some());
    let active = handle
        .read_with(cx, |page, cx| {
            page.screens_for_probe()
                .documents_for_probe()
                .read(cx)
                .active_document_for_probe()
        })
        .expect("the window is open");
    assert_eq!(active.as_deref(), Some("spec.md"));

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_triage_brief_saves_the_whole_spec_and_holds_start_until_clean(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("triage-edit");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(
        &repo,
        "run-triage",
        "needs-triage",
        "Triage",
        "The real triage request.",
    );
    seed_workflow(
        &repo,
        "run-triage",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n",
    );
    let issue = repo.join(".scratch").join("run-triage");
    let spec_path = issue.join("spec.md");
    let original = std::fs::read_to_string(&spec_path).expect("spec.md");

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-triage");
    pump_until_bounds(cx, "flow-triage-editor", "the triage brief editor");

    let editor = handle
        .read_with(cx, |page, _| page.triage_editor_for_probe())
        .expect("the window is open")
        .expect("the triage band holds the spec editor");
    assert_eq!(
        editor.read_with(cx, |state, _| state.value().to_string()),
        original,
        "the buffer is the file's whole text, front matter included"
    );
    assert!(cx.debug_bounds("flow-triage-dirty").is_none());
    assert!(cx.debug_bounds("flow-triage-save").is_none());
    assert!(
        !handle
            .read_with(cx, |page, cx| page.triage_blocks_start_for_probe(cx))
            .expect("the window is open"),
        "a clean brief does not hold Start back"
    );

    let edited = format!("{original}\nAppended by a person.\n");
    let text = SharedString::from(edited.clone());
    cx.update(|window, cx| {
        editor.update(cx, |state, cx| state.set_value(text.clone(), window, cx));
    });
    settle(cx);
    assert!(cx.debug_bounds("flow-triage-dirty").is_some());
    assert!(cx.debug_bounds("flow-triage-save").is_some());
    assert!(cx.debug_bounds("flow-triage-discard").is_some());
    assert!(
        cx.debug_bounds("flow-triage-start-hint").is_some(),
        "the footer tells the person to save before starting"
    );
    assert!(
        handle
            .read_with(cx, |page, cx| page.triage_blocks_start_for_probe(cx))
            .expect("the window is open"),
        "an unsaved draft holds Start back"
    );
    assert_eq!(
        std::fs::read_to_string(&spec_path).expect("spec.md"),
        original,
        "nothing is written before Save"
    );

    click(cx, "flow-triage-save");
    let deadline = Instant::now() + Duration::from_secs(10);
    while std::fs::read_to_string(&spec_path).ok().as_deref() != Some(edited.as_str()) {
        settle(cx);
        assert!(Instant::now() < deadline, "Save timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
    settle(cx);
    assert_eq!(
        std::fs::read_to_string(&spec_path).expect("spec.md"),
        edited,
        "Save writes the whole buffer, front matter included"
    );
    assert!(
        !issue.join(".spec.md.tmp-warp-flow").exists(),
        "the atomic writer leaves no temp file behind"
    );
    assert!(cx.debug_bounds("flow-triage-dirty").is_none());
    assert!(cx.debug_bounds("flow-triage-save").is_none());
    assert!(cx.debug_bounds("flow-triage-start-hint").is_none());
    assert!(
        !handle
            .read_with(cx, |page, cx| page.triage_blocks_start_for_probe(cx))
            .expect("the window is open"),
        "a saved brief releases Start"
    );
    assert!(has_label_containing(cx, "Saved"));

    // A scan after the save adopts the file without resetting the buffer.
    advance_scan(cx);
    for _ in 0..8 {
        settle(cx);
    }
    assert_eq!(
        editor.read_with(cx, |state, _| state.value().to_string()),
        edited,
        "the saved buffer survives the scan"
    );
    assert!(cx.debug_bounds("flow-triage-dirty").is_none());

    // A new draft never touches disk and Discard restores the saved text.
    let draft = format!("{edited}\nDiscarded by a person.\n");
    let text = SharedString::from(draft);
    cx.update(|window, cx| {
        editor.update(cx, |state, cx| state.set_value(text.clone(), window, cx));
    });
    settle(cx);
    assert!(cx.debug_bounds("flow-triage-dirty").is_some());
    click(cx, "flow-triage-discard");
    click(cx, "flow-triage-confirm-discard");
    assert_eq!(
        editor.read_with(cx, |state, _| state.value().to_string()),
        edited,
        "Discard restores the saved text"
    );
    assert_eq!(
        std::fs::read_to_string(&spec_path).expect("spec.md"),
        edited,
        "Discard never writes"
    );
    assert!(cx.debug_bounds("flow-triage-dirty").is_none());

    // The toolbar runs the editor's own formatting commands over the selection.
    cx.update(|_, cx| {
        editor.update(cx, |state, cx| state.set_selected_range(4..9, cx));
    });
    settle(cx);
    click(cx, "flow-triage-bold");
    let formatted = editor.read_with(cx, |state, _| state.value().to_string());
    assert!(
        formatted.contains("**"),
        "the Bold toolbar command wraps the editor's selection: {formatted:?}"
    );
    assert!(cx.debug_bounds("flow-triage-dirty").is_some());
    click(cx, "flow-triage-discard");
    click(cx, "flow-triage-confirm-discard");
    assert_eq!(
        editor.read_with(cx, |state, _| state.value().to_string()),
        edited,
        "Discard restores the saved text after a toolbar edit"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_triage_band_offers_start_on_first_paint_before_the_spec_read_settles(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("triage-first-paint");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(
        &repo,
        "run-triage",
        "needs-triage",
        "Triage",
        "The real triage request.",
    );
    seed_workflow(
        &repo,
        "run-triage",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\n\
         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\n",
    );

    let (handle, page) = open_app(cx, vec![repo]);
    let any = handle.into();
    let cx = VisualTestContext::from_window(any, cx).into_mut();
    settle(cx);
    // The cursor starts on the only card. Enter opens it through the board's
    // real key path, and the low-level dispatch does not park the executor:
    // the background `spec.md` read has not landed, so no editor exists yet.
    let focus = page.read_with(cx, |page, _| page.board_focus_handle());
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.cx.dispatch_keystroke(
        any,
        gpui::Keystroke::parse("enter").expect("the enter keystroke"),
    );
    paint(cx);
    assert!(
        cx.debug_bounds("flow-triage-editor").is_none(),
        "the spec read has not settled on the first frame"
    );
    assert!(
        cx.debug_bounds("flow-triage-reading").is_some(),
        "the band says it is reading the spec"
    );
    assert!(
        cx.debug_bounds("flow-triage-start-bar").is_some(),
        "the footer with the primary action is drawn before the spec read lands"
    );
    assert!(
        cx.debug_bounds("flow-run-start").is_some(),
        "the primary action is on the first paint, not only in the editor branch"
    );
    assert!(
        has_label_containing(cx, "Reading spec.md…"),
        "the footer names why Start is blocked while the read is in flight"
    );
    assert!(
        cx.debug_bounds("flow-triage-open-documents").is_some(),
        "Open in Documents rides in the same first-paint footer"
    );
    assert!(
        has_label_containing(cx, "2 steps planned · starts at analyze"),
        "the plan line rides in the same first-paint footer"
    );
    assert!(
        !handle
            .read_with(cx, |page, _| page.triage_editor_for_probe())
            .expect("the window is open")
            .is_some(),
        "no editor entity exists before the read lands"
    );

    // Once the read settles the same footer enables the action.
    pump_until_bounds(cx, "flow-triage-editor", "the triage brief editor");
    assert!(cx.debug_bounds("flow-run-start").is_some());
    assert!(
        !has_label_containing(cx, "Reading spec.md…"),
        "the reading reason is gone once the editor is ready"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn discard_and_leaving_a_dirty_triage_draft_ask_first(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("triage-guard");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(
        &repo,
        "run-triage",
        "needs-triage",
        "Triage",
        "The real triage request.",
    );
    seed_workflow(
        &repo,
        "run-triage",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n",
    );
    seed_spec(
        &repo,
        "run-other",
        "ready-for-agent",
        "Other",
        "Another run.",
    );
    seed_workflow(
        &repo,
        "run-other",
        "[[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\n",
    );
    let spec_path = repo.join(".scratch/run-triage/spec.md");
    let original = std::fs::read_to_string(&spec_path).expect("spec.md");

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-triage");
    pump_until_bounds(cx, "flow-triage-editor", "the triage brief editor");
    let editor = handle
        .read_with(cx, |page, _| page.triage_editor_for_probe())
        .expect("the window is open")
        .expect("the triage band holds the spec editor");
    let edited = format!("{original}\nUnsaved draft.\n");
    cx.update(|window, cx| {
        editor.update(cx, |state, cx| {
            state.set_value(SharedString::from(edited.clone()), window, cx)
        });
    });
    settle(cx);
    assert!(cx.debug_bounds("flow-triage-dirty").is_some());

    // Discard with edits asks first, and Cancel keeps the draft.
    click(cx, "flow-triage-discard");
    assert_eq!(
        cx.update(|window, _| window.find_by_label("Discard the spec.md edits?").role()),
        Some(Role::Heading),
        "Discard with edits opens the confirmation, not a silent reset"
    );
    assert!(
        cx.update(|window, _| window.try_find_by_label("Cancel").is_some()),
        "the confirmation offers Cancel"
    );
    click(cx, "flow-triage-confirm-cancel");
    assert_eq!(
        editor.read_with(cx, |state, _| state.value().to_string()),
        edited,
        "Cancel keeps the unsaved draft"
    );
    assert!(cx.debug_bounds("flow-triage-dirty").is_some());

    // Confirming Discard drops the draft back to the saved text.
    click(cx, "flow-triage-discard");
    click(cx, "flow-triage-confirm-discard");
    assert_eq!(
        editor.read_with(cx, |state, _| state.value().to_string()),
        original,
        "Discard drops the draft after confirmation"
    );
    assert_eq!(
        std::fs::read_to_string(&spec_path).expect("spec.md"),
        original,
        "Discard never writes"
    );
    assert!(cx.debug_bounds("flow-triage-dirty").is_none());

    // A dirty draft then Escape on the pane (after the editor releases the
    // keyboard) asks the same question instead of closing the run.
    let draft = format!("{original}\nAnother unsaved draft.\n");
    cx.update(|window, cx| {
        editor.update(cx, |state, cx| {
            state.set_value(SharedString::from(draft.clone()), window, cx)
        });
    });
    settle(cx);
    let focus = handle
        .read_with(cx, |page, _| page.run_focus_handle())
        .expect("the window is open");
    cx.update(|window, cx| window.focus(&focus, cx));
    settle(cx);
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-run-triage").is_some(),
        "Escape with a dirty draft does not close the run"
    );
    assert_eq!(
        cx.update(|window, _| window.find_by_label("Discard the spec.md edits?").role()),
        Some(Role::Heading),
        "Escape with a dirty draft opens the same confirmation"
    );
    // Escape with the confirmation up cancels it, not the run.
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-run-triage").is_some(),
        "Escape on the confirmation keeps the run"
    );
    assert!(
        cx.update(|window, _| window
            .try_find_by_label("Discard the spec.md edits?")
            .is_none()),
        "Escape closes the confirmation"
    );
    assert_eq!(
        editor.read_with(cx, |state, _| state.value().to_string()),
        draft,
        "Escape on the confirmation keeps the draft"
    );

    // The same confirmation's Cancel button keeps the draft too.
    click(cx, "flow-triage-discard");
    click(cx, "flow-triage-confirm-cancel");
    assert_eq!(
        editor.read_with(cx, |state, _| state.value().to_string()),
        draft,
        "Cancel keeps the draft after Escape"
    );

    // Switching to another run with a dirty draft asks the same question and
    // keeps the triage run open until the person chooses.
    click(cx, "flow-status-group");
    click(cx, "flow-status-run-repo-a-run-other");
    assert!(
        cx.debug_bounds("flow-run-triage").is_some(),
        "a run switch with a dirty draft does not drop it silently"
    );
    assert_eq!(
        cx.update(|window, _| window.find_by_label("Discard the spec.md edits?").role()),
        Some(Role::Heading),
        "a run switch with a dirty draft opens the same confirmation"
    );
    click(cx, "flow-triage-confirm-cancel");
    assert_eq!(
        editor.read_with(cx, |state, _| state.value().to_string()),
        draft,
        "Cancel keeps the draft on a run switch"
    );

    // The title-bar Back is the same navigation: it asks and keeps the run.
    click(cx, "flow-back");
    assert!(
        cx.debug_bounds("flow-run-triage").is_some(),
        "Back with a dirty draft does not close the run silently"
    );
    assert_eq!(
        cx.update(|window, _| window.find_by_label("Discard the spec.md edits?").role()),
        Some(Role::Heading),
        "Back with a dirty draft opens the same confirmation"
    );
    click(cx, "flow-triage-confirm-cancel");
    assert_eq!(
        editor.read_with(cx, |state, _| state.value().to_string()),
        draft,
        "Cancel keeps the draft after Back"
    );

    // Discarding clears the draft; then a clean buffer leaves at once.
    click(cx, "flow-triage-discard");
    click(cx, "flow-triage-confirm-discard");
    assert_eq!(
        editor.read_with(cx, |state, _| state.value().to_string()),
        original,
        "confirming Discard clears the draft and stays on the run"
    );
    assert!(cx.debug_bounds("flow-run-triage").is_some());
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-run-triage").is_none(),
        "Escape with a clean brief closes the run without a question"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_triage_badge_tracks_the_real_save_state(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("triage-badge");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(
        &repo,
        "run-triage",
        "needs-triage",
        "Triage",
        "The real triage request.",
    );
    seed_workflow(
        &repo,
        "run-triage",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n",
    );
    let spec_path = repo.join(".scratch/run-triage/spec.md");
    let original = std::fs::read_to_string(&spec_path).expect("spec.md");

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-triage");
    pump_until_bounds(cx, "flow-triage-editor", "the triage brief editor");
    let editor = handle
        .read_with(cx, |page, _| page.triage_editor_for_probe())
        .expect("the window is open")
        .expect("the triage band holds the spec editor");
    assert!(
        cx.update(|window, _| window.find_by_label("Saved").role() == Some(Role::Status)),
        "a clean brief's badge says it is saved"
    );
    assert!(
        cx.update(|window, _| window.try_find_by_label("Editing spec").is_none()),
        "the constant Editing spec badge is gone"
    );
    let edited = format!("{original}\nDraft.\n");
    cx.update(|window, cx| {
        editor.update(cx, |state, cx| {
            state.set_value(SharedString::from(edited.clone()), window, cx)
        });
    });
    settle(cx);
    assert!(
        cx.update(|window, _| window.find_by_label("Unsaved").role() == Some(Role::Status)),
        "a dirty brief's badge says it is unsaved"
    );
    click(cx, "flow-triage-save");
    let deadline = Instant::now() + Duration::from_secs(10);
    while std::fs::read_to_string(&spec_path).ok().as_deref() != Some(edited.as_str()) {
        settle(cx);
        assert!(Instant::now() < deadline, "Save timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
    settle(cx);
    assert!(
        cx.update(|window, _| window.find_by_label("Saved").role() == Some(Role::Status)),
        "after a successful write the badge says saved"
    );

    // A write that the filesystem refuses says so in the same badge.
    let issue = spec_path.parent().expect("the issue folder");
    let mut perms = std::fs::metadata(issue)
        .expect("issue folder")
        .permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        perms.set_mode(0o555);
        std::fs::set_permissions(issue, perms).expect("lock the issue folder");
    }
    let failed = format!("{edited}\nRefused draft.\n");
    cx.update(|window, cx| {
        editor.update(cx, |state, cx| {
            state.set_value(SharedString::from(failed.clone()), window, cx)
        });
    });
    settle(cx);
    click(cx, "flow-triage-save");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !has_label_containing(cx, "Save failed") {
        settle(cx);
        assert!(Instant::now() < deadline, "the failed save timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut open = std::fs::metadata(issue)
            .expect("issue folder")
            .permissions();
        open.set_mode(0o755);
        let _ = std::fs::set_permissions(issue, open);
    }
    assert_eq!(
        std::fs::read_to_string(&spec_path).expect("spec.md"),
        edited,
        "a refused save leaves the file alone"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn needs_info_keeps_the_summary_focus_card(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("needs-info");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(
        &repo,
        "run-info",
        "needs-info",
        "Info",
        "The real info request.",
    );
    seed_workflow(
        &repo,
        "run-info",
        "[[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\n",
    );

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-info");
    assert!(cx.debug_bounds("flow-run-focus-triage").is_some());
    assert!(cx.debug_bounds("flow-run-focus-start").is_some());
    assert!(
        cx.debug_bounds("flow-run-triage").is_none(),
        "Needs info keeps the old summary card, not the triage band"
    );
    assert!(
        cx.update(
            |window, _| window.find_by_label("The real info request.").role() == Some(Role::Status)
        ),
        "the old card still shows the real spec summary"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_running_focus_names_the_current_step_task_and_graph_next(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("running");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-running", "ready-for-agent", "Running", "Body.");
    seed_run(
        &repo,
        "run-running",
        "running",
        "code@02",
        &[
            ("analyze", "-", 1, "done", "2026-11-21T12:00:00Z"),
            ("code", "02", 1, "running", "2026-11-21T12:05:00Z"),
        ],
    );
    seed_workflow(
        &repo,
        "run-running",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\n\
         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n\n\
         [[step]]\nid = \"test\"\nkind = \"gate\"\ncommand = \"cargo test\"\nper_task = true\n\
         depends_on = [\"code\"]\n",
    );
    seed_task(&repo, "run-running", 1, "First task");
    seed_task(&repo, "run-running", 2, "Second task");

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-running");

    assert!(cx.debug_bounds("flow-run-focus-running").is_some());
    // The record says running, but this window's host has no worker for the
    // run: the band must not spin, and it says why Resume is the one verb.
    assert!(
        cx.debug_bounds("flow-run-focus-spinner").is_none(),
        "a record that says running with no worker behind it is a takeover, not motion"
    );
    assert_eq!(
        cx.update(|window, _| window
            .find_by_label("Not driven by this window; Resume takes it over.")
            .role()),
        Some(Role::Status),
        "the band says why Resume is offered beside Running"
    );
    assert!(
        cx.debug_bounds("flow-run-focus-resume").is_some(),
        "the takeover offers Resume"
    );
    let current = cx.update(|window, _| window.find_by_label("Current step: code task 02"));
    assert_eq!(current.role(), Some(Role::Status));
    let next = cx.update(|window, _| window.find_by_label("Next step test"));
    assert_eq!(next.role(), Some(Role::Status));

    let labels = labels(cx);
    assert!(
        !labels.iter().any(|label| label.contains("attempt 3 of 3")),
        "no fixed attempt budget is invented: {labels:?}"
    );
    assert!(
        !labels
            .iter()
            .any(|label| label.to_ascii_lowercase().contains("commit")),
        "no commit SHA or Open commit is fabricated: {labels:?}"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_run_another_process_drives_keeps_its_motion_and_offers_no_resume(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("driven-elsewhere");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(
        &repo,
        "run-elsewhere",
        "ready-for-agent",
        "Elsewhere",
        "Body.",
    );
    seed_run(
        &repo,
        "run-elsewhere",
        "running",
        "code@02",
        &[
            ("analyze", "-", 1, "done", "2026-11-21T12:00:00Z"),
            ("code", "02", 1, "running", "2026-11-21T12:05:00Z"),
        ],
    );
    seed_workflow(
        &repo,
        "run-elsewhere",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\n\
         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n",
    );
    seed_task(&repo, "run-elsewhere", 1, "First task");
    seed_task(&repo, "run-elsewhere", 2, "Second task");
    // A git checkout, so the run lock lives in `.git/`, as it does for a
    // real repository.
    run_git(&repo, &["init", "--initial-branch=main", "--quiet"]);

    // Another warp-flow process — the CLI — holds the repository's run lock.
    // The kernel lock is the liveness signal; the file's text names the owner.
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .read(true)
        .write(true)
        .open(repo.join(".git/.warp-flow.lock"))
        .expect("the run lock file");
    lock.lock().expect("hold the run lock");
    {
        use std::io::Write as _;
        let mut file = &lock;
        writeln!(
            file,
            "pid 424242 · warp-flow test · since 2026-12-25T02:10:00Z"
        )
        .expect("write the owner line");
    }

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);
    click(cx, "flow-card-repo-a-run-elsewhere");

    assert!(
        cx.debug_bounds("flow-run-focus-spinner").is_some(),
        "a run another process is driving keeps its motion"
    );
    assert!(
        cx.debug_bounds("flow-rail-spinner-code").is_some(),
        "the rail's running step turns too"
    );
    assert!(
        cx.debug_bounds("flow-record-state-spinner").is_some(),
        "the selected step's tile turns too"
    );
    assert_eq!(
        cx.update(|window, _| window
            .find_by_label(
                "Driven by another warp-flow process: pid 424242 · warp-flow test · \
                 since 2026-12-25T02:10:00Z"
            )
            .role()),
        Some(Role::Status),
        "the band names the process driving the run"
    );
    assert!(
        cx.debug_bounds("flow-run-focus-resume").is_none(),
        "a run that is continuing elsewhere offers no Resume"
    );
    assert!(
        cx.debug_bounds("flow-run-focus-note").is_none(),
        "no takeover note over a live driver"
    );

    // The head's overflow offers no verb over work another process owns.
    click(cx, "flow-run-overflow");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-run-menu-resume").is_none(),
        "the menu offers no Resume over a driven run"
    );
    assert!(
        cx.debug_bounds("flow-run-abandon").is_some(),
        "the menu keeps Abandon visible over a process this window cannot stop"
    );
    assert!(
        cx.debug_bounds("flow-run-abandon-slot").is_some(),
        "Abandon over an external process is parked in its disabled slot"
    );
    assert!(
        cx.debug_bounds("flow-run-pause").is_none(),
        "the menu offers no Pause over a process this window cannot pause"
    );
    click(cx, "flow-run-overflow");
    settle(cx);

    // The driver exits and its lock releases; the same record is now a
    // takeover this window resumes, with static glyphs and the note.
    drop(lock);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        advance_scan(cx);
        if cx.debug_bounds("flow-run-focus-resume").is_some() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the takeover after the driver left"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        cx.debug_bounds("flow-run-focus-spinner").is_none(),
        "the takeover band stops spinning"
    );
    assert!(
        cx.debug_bounds("flow-rail-spinner-code").is_none(),
        "the takeover rail stops spinning"
    );
    assert!(
        cx.debug_bounds("flow-record-state-spinner").is_none(),
        "the takeover step tile stops spinning"
    );
    assert_eq!(
        cx.update(|window, _| window
            .find_by_label("Not driven by this window; Resume takes it over.")
            .role()),
        Some(Role::Status),
        "the takeover note explains the Resume verb"
    );
    assert!(
        cx.debug_bounds("flow-run-focus-driver").is_none(),
        "the driver note leaves with the lock"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_blocked_focus_quotes_the_real_repair_and_offers_retry(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("blocked");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-blocked", "ready-for-agent", "Blocked", "Body.");
    seed_run(
        &repo,
        "run-blocked",
        "blocked",
        "test",
        &[("test", "-", 1, "gate-failed", "2026-11-21T12:05:00Z")],
    );
    seed_workflow(
        &repo,
        "run-blocked",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\n\
         [[step]]\nid = \"test\"\nkind = \"gate\"\ncommand = \"cargo test\"\n",
    );
    seed_repair(
        &repo,
        "run-blocked",
        1,
        "test",
        1,
        3,
        "failed",
        "2026-11-21T12:05:00Z",
        "the gate exited 101: test failed",
    );

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_card_from_end(cx, &page, 2);

    assert!(cx.debug_bounds("flow-run-blocked").is_some());
    assert!(
        cx.debug_bounds("flow-run-held").is_none(),
        "an ordinary failed gate is not the held result"
    );
    assert!(
        cx.debug_bounds("flow-run-approve-result").is_none(),
        "the held approval is never offered for a failed gate"
    );
    assert!(
        !has_label_containing(cx, "The result is on hold"),
        "the held wording never appears for an ordinary block: {:?}",
        labels(cx)
    );
    assert!(
        cx.debug_bounds("flow-run-focus-retry").is_some(),
        "the blocked focus offers the existing Retry gate action"
    );
    assert!(
        cx.debug_bounds("flow-run-blocked-repair").is_some(),
        "the recorded repair is reachable"
    );
    let line = cx.update(|window, _| {
        window.find_by_label("test attempt 1: the gate exited 101: test failed")
    });
    assert_eq!(line.role(), Some(Role::Status));
    let labels = labels(cx);
    assert!(
        !labels.iter().any(|label| label.contains("attempt 3 of 3")),
        "the blocked focus does not invent a budget: {labels:?}"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_paused_focus_names_where_it_stopped_and_offers_resume(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("paused");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-paused", "ready-for-agent", "Paused", "Body.");
    seed_run(
        &repo,
        "run-paused",
        "paused",
        "code@01",
        &[
            ("analyze", "-", 1, "done", "2026-11-21T12:00:00Z"),
            ("code", "01", 1, "running", "2026-11-21T12:05:00Z"),
        ],
    );
    seed_workflow(
        &repo,
        "run-paused",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\n\
         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n",
    );
    seed_task(&repo, "run-paused", 1, "The task");

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_card_from_end(cx, &page, 1);

    assert!(cx.debug_bounds("flow-run-paused").is_some());
    assert!(cx.debug_bounds("flow-run-focus-resume").is_some());
    let where_it_stopped = cx.update(|window, _| window.find_by_label("Paused at: code task 01"));
    assert_eq!(where_it_stopped.role(), Some(Role::Status));
    assert!(
        cx.update(
            |window, _| window.find_by_label("code attention: paused").role() == Some(Role::Status)
        ),
        "the rail marks the paused step"
    );
    let labels = labels(cx);
    assert!(
        !labels
            .iter()
            .any(|label| label.to_ascii_lowercase().contains("because")),
        "no pause reason is invented: {labels:?}"
    );
    assert!(
        page.read_with(cx, |page, _| page
            .view_state_for_probe()
            .selected_step(page.selected_run_for_probe().expect("a run is open"))
            .is_none()),
        "opening the run does not invent a stored selection"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_landed_focus_shows_only_real_record_facts(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("landed");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-landed", "ready-for-agent", "Landed", "Body.");
    seed_run(
        &repo,
        "run-landed",
        "merged",
        "tidy",
        &[
            ("analyze", "-", 1, "done", "2026-11-21T12:00:00Z"),
            ("code", "01", 1, "merged", "2026-11-21T12:05:00Z"),
        ],
    );
    seed_workflow(
        &repo,
        "run-landed",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\n\
         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n\n\
         [[step]]\nid = \"tidy\"\nkind = \"cleanup\"\n",
    );

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_card_from_end(cx, &page, 0);

    assert!(
        cx.debug_bounds("flow-run-focus-landed").is_none(),
        "no extra Landed banner stacks above the step record"
    );
    assert!(cx.debug_bounds("flow-run-focus-start").is_none());
    assert!(cx.debug_bounds("flow-run-focus-resume").is_none());
    assert!(cx.debug_bounds("flow-run-focus-retry").is_none());
    assert!(cx.debug_bounds("flow-run-held").is_none());
    assert!(cx.debug_bounds("flow-run-approve-result").is_none());
    assert!(
        has_label_containing(cx, "Landed"),
        "the run head already carries the Landed state pill"
    );
    assert!(cx.debug_bounds("flow-selected-step").is_some());
    let labels = labels(cx);
    assert!(
        !labels
            .iter()
            .any(|label| label.to_ascii_lowercase().contains("commit")),
        "no commit SHA is shown when the record has none: {labels:?}"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_waiting_question_and_the_selected_step_record_share_the_left_column(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("waiting");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-waiting", "ready-for-agent", "Waiting", "Body.");
    seed_run(
        &repo,
        "run-waiting",
        "running",
        "approve-plan",
        &[
            ("analyze", "-", 1, "done", "2026-11-21T12:00:00Z"),
            ("approve-plan", "-", 1, "waiting", "2026-11-21T12:02:00Z"),
        ],
    );
    seed_workflow(
        &repo,
        "run-waiting",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\n\
         [[step]]\nid = \"approve-plan\"\nkind = \"question\"\n\n\
         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n",
    );
    seed_question(
        &repo,
        "run-waiting",
        1,
        "approve",
        "approve-plan",
        "Approve the plan?",
    );
    seed_task(&repo, "run-waiting", 1, "The task");
    seed_session(
        &repo,
        "run-waiting",
        "analyze.md",
        "analyze",
        1,
        "I read the request.",
    );

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-waiting");

    assert!(cx.debug_bounds("flow-run-question").is_some());
    assert!(cx.debug_bounds("flow-answer-yes").is_some());
    assert!(
        cx.debug_bounds("flow-run-held").is_none()
            && cx.debug_bounds("flow-run-approve-result").is_none(),
        "an open question never shows the held-result focus"
    );
    assert!(cx.debug_bounds("flow-question-brief-doc").is_some());
    assert!(
        cx.debug_bounds("flow-selected-step").is_none()
            && cx.debug_bounds("flow-record-primary").is_none(),
        "the question's full brief renders inside the question context once, not again as a separate step record below"
    );
    for old in [
        "flow-tasks",
        "flow-run-attempts",
        "flow-run-sessions",
        "flow-run-engine-log",
    ] {
        assert!(
            cx.debug_bounds(old).is_none(),
            "the old global card {old} is gone from the Run tab"
        );
    }
    assert!(cx.debug_bounds("flow-rail-step-code").is_some());
    assert!(
        cx.debug_bounds("flow-run-matrix-head").is_none()
            && cx.debug_bounds("flow-run-lane-code-01").is_none(),
        "the old matrix is gone while the question card stays"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_held_result_focus_offers_the_shared_approval_and_waits_for_the_scan(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("held");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_held_repo(&home);
    let issue = repo.join(".scratch/demo");
    let run_path = issue.join("run.md");
    let question_path = issue.join("questions/01.md");
    let reason = "result held at `approve-result`; approve the held result to continue to cleanup";

    let (handle, page) = open_probe_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_card_from_end(cx, &page, 2);

    assert!(
        cx.debug_bounds("flow-run-held").is_some(),
        "the scanned held marker is its own state focus"
    );
    assert!(
        cx.debug_bounds("flow-run-blocked").is_none(),
        "a held result never renders as an ordinary block"
    );
    assert!(
        cx.debug_bounds("flow-run-focus-retry").is_none()
            && cx.debug_bounds("flow-run-resume").is_none(),
        "held state offers neither Retry nor Resume"
    );
    let title = cx.update(|window, _| window.find_by_label("The result is on hold"));
    assert_eq!(title.role(), Some(Role::Status));
    let shown_reason = cx.update(|window, _| window.find_by_label(reason));
    assert_eq!(shown_reason.role(), Some(Role::Status));
    assert!(
        has_label_containing(cx, "Approving starts cleanup"),
        "the card says what approving starts: {:?}",
        labels(cx)
    );
    assert!(
        cx.debug_bounds("flow-run-approve-result").is_some(),
        "the held focus offers Approve result"
    );

    let base = history_len(cx, &page);
    click(cx, "flow-run-approve-result");
    assert!(
        cx.debug_bounds("flow-review-modal").is_some(),
        "Approve result opens the shared confirmation"
    );
    assert_eq!(
        history_len(cx, &page),
        base + 1,
        "opening the shared modal pushes one history step"
    );
    let content = page
        .read_with(cx, |page, _| page.review_modal_content_for_probe())
        .expect("the shared confirmation is open");
    assert_eq!(content.title, "Approve result");
    assert_eq!(content.confirm_label, "Approve result");
    assert!(
        has_label_containing(cx, "task 01"),
        "the modal shows the real result scope: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "agent/01-demo"),
        "the modal names the real merged branch: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "summary.md is published"),
        "the modal reads the summary from the record: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "The earlier hold stays in the record"),
        "the modal says the earlier no is untouched: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "nothing merged is touched"),
        "the held approval leaves merged work alone: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "budget 4"),
        "the modal reads the record's budget, not a fixed 3: {:?}",
        labels(cx)
    );

    click(cx, "flow-review-confirm");
    assert!(
        cx.debug_bounds("flow-review-modal").is_none(),
        "confirm closes the shared modal"
    );
    assert_eq!(
        history_len(cx, &page),
        base,
        "confirm consumes the confirmation's history step"
    );
    assert!(
        page.read_with(cx, |page, _| page.held_approval_pending_for_probe()),
        "the approval is waiting for the scan"
    );
    assert!(
        cx.debug_bounds("flow-run-approve-result").is_none(),
        "the held approval is not offered twice before the scan"
    );

    let approved = std::fs::read_to_string(&run_path).expect("run.md after approval");
    assert_eq!(
        approved.matches("held result approved").count(),
        1,
        "one host call records exactly one durable approval:\n{approved}"
    );
    assert!(
        approved.contains("| approve-result | - | 1 | done |"),
        "the result gate is satisfied:\n{approved}"
    );
    assert!(
        !approved.contains("held_result: true"),
        "the durable held marker is cleared:\n{approved}"
    );
    assert!(
        !approved.contains("| cleanup |"),
        "cleanup waits for the continuation:\n{approved}"
    );
    let question = std::fs::read_to_string(&question_path).expect("question file");
    assert!(
        question.contains("state: consumed") && question.contains("answer: no"),
        "the earlier no stays consumed and is never rewritten as a yes:\n{question}"
    );
    assert_eq!(
        std::fs::read_dir(issue.join("questions"))
            .expect("questions folder")
            .count(),
        1,
        "the held approval writes no new question"
    );

    assert!(
        page.read_with(cx, |page, _| {
            page.snapshot_for_probe()
                .runs()
                .any(|run| run.held_result && run.key.id == "demo")
        }),
        "until the next scan the frame still renders the scanned held state"
    );
    advance_scan(cx);
    pump_until_bounds(cx, "flow-run-blocked", "the approved run's ordinary block");
    assert!(
        cx.debug_bounds("flow-run-held").is_none(),
        "the scan clears the held focus"
    );
    assert!(
        cx.debug_bounds("flow-run-approve-result").is_none(),
        "the held approval leaves after the scan"
    );
    assert!(
        !page.read_with(cx, |page, _| page.held_approval_pending_for_probe()),
        "the pending flag clears on the scan"
    );
    assert!(
        !has_label_containing(cx, "The result is on hold"),
        "the held wording leaves after the scan: {:?}",
        labels(cx)
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_held_result_approval_surfaces_a_host_refusal_in_the_shared_modal(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("held-refused");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_held_repo(&home);
    let issue = repo.join(".scratch/demo");
    let run_path = issue.join("run.md");
    let before = std::fs::read_to_string(&run_path).expect("run.md before approval");

    let (handle, page) = open_probe_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_card_from_end(cx, &page, 2);
    assert!(cx.debug_bounds("flow-run-held").is_some());
    let base = history_len(cx, &page);
    click(cx, "flow-run-approve-result");
    assert!(cx.debug_bounds("flow-review-modal").is_some());

    // The modal was opened on the held scan; a question appearing before the
    // confirm makes the host refuse with the engine's own sentence.
    seed_question(
        &repo,
        "demo",
        2,
        "approve",
        "approve-result",
        "A question opened before the approval",
    );
    click(cx, "flow-review-confirm");

    assert!(
        cx.debug_bounds("flow-review-modal").is_some(),
        "a refused approval keeps the shared confirmation open"
    );
    assert!(
        !page.read_with(cx, |page, _| page.review_modal_pending_for_probe()),
        "the in-flight state clears after the refusal"
    );
    let error = page
        .read_with(cx, |page, _| page.review_modal_error_for_probe())
        .expect("the host refusal is shown in the modal");
    assert!(
        error.contains("still open"),
        "the engine's own refusal sentence is shown: {error}"
    );
    assert_eq!(
        history_len(cx, &page),
        base + 1,
        "the refused confirmation stays open as one history step"
    );
    assert_eq!(
        std::fs::read_to_string(&run_path).expect("run.md after refusal"),
        before,
        "a refused held approval mutates nothing"
    );

    click(cx, "flow-review-cancel");
    assert!(cx.debug_bounds("flow-review-modal").is_none());
    assert_eq!(history_len(cx, &page), base);
    assert!(
        cx.debug_bounds("flow-run-held").is_some()
            && cx.debug_bounds("flow-run-approve-result").is_some(),
        "the scanned held state is still offered after a no-op close"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn an_open_question_keeps_a_stale_held_marker_from_offering_the_held_approval(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("held-question");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(
        &repo,
        "run-question",
        "ready-for-agent",
        "Held question",
        "Body.",
    );
    seed_workflow(&repo, "run-question", RESULT_WORKFLOW);
    seed_held_run(
        &repo,
        "run-question",
        "blocked",
        "approve-result",
        &[
            ("summary", "-", 1, "done", "2026-11-21T12:00:00Z"),
            ("approve-result", "-", 1, "held", "2026-11-21T12:03:00Z"),
        ],
    );
    seed_question(
        &repo,
        "run-question",
        1,
        "approve",
        "approve-result",
        "Approve the result?",
    );

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-question");

    assert!(
        cx.debug_bounds("flow-run-question").is_some(),
        "the open question is the focus"
    );
    assert!(
        cx.debug_bounds("flow-run-held").is_none()
            && cx.debug_bounds("flow-run-approve-result").is_none(),
        "a stale held marker never outranks the open question"
    );
    assert!(
        !has_label_containing(cx, "The result is on hold"),
        "the held wording never appears for an open question: {:?}",
        labels(cx)
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_cleaned_up_run_with_a_stale_held_marker_never_offers_the_held_approval(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("held-cleaned");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-cleaned", "ready-for-agent", "Cleaned", "Body.");
    seed_workflow(&repo, "run-cleaned", RESULT_WORKFLOW);
    seed_held_run(
        &repo,
        "run-cleaned",
        "done",
        "cleanup",
        &[
            ("summary", "-", 1, "done", "2026-11-21T12:00:00Z"),
            ("approve-result", "-", 1, "held", "2026-11-21T12:03:00Z"),
            ("cleanup", "-", 1, "done", "2026-11-21T12:05:00Z"),
        ],
    );

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_card_from_end(cx, &page, 0);

    assert!(
        cx.debug_bounds("flow-run-focus-landed").is_none(),
        "a cleaned-up record opens straight into its step record"
    );
    assert!(
        cx.debug_bounds("flow-run-held").is_none()
            && cx.debug_bounds("flow-run-approve-result").is_none(),
        "a closed record never offers the held approval"
    );
    assert!(
        !has_label_containing(cx, "The result is on hold"),
        "the held wording never appears for a closed record: {:?}",
        labels(cx)
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn per_task_steps_fold_their_task_lanes_and_a_click_selects_that_task(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("rail-lanes");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-lanes", "ready-for-agent", "Lanes", "Body.");
    seed_run(
        &repo,
        "run-lanes",
        "running",
        "code@01",
        &[
            ("analyze", "-", 1, "done", "2026-11-21T12:00:00Z"),
            ("code", "02", 1, "done", "2026-11-21T12:02:00Z"),
            ("fmt", "01", 1, "done", "2026-11-21T12:03:00Z"),
            ("review", "01", 1, "done", "2026-11-21T12:03:00Z"),
            ("review", "02", 1, "done", "2026-11-21T12:04:00Z"),
            ("review", "03", 1, "done", "2026-11-21T12:04:00Z"),
            ("code", "01", 1, "running", "2026-11-21T12:05:00Z"),
        ],
    );
    seed_workflow(
        &repo,
        "run-lanes",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\n\
         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n\n\
         [[step]]\nid = \"fmt\"\nkind = \"gate\"\ncommand = \"cargo fmt --check\"\nper_task = true\n\
         depends_on = [\"code\"]\n\n\
         [[step]]\nid = \"review\"\nkind = \"harness\"\nskill = \"review\"\nper_task = true\n\
         depends_on = [\"code\"]\n",
    );
    seed_task(
        &repo,
        "run-lanes",
        1,
        "The form attaches files and Create writes them",
    );
    seed_task(
        &repo,
        "run-lanes",
        2,
        "Dropping a file on the composer attaches it",
    );
    seed_task(&repo, "run-lanes", 3, "The third task keeps its own tab");

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);
    click(cx, "flow-card-repo-a-run-lanes");
    let opened = history_len(cx, &page);

    let selected_task = |cx: &mut VisualTestContext, step: &str| {
        page.read_with(cx, |page, _| {
            let key = page.selected_run_for_probe()?;
            page.view_state_for_probe()
                .selected_task_for_step(key, step)
        })
    };

    // The running per-task step is open: its task lanes show as sub-rows,
    // each with the task's own state word.
    assert!(
        cx.debug_bounds("flow-rail-lane-code-01").is_some(),
        "the running step's first task lane is a sub-row"
    );
    assert!(
        cx.debug_bounds("flow-rail-lane-code-02").is_some(),
        "the running task's lane is a sub-row"
    );
    let lanes = [
        bounds(cx, "flow-rail-lane-code-01"),
        bounds(cx, "flow-rail-lane-code-02"),
    ];
    assert!(
        lanes
            .iter()
            .all(|lane| lane.size.width > px(0.) && lane.size.height > px(0.)),
        "each lane sub-row is laid out and clickable: {lanes:?}"
    );
    let lane_labels = labels(cx);
    assert!(
        lane_labels
            .iter()
            .any(|label| label.contains("The form attaches files and Create writes them"))
            && lane_labels
                .iter()
                .any(|label| label.contains("Dropping a file on the composer attaches it")),
        "each lane sub-row names its task: {lane_labels:?}"
    );
    assert!(
        cx.debug_bounds("flow-rail-lane-analyze-01").is_none(),
        "a step that is not per task has no task lanes"
    );

    // A step whose first task finished while the next task has not run yet
    // stays open: its aggregate state is already `done`, but the work under it
    // is not over.
    assert!(
        cx.debug_bounds("flow-rail-lane-fmt-01").is_some()
            && cx.debug_bounds("flow-rail-lane-fmt-02").is_some(),
        "a per-task step with finished and not-yet-run tasks stays open"
    );

    // A finished per-task step — every task done — starts folded: its lanes
    // are hidden behind its disclosure until asked for.
    assert!(
        cx.debug_bounds("flow-rail-lane-review-01").is_none(),
        "a step whose every task is finished starts collapsed"
    );
    click(cx, "flow-rail-step-toggle-review");
    assert!(
        cx.debug_bounds("flow-rail-lane-review-01").is_some()
            && cx.debug_bounds("flow-rail-lane-review-02").is_some()
            && cx.debug_bounds("flow-rail-lane-review-03").is_some(),
        "the disclosure opens a done step's task lanes"
    );
    assert_eq!(
        history_len(cx, &page),
        opened,
        "folding or unfolding lanes is view state, not navigation"
    );
    click(cx, "flow-rail-step-toggle-review");
    assert!(
        cx.debug_bounds("flow-rail-lane-review-01").is_none(),
        "the disclosure folds the lanes again"
    );

    // Clicking the folded step's row is enough: it selects the step and opens
    // its task lanes without a trip to the chevron.
    click(cx, "flow-rail-step-review");
    assert_eq!(
        selected_step(cx, &page).as_deref(),
        Some("review"),
        "the row click selects the step"
    );
    assert!(
        cx.debug_bounds("flow-rail-lane-review-01").is_some(),
        "a row click opens a folded step's task lanes"
    );
    let selected_history = history_len(cx, &page);
    click(cx, "flow-rail-step-review");
    assert_eq!(
        history_len(cx, &page),
        selected_history,
        "reselecting the step is not navigation"
    );
    assert!(
        cx.debug_bounds("flow-rail-lane-review-01").is_some(),
        "the lanes stay open on a second click"
    );
    click(cx, "flow-rail-step-toggle-review");
    assert!(cx.debug_bounds("flow-rail-lane-review-01").is_none());
    click(cx, "flow-rail-step-review");
    assert!(
        cx.debug_bounds("flow-rail-lane-review-01").is_some(),
        "the selected step's row re-opens its folded lanes"
    );
    assert_eq!(
        history_len(cx, &page),
        selected_history,
        "opening the selected step's lanes is view state, not navigation"
    );

    // The running step can be folded by hand and comes back the same way.
    let before_toggle = selected_step(cx, &page);
    click(cx, "flow-rail-step-toggle-code");
    assert!(
        cx.debug_bounds("flow-rail-lane-code-01").is_none()
            && cx.debug_bounds("flow-rail-lane-code-02").is_none(),
        "a running step's lanes can be folded by hand"
    );
    assert_eq!(
        selected_step(cx, &page),
        before_toggle,
        "toggling the disclosure never changes the selected step"
    );
    click(cx, "flow-rail-step-toggle-code");
    assert!(cx.debug_bounds("flow-rail-lane-code-02").is_some());

    // A lane click opens the Run tab with that step and that exact task
    // selected: the record's strip marks task 01 and shows its record.
    click(cx, "flow-rail-lane-code-01");
    assert_eq!(selected_step(cx, &page).as_deref(), Some("code"));
    assert_eq!(
        selected_task(cx, "code"),
        Some(1),
        "clicking the task lane selects that task in the step"
    );
    assert_eq!(
        cx.update(|window, _| window
            .find_by_label("Task 01: The form attaches files and Create writes them")
            .selected()),
        Some(true),
        "the record's task strip marks the clicked task"
    );

    // Every task chip of the horizontal strip is reachable at the 1500 px
    // probe width: chips stay inside the strip and never overlap each other.
    let strip = bounds(cx, "flow-record-task-selector");
    let mut rects: Vec<gpui::Bounds<gpui::Pixels>> = Vec::new();
    for number in ["01", "02", "03"] {
        let tab = bounds(cx, &format!("flow-record-task-{number}"));
        assert!(
            tab.left() >= strip.left() - px(1.)
                && tab.right() <= strip.right() + px(1.)
                && tab.top() >= strip.top() - px(1.)
                && tab.bottom() <= strip.bottom() + px(1.),
            "task chip {number} stays inside the strip: {tab:?} in {strip:?}"
        );
        assert!(
            tab.size.height > px(0.) && tab.size.width > px(0.),
            "task chip {number} is laid out and clickable"
        );
        for other in &rects {
            let overlaps = tab.left() < other.right()
                && other.left() < tab.right()
                && tab.top() < other.bottom()
                && other.top() < tab.bottom();
            assert!(
                !overlaps,
                "task chip {number} overlaps another chip: {tab:?} vs {other:?}"
            );
        }
        rects.push(tab);
    }
    click(cx, "flow-record-task-03");
    assert_eq!(
        selected_task(cx, "code"),
        Some(3),
        "the third task can be selected from its tab"
    );

    // Clicking the step row itself selects the task the step is working on
    // (its running lane), not the stale selection left on task 03, and the
    // step's record is shown on the Run tab.
    let before = history_len(cx, &page);
    click(cx, "flow-rail-step-code");
    assert_eq!(
        selected_task(cx, "code"),
        Some(1),
        "a step click selects the running task, not a stale choice"
    );
    assert_eq!(
        selected_step(cx, &page).as_deref(),
        Some("code"),
        "the step stays selected"
    );
    assert_eq!(
        page.read_with(cx, |page, _| page.screen_for_probe()),
        Some(Screen::Run),
        "the step's record is shown on the Run tab"
    );
    let after = history_len(cx, &page);
    assert_eq!(
        after,
        before + 1,
        "moving from stale task 03 to the running task is one history step"
    );
    click(cx, "flow-rail-step-code");
    assert_eq!(
        history_len(cx, &page),
        after,
        "reselecting the same step and task is not navigation"
    );

    cleanup(home);
}

/// The timeline fixture's pinned flow: planning, a human gate, per-task build
/// and gate, the merge queue and cleanup.
const TIMELINE_WORKFLOW: &str = "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\
     produces = \"spec.md\"\n\n\
     [[step]]\nid = \"approve-plan\"\nkind = \"question\"\ndepends_on = [\"analyze\"]\n\n\
     [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n\
     depends_on = [\"approve-plan\"]\n\n\
     [[step]]\nid = \"test\"\nkind = \"gate\"\ncommand = \"cargo test\"\nper_task = true\n\
     depends_on = [\"code\"]\n\n\
     [[step]]\nid = \"merge\"\nkind = \"merge\"\nper_task = true\ndepends_on = [\"test\"]\n\n\
     [[step]]\nid = \"cleanup\"\nkind = \"cleanup\"\ndepends_on = [\"merge\"]\n";

fn seed_timeline_repo(home: &Path, id: &str) -> PathBuf {
    let repo = seed_repo(home, "repo-a");
    seed_spec(&repo, id, "ready-for-agent", "Timeline run", "Body.");
    seed_run(
        &repo,
        id,
        "blocked",
        "test@01",
        &[
            ("analyze", "-", 1, "done", "2026-11-21T11:00:00Z"),
            ("approve-plan", "-", 1, "waiting", "2026-11-21T11:01:00Z"),
            ("approve-plan", "-", 1, "done", "2026-11-21T11:02:00Z"),
            ("code", "01", 1, "done", "2026-11-21T11:03:00Z"),
            ("test", "01", 1, "passed", "2026-11-21T11:04:00Z"),
            (
                "test",
                "01",
                1,
                "sent-back:code:gate_passed",
                "2026-11-21T11:05:00Z",
            ),
            ("code", "01", 2, "done", "2026-11-21T11:06:00Z"),
            ("test", "01", 2, "failed", "2026-11-21T11:08:00Z"),
            ("merge", "01", 1, "done", "2026-11-21T11:10:00Z"),
            ("cleanup", "-", 1, "done", "2026-11-21T11:12:00Z"),
        ],
    );
    seed_workflow(&repo, id, TIMELINE_WORKFLOW);
    seed_task(&repo, id, 1, "First task");
    let dir = issue_dir(&repo, id);
    std::fs::create_dir_all(dir.join("repairs")).expect("repairs folder");
    std::fs::write(
        dir.join("repairs/01.md"),
        "---\nstep: test\ntask: 01\nattempt: 2\nof: 3\noutcome: failed\n\
         at: 2026-11-21T11:08:00Z\n---\n\n# Repair 01\n\ncargo test failed on task 01\n",
    )
    .expect("repair");
    seed_session(
        &repo,
        id,
        "analyze.md",
        "analyze",
        1,
        "I analyzed the request.",
    );
    for evidence in [
        StepEvidence {
            step: "analyze".to_owned(),
            kind: "harness".to_owned(),
            attempt: 1,
            round: Some(1),
            outcome: "done".to_owned(),
            started: "2026-11-21T11:00:00Z".to_owned(),
            finished: "2026-11-21T11:02:00Z".to_owned(),
            duration_ms: 120_000,
            session: Some("ses_analyze".to_owned()),
            ..StepEvidence::default()
        },
        StepEvidence {
            step: "approve-plan".to_owned(),
            kind: "question".to_owned(),
            attempt: 1,
            round: Some(1),
            outcome: "done".to_owned(),
            waited_ms: Some(30_000),
            ..StepEvidence::default()
        },
        StepEvidence {
            step: "code".to_owned(),
            task: Some(1),
            kind: "harness".to_owned(),
            attempt: 2,
            round: Some(2),
            outcome: "done".to_owned(),
            duration_ms: 60_000,
            ..StepEvidence::default()
        },
        StepEvidence {
            step: "test".to_owned(),
            task: Some(1),
            kind: "gate".to_owned(),
            attempt: 1,
            round: Some(1),
            outcome: "passed".to_owned(),
            duration_ms: 5_000,
            exit_code: Some(0),
            ..StepEvidence::default()
        },
        StepEvidence {
            step: "test".to_owned(),
            task: Some(1),
            kind: "gate".to_owned(),
            attempt: 2,
            round: Some(2),
            outcome: "failed".to_owned(),
            duration_ms: 10_000,
            exit_code: Some(1),
            output: Some("assertion failed".to_owned()),
            ..StepEvidence::default()
        },
        StepEvidence {
            step: "merge".to_owned(),
            task: Some(1),
            kind: "merge".to_owned(),
            attempt: 1,
            round: Some(1),
            outcome: "done".to_owned(),
            duration_ms: 2_000,
            commit: Some("abc123def4567890".to_owned()),
            ..StepEvidence::default()
        },
    ] {
        evidence.write(&dir).expect("step evidence");
    }
    repo
}

#[gpui_kit::gpui::test]
fn the_timeline_rail_derives_the_record_and_selects_the_event_step(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("timeline");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_timeline_repo(&home, "run-timeline");

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_card_from_end(cx, &page, 0);

    // The rail's third view is reachable from the Steps header.
    assert!(cx.debug_bounds("flow-rail-mode-workflow").is_some());
    click(cx, "flow-rail-mode-timeline");
    assert!(cx.debug_bounds("flow-rail-timeline").is_some());
    assert!(
        has_label_containing(cx, "10 events"),
        "the count names the derived events: {:?}",
        labels(cx)
    );
    for index in 0..10 {
        assert!(
            cx.debug_bounds(selector(&format!("flow-timeline-event-{index}")))
                .is_some(),
            "event {index} is drawn"
        );
    }
    // Gate pass/fail, question wait/answer, edge round, merge and cleanup are
    // all real events, in the record's chronological order.
    for needle in [
        "step done",
        "waiting for your answer",
        "answered",
        "gate passed",
        "gate failed",
        "sent back to code (gate_passed)",
        "merged",
        "cleaned up",
        "exit 1",
        "cargo test failed on task 01",
        "commit abc123def456",
    ] {
        assert!(
            has_label_containing(cx, needle),
            "the timeline names {needle:?}: {:?}",
            labels(cx)
        );
    }

    // Selecting an event selects its real step and task, and the record and
    // Steps rail follow; switching back shows the same selection.
    click(cx, "flow-timeline-event-3");
    assert_eq!(selected_step(cx, &page).as_deref(), Some("code"));
    assert_eq!(
        page.read_with(cx, |page, _| {
            let key = page.selected_run_for_probe().expect("run open");
            page.view_state_for_probe()
                .selected_task_for_step(key, "code")
        }),
        Some(1)
    );
    click(cx, "flow-rail-mode-steps");
    assert_eq!(
        selected_step(cx, &page).as_deref(),
        Some("code"),
        "the selected step stays in sync with the Steps rail"
    );
    click(cx, "flow-rail-mode-timeline");

    // Compact condenses by step/task: attempts, rounds, recorded work.
    click(cx, "flow-timeline-mode-compact");
    assert!(cx.debug_bounds("flow-timeline-compact-0").is_some());
    assert!(
        has_label_containing(cx, "2 attempts"),
        "compact counts recorded attempts: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "rounds 1, 2"),
        "compact lists the recorded rounds: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "recorded 10s"),
        "compact reads the recorded duration of the test gate: {:?}",
        labels(cx)
    );
    click(cx, "flow-timeline-compact-3");
    assert_eq!(selected_step(cx, &page).as_deref(), Some("test"));

    // Raw replays the record's log rows, and a row still selects its step.
    click(cx, "flow-timeline-mode-raw");
    assert!(cx.debug_bounds("flow-timeline-raw-0").is_some());
    assert!(
        has_label_containing(cx, "| test | 01 | 2 | failed | 2026-11-21T11:08:00Z |"),
        "raw shows the record row verbatim: {:?}",
        labels(cx)
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_timeline_opens_for_a_paused_run(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("timeline-paused");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(
        &repo,
        "run-paused",
        "ready-for-agent",
        "Paused run",
        "Body.",
    );
    seed_run(
        &repo,
        "run-paused",
        "paused",
        "code@01",
        &[
            ("analyze", "-", 1, "done", "2026-11-21T11:00:00Z"),
            ("code", "01", 1, "done", "2026-11-21T11:03:00Z"),
        ],
    );
    seed_workflow(
        &repo,
        "run-paused",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\n\
         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n",
    );
    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_card_from_end(cx, &page, 0);
    click(cx, "flow-rail-mode-timeline");
    assert!(cx.debug_bounds("flow-timeline-event-0").is_some());
    assert!(cx.debug_bounds("flow-timeline-event-1").is_some());
    click(cx, "flow-timeline-event-1");
    assert_eq!(selected_step(cx, &page).as_deref(), Some("code"));
    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_timeline_opens_for_a_held_result(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("timeline-held");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-held", "ready-for-agent", "Held run", "Body.");
    seed_held_run(
        &repo,
        "run-held",
        "blocked",
        "approve-result",
        &[
            ("summary", "-", 1, "done", "2026-11-21T11:00:00Z"),
            ("approve-result", "-", 1, "held", "2026-11-21T11:05:00Z"),
        ],
    );
    seed_workflow(
        &repo,
        "run-held",
        "[[step]]\nid = \"summary\"\nkind = \"harness\"\nskill = \"summary\"\n\n\
         [[step]]\nid = \"approve-result\"\nkind = \"question\"\ndepends_on = [\"summary\"]\n",
    );
    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_card_from_end(cx, &page, 0);
    click(cx, "flow-rail-mode-timeline");
    assert!(cx.debug_bounds("flow-timeline-event-0").is_some());
    assert!(cx.debug_bounds("flow-timeline-event-1").is_some());
    assert!(
        has_label_containing(cx, "held"),
        "the held row is derived from the record: {:?}",
        labels(cx)
    );
    click(cx, "flow-timeline-event-1");
    assert_eq!(selected_step(cx, &page).as_deref(), Some("approve-result"));
    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_run_screen_shows_the_budget_and_last_known_live_state_without_a_driver(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("live-stale");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-live", "ready-for-agent", "Live run", "Body.");
    seed_workflow(
        &repo,
        "run-live",
        "[[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n",
    );
    seed_task(&repo, "run-live", 1, "First task");
    let dir = issue_dir(&repo, "run-live");
    std::fs::write(
        dir.join("run.md"),
        "---\nissue: run-live\nworkflow: implement\nrevision: 7\nmax_attempts: 5\n\
         running: code@01\nstatus: running\nstarted: 2026-11-21T11:00:00Z\n\
         updated: 2026-11-21T12:10:00Z\n---\n\n# Run: implement\n\n## Log\n\n\
         | Step | Task | Attempt | Outcome | At |\n| --- | --- | --- | --- | --- |\n",
    )
    .expect("run.md");
    StepEvidence {
        step: "code".to_owned(),
        task: Some(1),
        kind: "harness".to_owned(),
        attempt: 1,
        round: Some(1),
        outcome: "running".to_owned(),
        started: "2026-11-21T12:00:00Z".to_owned(),
        finished: String::new(),
        session: Some("ses_live".to_owned()),
        progress_status: Some("busy".to_owned()),
        progress_at: Some("2026-11-21T12:01:00Z".to_owned()),
        ..StepEvidence::default()
    }
    .write_running(&dir)
    .expect("running evidence");

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_card_from_end(cx, &page, 0);

    // The budget is a compact fact chip in the step bar, not a separate band.
    assert!(cx.debug_bounds("flow-run-budget").is_none());
    assert!(cx.debug_bounds("flow-record-budget-chip").is_some());
    assert!(
        has_label_containing(cx, "Attempt budget 5"),
        "the recorded budget is visible: {:?}",
        labels(cx)
    );
    assert!(
        cx.debug_bounds("flow-record-budget-meta").is_none(),
        "the step header does not repeat the run's budget: {:?}",
        labels(cx)
    );

    // A record that says running with no worker behind it is stale history,
    // never live motion: it names the open session and its last known state.
    assert!(cx.debug_bounds("flow-run-focus-spinner").is_none());
    assert!(cx.debug_bounds("flow-run-live").is_some());
    assert!(
        cx.debug_bounds("flow-record-live").is_none(),
        "the live session line is not repeated a second time inside the record"
    );
    for needle in [
        "Last known state:",
        "session ses_live",
        "busy",
        "no live worker drives it",
    ] {
        assert!(
            has_label_containing(cx, needle),
            "the stale live line names {needle:?}: {:?}",
            labels(cx)
        );
    }
    assert!(
        !labels(cx).iter().any(|label| label.contains("elapsed")),
        "a stale attempt never claims elapsed time: {:?}",
        labels(cx)
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_run_overflow_menu_works_from_the_keyboard_and_returns_focus(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("menu-keyboard");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_spec(&repo, "run-menu", "ready-for-agent", "Menu run", "Body.");
    seed_run(
        &repo,
        "run-menu",
        "done",
        "cleanup",
        &[("cleanup", "-", 1, "done", "2026-11-21T11:12:00Z")],
    );
    seed_workflow(
        &repo,
        "run-menu",
        "[[step]]\nid = \"cleanup\"\nkind = \"cleanup\"\n",
    );

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_card_from_end(cx, &page, 0);
    let run_focus = page.read_with(cx, |page, _| page.run_focus_handle());

    // The trigger is a tab stop; a click focuses it and opens the menu.
    click(cx, "flow-run-overflow");
    assert!(cx.debug_bounds("flow-run-menu").is_some());
    let trigger_focus = page.read_with(cx, |page, _| page.run_menu_trigger_focus_for_probe());
    assert_eq!(
        cx.update(|window, cx| window.focused(cx)),
        trigger_focus,
        "the overflow trigger takes focus"
    );
    // Escape closes the menu and leaves focus on the focused trigger.
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-run-menu").is_none(),
        "Escape closes the overflow menu"
    );
    assert_eq!(
        cx.update(|window, cx| window.focused(cx)),
        trigger_focus,
        "Escape leaves focus on the trigger"
    );
    // Enter on the focused trigger opens it again without a pointer.
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-run-menu").is_some(),
        "Enter opens the overflow menu from the focused trigger"
    );
    // ArrowDown moves focus to the first row, ArrowDown again to the second,
    // ArrowUp back to the first; Enter activates Copy run id.
    cx.simulate_keystrokes("down");
    settle(cx);
    cx.simulate_keystrokes("down");
    settle(cx);
    cx.simulate_keystrokes("up");
    settle(cx);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-run-menu").is_none(),
        "activating a row closes the menu"
    );
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some("run-menu".to_owned()),
        "the keyboard-activated Copy run id row ran its action"
    );
    assert_eq!(
        cx.update(|window, cx| window.focused(cx)),
        Some(run_focus),
        "closing an activated row returns focus to the Run pane"
    );

    cleanup(home);
}

/// A committed repository with one rerun-able run: two gates `a` and `b`, a
/// blocked record whose current step is `a` (a done, b failed), or a completed
/// record for the closed refusal.
fn seed_rerun_probe_repo(home: &Path, status: &str) -> PathBuf {
    let repo = home.join("repo-rerun");
    std::fs::create_dir_all(repo.join("src")).expect("repository folder");
    run_git(&repo, &["init", "--initial-branch=main", "--quiet"]);
    run_git(&repo, &["config", "user.email", "probe@example.com"]);
    run_git(&repo, &["config", "user.name", "UI Probe"]);
    run_git(&repo, &["config", "commit.gpgsign", "false"]);
    std::fs::write(repo.join("src/lib.rs"), "alpha\n").expect("main's file");

    let issue = repo.join(".scratch/demo");
    std::fs::create_dir_all(issue.join("issues")).expect("issues folder");
    std::fs::write(
        issue.join("spec.md"),
        "---\nstatus: ready-for-agent\n---\n\n# Rerun probe\n\nBody.\n",
    )
    .expect("spec.md");
    let refused = status == "refused";
    let workflow = if refused {
        "schema = 3\nname = \"implement\"\nrevision = 7\n\n\
         [[step]]\nid = \"code\"\nkind = \"gate\"\ncommand = \"true\"\ncwd = \".\"\n\
         timeout_secs = 30\nper_task = true\n\n\
         [[step]]\nid = \"merge\"\nkind = \"merge\"\nper_task = true\n\
         depends_on = [\"code\"]\n"
    } else {
        "schema = 3\nname = \"implement\"\nrevision = 7\n\n\
         [[step]]\nid = \"a\"\nkind = \"gate\"\ncommand = \"true\"\ncwd = \".\"\n\
         timeout_secs = 30\n\n\
         [[step]]\nid = \"b\"\nkind = \"gate\"\ncommand = \"true\"\ncwd = \".\"\n\
         timeout_secs = 30\ndepends_on = [\"a\"]\n"
    };
    std::fs::write(warp_flow_core::layout::pinned_workflow(&issue), workflow)
        .expect("workflow.toml");
    let task = if refused {
        "# 01: Demo\n\n**What to build:** the first task.\n**Blocked by:** None\n\
         **Status:** resolved\n**Category:** feature\n**Branch:** agent/01-demo\n\
         **Merged:** 1234567890abcdef\n\n- [x] done\n"
    } else {
        "# 01: Demo\n\n**What to build:** the first task.\n**Blocked by:** None\n\
         **Status:** ready-for-agent\n**Category:** feature\n\n- [ ] done\n"
    };
    std::fs::write(issue.join("issues/01-demo.md"), task).expect("task file");
    let rows = if status == "done" {
        "| a | - | 1 | done | 2026-11-21T12:00:00Z |\n| b | - | 1 | done | 2026-11-21T12:01:00Z |\n"
    } else if refused {
        "| code | 01 | 1 | done | 2026-11-21T12:00:00Z |\n\
         | merge | 01 | 1 | merged | 2026-11-21T12:01:00Z |\n"
    } else {
        "| a | - | 1 | done | 2026-11-21T12:00:00Z |\n| b | - | 1 | failed | 2026-11-21T12:01:00Z |\n"
    };
    let step = if refused { "code" } else { "a" };
    let run_status = if refused { "blocked" } else { status };
    let running = if status == "blocked" {
        "running: a\n"
    } else {
        ""
    };
    std::fs::write(
        issue.join("run.md"),
        format!(
            "---\nissue: demo\nworkflow: implement\nrevision: 7\nstep: {step}\n\
             status: {run_status}\n{running}max_attempts: 3\nstarted: 2026-11-21T11:00:00Z\n\
             updated: 2026-11-21T12:00:00Z\n---\n\n# Run: implement\n\n## Log\n\n\
             | Step | Task | Attempt | Outcome | At |\n| --- | --- | --- | --- | --- |\n{rows}"
        ),
    )
    .expect("run.md");
    run_git(&repo, &["add", "-A"]);
    run_git(&repo, &["commit", "--quiet", "-m", "rerun probe fixture"]);
    repo
}

#[gpui_kit::gpui::test]
fn rerun_from_this_step_confirms_the_affected_steps_and_records_the_window(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("rerun-ui");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_rerun_probe_repo(&home, "blocked");
    let issue = repo.join(".scratch/demo");
    let run_path = issue.join("run.md");
    let run_before = std::fs::read_to_string(&run_path).expect("run.md");

    let (handle, page) = open_probe_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_card_from_end(cx, &page, 2);
    pump_until_bounds(cx, "flow-selected-step-rerun", "the rerun control");
    assert!(
        cx.debug_bounds("flow-selected-step-a").is_some(),
        "step a is the selected step record"
    );
    // Wait for the background record read to carry the eligible verdict.
    let deadline = Instant::now() + Duration::from_secs(10);
    while has_label_containing(cx, "Checking whether this step can be rerun") {
        assert!(Instant::now() < deadline, "the rerun verdict never landed");
        settle(cx);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        has_label_containing(cx, "Rerun from this step…"),
        "the selected-step area offers Rerun from this step: {:?}",
        labels(cx)
    );
    let base = history_len(cx, &page);
    click(cx, "flow-selected-step-rerun");
    assert!(
        cx.debug_bounds("flow-review-modal").is_some(),
        "Rerun from this step opens the shared confirmation"
    );
    assert_eq!(history_len(cx, &page), base + 1);
    let content = page
        .read_with(cx, |page, _| page.review_modal_content_for_probe())
        .expect("the shared confirmation is open");
    assert_eq!(content.title, "Rerun from this step");
    assert_eq!(content.confirm_label, "Rerun from this step");
    let will_rerun = content
        .rows
        .iter()
        .find(|row| row.label == "Will rerun")
        .map(|row| row.value.clone())
        .expect("Will rerun row");
    assert!(
        will_rerun.contains("a, b"),
        "the confirmation names the target and downstream steps: {will_rerun}"
    );
    assert!(
        has_label_containing(cx, "step_windows: a@<row index>"),
        "the confirmation names the record marker: {:?}",
        labels(cx)
    );

    // Esc closes without sending anything and returns the history step.
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(cx.debug_bounds("flow-review-modal").is_none());
    assert_eq!(history_len(cx, &page), base);
    assert_eq!(
        std::fs::read_to_string(&run_path).expect("run.md"),
        run_before,
        "closing the modal mutates nothing"
    );

    click(cx, "flow-selected-step-rerun");
    assert!(cx.debug_bounds("flow-review-modal").is_some());
    click(cx, "flow-review-confirm");
    assert!(
        cx.debug_bounds("flow-review-modal").is_none(),
        "confirm closes the modal: {:?}",
        page.read_with(cx, |page, _| page.review_modal_error_for_probe())
    );
    assert_eq!(history_len(cx, &page), base);
    let mut recorded = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        settle(cx);
        let run = std::fs::read_to_string(&run_path).expect("run.md");
        if run.contains("step_windows: a@2") {
            recorded = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(recorded, "the engine wrote step_windows to run.md");
    let run = warp_flow_core::Document::read(&run_path).expect("run.md parses");
    assert_eq!(run.front.get("step_windows"), Some("a@2"));
    assert!(
        run.body.contains("**Record:** rerun from `a`"),
        "{}",
        run.body
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn rerun_from_this_step_is_disabled_with_the_reason_when_the_record_is_closed(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("rerun-ui-closed");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_rerun_probe_repo(&home, "refused");
    let issue = repo.join(".scratch/demo");
    let run_path = issue.join("run.md");
    let run_before = std::fs::read_to_string(&run_path).expect("run.md");

    let (handle, page) = open_probe_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_card_from_end(cx, &page, 1);
    pump_until_bounds(
        cx,
        "flow-selected-step-rerun-reason",
        "the rerun refusal reason",
    );
    assert!(
        has_label_containing(cx, "already landed"),
        "the disabled rerun shows the engine's merge-barrier reason: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "Rerun from this step…, unavailable"),
        "the disabled control announces itself unavailable: {:?}",
        labels(cx)
    );
    let base = history_len(cx, &page);
    click(cx, "flow-selected-step-rerun");
    assert!(
        cx.debug_bounds("flow-review-modal").is_none(),
        "a disabled rerun opens nothing"
    );
    assert_eq!(history_len(cx, &page), base);
    assert_eq!(
        std::fs::read_to_string(&run_path).expect("run.md"),
        run_before
    );

    cleanup(home);
}
