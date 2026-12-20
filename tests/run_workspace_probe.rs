//! Headless probes for the Run tab's workspace frame: the resizable 60/40
//! main/Steps split, the pinned-workflow rail, step selection and history, and
//! the state-focus cards that read the real record.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use gpui::{
    Modifiers, MouseButton, Point, Role, TestAppContext, VisualTestContext, WindowHandle, px, size,
};
use gpui_kit::test::TestQueryExt as _;
use warp_flow::app::Launch;
use warp_flow::theme;
use warp_flow::ui::window::FlowApp;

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
    (handle, page.expect("the window entity exists"))
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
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
fn the_rail_collapses_to_a_56_px_mini_rail_and_keeps_its_ratio(cx: &mut TestAppContext) {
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

    click(cx, "flow-rail-step-draft");
    click(cx, "flow-rail-separator");
    cx.simulate_keystrokes("left");
    settle(cx);
    let ratio = ratio_of(cx, &page);
    assert!((ratio - 0.42).abs() < 0.001);

    click(cx, "flow-rail-collapse");
    assert!(
        cx.debug_bounds("flow-run-rail").is_none(),
        "the full rail is replaced by the mini rail"
    );
    assert!(
        cx.debug_bounds("flow-rail-separator").is_none(),
        "there is nothing to drag while collapsed"
    );
    let mini = bounds(cx, "flow-rail-mini");
    let width = f32::from(mini.size.width);
    assert!(
        (48.0..=60.0).contains(&width),
        "the mini rail is 56 px wide: {width}"
    );
    assert!(
        cx.debug_bounds("flow-rail-expand").is_some(),
        "the mini rail offers the restore button"
    );
    assert!(
        page.read_with(cx, |page, _| page.view_state_for_probe().rail_collapsed()),
        "collapse is the session's view state"
    );
    assert_eq!(ratio_of(cx, &page), ratio, "collapsing keeps the fraction");

    // The collapsed rail and the selected step survive a tab switch.
    click(cx, "flow-nav-workflow");
    click(cx, "flow-nav-run");
    assert!(cx.debug_bounds("flow-rail-mini").is_some());
    assert_eq!(selected_step(cx, &page).as_deref(), Some("draft"));

    click(cx, "flow-rail-expand");
    assert!(cx.debug_bounds("flow-run-rail").is_some());
    assert!(cx.debug_bounds("flow-rail-separator").is_some());
    assert!(!page.read_with(cx, |page, _| page.view_state_for_probe().rail_collapsed()));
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

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-groups");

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

    let progress = cx.update(|window, _| window.find_by_label("2/13 done"));
    assert_eq!(progress.role(), Some(Role::Status));
    assert!(
        cx.debug_bounds("flow-rail-progress").is_some(),
        "the rail names its real done count"
    );

    let outcomes = cx.update(|window, _| {
        [
            window.find_by_label("draft: done").role(),
            window.find_by_label("sign-off: done").role(),
            window.find_by_label("build-all: running").role(),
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
    assert!(
        cx.update(|window, _| window.try_find_by_label("build-all: running").is_some()),
        "the running step's outcome carries a status role"
    );
    let attention = cx.update(|window, _| window.find_by_label("build-all attention: running"));
    assert_eq!(attention.role(), Some(Role::Status));

    // The two log rows for build-all are 12:02 and 12:07: a real five-minute
    // span. A step with no timestamps keeps the dash.
    let duration = cx.update(|window, _| window.find_by_label("build-all duration: 5m 00s"));
    assert_eq!(duration.role(), Some(Role::Status));
    let no_duration = cx.update(|window, _| window.find_by_label("unit duration: —"));
    assert_eq!(no_duration.role(), Some(Role::Status));

    cleanup(home);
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

    click(cx, "flow-nav-workflow");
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
        cx.update(|window, _| window.try_find_by_label("1/2 done").is_some()),
        "the fallback still reports the real progress"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_triage_and_ready_focus_offer_start_with_the_real_spec_summary(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("ready");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    for (id, status, title, body) in [
        (
            "run-triage",
            "needs-triage",
            "Triage",
            "The real triage request.",
        ),
        (
            "run-ready",
            "ready-for-agent",
            "Ready",
            "The real ready request.",
        ),
    ] {
        seed_spec(&repo, id, status, title, body);
        seed_workflow(
            &repo,
            id,
            "[[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\n",
        );
    }

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    click(cx, "flow-card-repo-a-run-triage");
    assert!(cx.debug_bounds("flow-run-focus-triage").is_some());
    assert!(cx.debug_bounds("flow-run-focus-start").is_some());
    assert!(cx.debug_bounds("flow-run-start").is_some());
    assert!(
        cx.update(
            |window, _| window.find_by_label("The real triage request.").role()
                == Some(Role::Status)
        ),
        "the real spec paragraph is the focus summary"
    );
    assert!(
        cx.debug_bounds("flow-run-focus-ready").is_none(),
        "triage and ready are distinct focus cards"
    );

    click(cx, "flow-run-back");
    click(cx, "flow-card-repo-a-run-ready");
    assert!(cx.debug_bounds("flow-run-focus-ready").is_some());
    assert!(cx.debug_bounds("flow-run-focus-start").is_some());
    assert!(cx.debug_bounds("flow-run-focus-triage").is_none());
    assert!(cx.update(
        |window, _| window.find_by_label("The real ready request.").role() == Some(Role::Status)
    ));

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
    let current = cx.update(|window, _| window.find_by_label("Current step: code task 02"));
    assert_eq!(current.role(), Some(Role::Status));
    let next = cx.update(|window, _| window.find_by_label("Next step: test"));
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

    assert!(cx.debug_bounds("flow-run-focus-landed").is_some());
    assert!(cx.debug_bounds("flow-run-focus-start").is_none());
    assert!(cx.debug_bounds("flow-run-focus-resume").is_none());
    assert!(cx.debug_bounds("flow-run-focus-retry").is_none());
    let state = cx.update(|window, _| window.find_by_label("Run state: merged"));
    assert_eq!(state.role(), Some(Role::Status));
    assert!(
        cx.update(
            |window, _| window.find_by_label("Workflow: implement@7").role() == Some(Role::Status)
        ),
        "the recorded workflow is a landing fact"
    );
    assert!(
        cx.update(
            |window, _| window.find_by_label("Recorded attempts: 2").role() == Some(Role::Status)
        ),
        "the record's attempt count is a landing fact"
    );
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
    assert!(cx.debug_bounds("flow-selected-step").is_some());
    assert!(cx.debug_bounds("flow-record-what-happened").is_some());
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
