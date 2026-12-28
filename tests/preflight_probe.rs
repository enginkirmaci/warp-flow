//! Headless probes for the read-only preflight band on the New run page and
//! the Run screen: the same collected doctor findings the CLI prints, with a
//! fix, shown before the person acts.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard};

use gpui::{Modifiers, Point, TestAppContext, VisualTestContext, WindowHandle, px, size};
use gpui_kit::test::TestQueryExt as _;
use warp_flow::app::Launch;
use warp_flow::store;
use warp_flow::theme;
use warp_flow::ui::window::FlowApp;

static HOME_LOCK: Mutex<()> = Mutex::new(());

fn hold_home() -> MutexGuard<'static, ()> {
    HOME_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn scratch_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!(
        "warpflow-preflight-probe-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&home);
    fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: every probe holds HOME_LOCK for its whole scenario.
    unsafe { std::env::set_var("HOME", &home) };
    home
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

/// A committed repository on `main` with one harness flow and `.scratch/`
/// unignored (the protocol's standard setup), so a clean checkout has no
/// preflight finding at all.
fn seed_repo(home: &Path, name: &str) -> PathBuf {
    let repo = home.join(name);
    fs::create_dir_all(repo.join(".scratch")).expect("repository folder");
    git(&repo, &["init", "--initial-branch=main", "--quiet"]);
    git(&repo, &["config", "user.email", "probe@example.com"]);
    git(&repo, &["config", "user.name", "UI Probe"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    fs::write(repo.join("README.md"), "# Probe repo\n").expect("readme");
    let flow = repo.join(".flow/workflow.toml");
    fs::create_dir_all(flow.parent().expect("flow folder")).expect("flow folder");
    fs::write(
        &flow,
        "schema = 3\nname = \"implement\"\nrevision = 1\n\n[[step]]\nid = \"code\"\n\
         kind = \"harness\"\nskill = \"code\"\nper_task = false\n",
    )
    .expect("flow");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "--quiet", "-m", "probe"]);
    repo
}

/// One ready run under `repo`: spec, pinned workflow, no `run.md` yet.
fn seed_ready_run(repo: &Path, id: &str) {
    let dir = repo.join(".scratch").join(id);
    fs::create_dir_all(&dir).expect("issue folder");
    fs::write(
        dir.join("spec.md"),
        "---\nstatus: ready-for-agent\n---\n\n# Ready run\n\nBody.\n",
    )
    .expect("spec.md");
    fs::write(
        warp_flow_core::layout::pinned_workflow(&dir),
        "schema = 3\nname = \"implement\"\nrevision = 1\n\n[[step]]\nid = \"code\"\n\
         kind = \"harness\"\nskill = \"code\"\nper_task = false\n",
    )
    .expect("workflow.toml");
}

fn open_app(
    cx: &mut TestAppContext,
    repos: Vec<PathBuf>,
) -> (WindowHandle<FlowApp>, gpui::Entity<FlowApp>) {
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
    (handle, page)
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

fn open_new_run(cx: &mut VisualTestContext) {
    click(cx, "flow-runs-new");
    assert!(
        cx.debug_bounds("flow-new-run").is_some(),
        "the New run page opens"
    );
}

#[gpui_kit::gpui::test]
fn the_new_run_preflight_shows_the_branch_trap_and_stays_quiet_on_clean_main(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("branch");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    let (handle, _page) = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    open_new_run(cx);
    assert!(
        cx.debug_bounds("flow-new-run-preflight").is_none(),
        "a clean checkout on main reports no preflight finding: {:?}",
        labels(cx)
    );

    // A feature branch is the blocking finding the CLI doctor prints; the
    // page's preflight shows the same reason and fix before Create.
    git(&repo, &["checkout", "--quiet", "-b", "feature"]);
    click(cx, "flow-new-run-cancel");
    assert!(cx.debug_bounds("flow-new-run").is_none());
    open_new_run(cx);
    assert!(
        cx.debug_bounds("flow-new-run-preflight").is_some(),
        "a feature branch is reported on the New run page"
    );
    assert!(cx.debug_bounds("flow-new-run-preflight-0").is_some());
    assert!(
        has_label_containing(cx, "not `main`"),
        "the finding names the branch trap: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "checkout main"),
        "the finding carries the fix: {:?}",
        labels(cx)
    );

    // Back on main the band is gone again: the preflight follows the real
    // checkout, it is not stuck on the first reading.
    git(&repo, &["checkout", "--quiet", "main"]);
    click(cx, "flow-new-run-cancel");
    open_new_run(cx);
    assert!(
        cx.debug_bounds("flow-new-run-preflight").is_none(),
        "back on main the preflight is quiet: {:?}",
        labels(cx)
    );
}

#[gpui_kit::gpui::test]
fn the_new_run_preflight_warns_when_scratch_is_ignored(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("ignored");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    fs::write(repo.join(".gitignore"), ".scratch/\n").expect(".gitignore");
    git(&repo, &["add", ".gitignore"]);
    git(&repo, &["commit", "--quiet", "-m", "ignore scratch"]);
    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    open_new_run(cx);
    assert!(
        cx.debug_bounds("flow-new-run-preflight").is_some(),
        "an ignored .scratch is the warning the doctor reports: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "stages nothing"),
        "the warning names the consequence: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "stop ignoring `.scratch/`"),
        "the warning carries the fix: {:?}",
        labels(cx)
    );
}

#[gpui_kit::gpui::test]
fn the_run_screen_preflights_start_with_the_branch_error_and_keeps_start(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("run");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    seed_ready_run(&repo, "run-ready");
    let (handle, _page) = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    click(cx, "flow-card-repo-a-run-ready");
    assert!(cx.debug_bounds("flow-run-focus-ready").is_some());
    assert!(cx.debug_bounds("flow-run-focus-start").is_some());
    assert!(
        cx.debug_bounds("flow-run-preflight").is_none(),
        "a clean main run has nothing blocking to preflight: {:?}",
        labels(cx)
    );

    // Back to the board, switch the checkout to a feature branch and reopen
    // the same run: the Run screen's preflight names the trap with its fix and
    // leaves Start visible.
    click(cx, "flow-run-back");
    git(&repo, &["checkout", "--quiet", "-b", "feature"]);
    click(cx, "flow-card-repo-a-run-ready");
    assert!(cx.debug_bounds("flow-run-focus-start").is_some());
    assert!(
        cx.debug_bounds("flow-run-preflight").is_some(),
        "the Run screen preflights Start with the branch error: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "not `main`"),
        "the band names the branch: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "checkout main"),
        "the band carries the fix: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "Preflight: 1 blocking"),
        "the band counts the blocking finding: {:?}",
        labels(cx)
    );
}

#[gpui_kit::gpui::test]
fn the_run_preflight_warns_before_a_session_would_fall_back_to_the_default_agent(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("fallback");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home, "repo-a");
    let issue = repo.join(".scratch/run-ready");
    seed_ready_run(&repo, "run-ready");
    // The run's pinned flow assigns its code step to the flow's agent, and
    // the pinned policy names it — this machine has not approved that agent.
    fs::write(
        warp_flow_core::layout::pinned_workflow(&issue),
        "schema = 3\nname = \"implement\"\nrevision = 1\n\n[[step]]\nid = \"code\"\n\
         kind = \"harness\"\nskill = \"code\"\nagent = \"warp-flow-preflight-fallback-a1b2c3\"\nper_task = false\n",
    )
    .expect("workflow.toml");
    let policy = warp_flow_core::isolation::Policy::base(
        "implement",
        "warp-flow-preflight-fallback-a1b2c3",
        vec!["code".to_owned()],
    );
    fs::create_dir_all(warp_flow_core::layout::pinned_agents_dir(&issue))
        .expect("pinned agents folder");
    fs::write(
        warp_flow_core::layout::pinned_policy(&issue, "warp-flow-preflight-fallback-a1b2c3"),
        policy.to_toml().expect("policy"),
    )
    .expect("pinned policy");

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);
    click(cx, "flow-card-repo-a-run-ready");
    assert!(cx.debug_bounds("flow-run-focus-start").is_some());
    assert!(
        cx.debug_bounds("flow-run-preflight").is_some(),
        "the fallback warning is shown before Start: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(
            cx,
            "has not approved the flow's agent `warp-flow-preflight-fallback-a1b2c3`"
        ),
        "the warning names the unapproved agent: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "step(s) code"),
        "the warning names the affected step: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "Preflight: 1 warning"),
        "the fallback warning is advisory, not blocking: {:?}",
        labels(cx)
    );
}
