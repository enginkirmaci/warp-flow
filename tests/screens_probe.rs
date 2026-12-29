//! Headless probe for the screen shell: a run's screens are reachable from the
//! rail, the board comes back, and the run screen is still the window's own.
//!
//! The screens themselves are probed where they are built; this proves the
//! routing they hang off, and that opening a run did not stop being the board's
//! Enter.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use gpui::{
    Bounds, Modifiers, Pixels, Point, Role, TestAppContext, VisualTestContext, WindowHandle, px,
    size,
};
use gpui_kit::test::TestQueryExt as _;
use gpui_kit::test::TestWindowExt as _;
use warp_flow::app::Launch;
use warp_flow::store::RunFilter;
use warp_flow::theme;
use warp_flow::ui::window::FlowApp;

/// `HOME` is process-global and `gpui_kit::init` resolves the shared settings
/// from it, so the scenario takes it for its whole run.
static HOME_LOCK: Mutex<()> = Mutex::new(());

fn hold_home() -> MutexGuard<'static, ()> {
    HOME_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn scratch_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!(
        "warpflow-screens-probe-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: the probe holds HOME_LOCK for its whole scenario.
    unsafe { std::env::set_var("HOME", &home) };
    home
}

fn seed_repo(home: &Path) -> PathBuf {
    let repo = home.join("repo-a");
    let issue = repo.join(".scratch/demo-run");
    std::fs::create_dir_all(issue.join("issues")).expect("issue folder");
    std::fs::write(
        issue.join("spec.md"),
        "---\nstatus: ready-for-agent\n---\n\n# A routed run\n\nBody.\n",
    )
    .expect("spec.md");
    std::fs::write(
        issue.join("run.md"),
        "---\nissue: demo-run\nworkflow: implement\nrevision: 1\nstatus: running\n\
         step: code\n---\n\n# Run\n\n## Log\n\n| Step | Task | Attempt | Outcome | At |\n\
         | --- | --- | --- | --- | --- |\n| code | 01 | 1 | done | 12:00 |\n",
    )
    .expect("run.md");
    std::fs::write(
        warp_flow_core::layout::pinned_workflow(&issue),
        "schema = 3\nname = \"implement\"\nrevision = 1\n\n[[step]]\nid = \"code\"\n\
         kind = \"harness\"\nskill = \"code\"\nper_task = true\n",
    )
    .expect("workflow.toml");
    std::fs::write(
        issue.join("issues/01-task.md"),
        "# 01: The one task\n\n**What to build:** a thing.\n**Blocked by:** None\n\
         **Status:** ready-for-agent\n**Category:** feature\n",
    )
    .expect("task file");
    repo
}

/// A repository with one waiting run and `questions` open question files.
fn seed_waiting_repo(home: &Path, questions: u32) -> PathBuf {
    let repo = home.join("repo-a");
    let issue = repo.join(".scratch/demo-run");
    std::fs::create_dir_all(issue.join("questions")).expect("questions folder");
    std::fs::write(issue.join("spec.md"), "# A run waiting on a person\n").expect("spec.md");
    std::fs::write(
        issue.join("run.md"),
        "---\nissue: demo-run\nworkflow: implement\nrevision: 1\nstatus: waiting\n\
         step: approve-plan\n---\n\n# Run\n\n## Log\n\n\
         | Step | Task | Attempt | Outcome | At |\n\
         | --- | --- | --- | --- | --- |\n\
         | approve-plan | - | 1 | waiting | 12:00 |\n",
    )
    .expect("run.md");
    for number in 1..=questions {
        std::fs::write(
            issue.join(format!("questions/{number:02}.md")),
            format!(
                "---\nkind: approve\noptions: yes, no\nasked_by: approve-plan\n\
                 state: open\n---\n\n# Question {number:02}: Approve the plan?\n\n\
                 An answer is written back into this file.\n"
            ),
        )
        .expect("question file");
    }
    repo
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
            page.set_filter_for_probe(RunFilter::All, cx);
        });
    });
    handle
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..3 {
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

/// One control as the accessibility tree reports it: the role and the name a
/// screen reader hears, the state it announces and the point it names. This is
/// the same native information AT-SPI carries; the headless adapter just never
/// builds the platform tree, so the suite reads it through its observation API.
struct Named {
    role: Option<Role>,
    label: String,
    selected: Option<bool>,
    bounds: Bounds<Pixels>,
}

fn named(cx: &mut VisualTestContext, label: &str) -> Named {
    cx.update(|window, _| {
        let element = window.find_by_label(label);
        Named {
            role: element.role(),
            label: element.label().unwrap_or_default().to_owned(),
            selected: element.selected(),
            bounds: element.bounds(),
        }
    })
}

fn window_has_label(cx: &mut VisualTestContext, label: &str) -> bool {
    cx.update(|window, _| window.try_find_by_label(label).is_some())
}

fn page_tab_names(cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|window, _| {
        window
            .find_all_by_role(Role::Tab)
            .into_iter()
            .filter_map(|element| element.label().map(str::to_owned))
            .collect()
    })
}

#[gpui_kit::gpui::test]
fn the_shell_routes_its_sections_and_a_runs_tabs(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("routing");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home);

    let handle = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // the runs list owns the detail until a run is picked, and the rail is the
    // two work sections and Settings at its foot: About is a Settings group now
    assert!(cx.debug_bounds("flow-board").is_some());
    assert!(
        cx.debug_bounds("flow-detail").is_none(),
        "no run is open before one is picked"
    );
    for section in ["runs", "repos", "settings"] {
        assert!(
            cx.debug_bounds(selector(&format!("flow-rail-{section}")))
                .is_some(),
            "{section} is a rail item"
        );
    }
    assert!(
        cx.debug_bounds("flow-rail-about").is_none(),
        "About is not a rail item: it is the last Settings group"
    );

    // picking a run opens its pane on Run: the list stays and exactly three
    // tabs appear, with no top-level Workflow tab.
    click(cx, "flow-card-repo-a-demo-run");
    assert!(cx.debug_bounds("flow-detail").is_some());
    assert!(
        cx.debug_bounds("flow-runs-all").is_some(),
        "the Runs scope list stays beside the run"
    );
    assert!(
        cx.debug_bounds("flow-run").is_some(),
        "opening a run defaults to the Run tab"
    );
    for tab in ["run", "changes", "documents"] {
        assert!(
            cx.debug_bounds(selector(&format!("flow-nav-{tab}")))
                .is_some(),
            "{tab} is one of the run's three tabs"
        );
    }
    for old in ["flow-nav-workflow", "flow-nav-diff", "flow-nav-artifacts"] {
        assert!(
            cx.debug_bounds(old).is_none(),
            "the retired {old} route is gone"
        );
    }
    let run_head_tabs: Vec<String> = cx.update(|window, _| {
        window
            .within("flow-run-head")
            .find_all_by_role(Role::Tab)
            .into_iter()
            .filter_map(|element| element.label().map(str::to_owned))
            .collect()
    });
    let run_tabs: Vec<String> = run_head_tabs
        .into_iter()
        .filter(|label| !["Runs", "Repos", "Settings"].contains(&label.as_str()))
        .collect();
    assert_eq!(
        run_tabs,
        ["Run", "Changes", "Documents"],
        "the run head shows exactly Run, Changes and Documents"
    );

    // a tab swaps the pane's body, never the column: Changes maps to the
    // review desk and Documents to the issue-folder reader.
    click(cx, "flow-nav-changes");
    assert!(
        cx.debug_bounds("flow-changes-rail").is_some()
            && cx.debug_bounds("flow-diff-pane").is_some(),
        "Changes maps to the review desk"
    );
    assert!(
        cx.debug_bounds("flow-runs-all").is_some(),
        "the Runs list stays beside Changes"
    );
    click(cx, "flow-nav-documents");
    assert!(
        cx.debug_bounds("flow-screen-documents").is_some(),
        "Documents maps to the issue-folder reader"
    );
    assert!(
        cx.debug_bounds("flow-runs-all").is_some(),
        "the Runs list stays beside Documents"
    );
    click(cx, "flow-nav-run");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-run").is_some(),
        "the Run tab is the run's own screen"
    );
    // Leave on Changes so the rail trip below proves the run keeps its tab.
    click(cx, "flow-nav-changes");
    assert!(cx.debug_bounds("flow-changes-rail").is_some());

    // the repository section shows the repository detail, and Settings is a
    // page, not a run
    click(cx, "flow-rail-repos");
    assert!(cx.debug_bounds("flow-repo-detail").is_some());
    assert!(
        cx.debug_bounds("flow-repo-flows").is_some(),
        "Repos opens the repository flow view"
    );
    assert!(
        cx.debug_bounds("flow-workflow-column").is_none(),
        "the workflow editor is not the Repos default"
    );
    click(cx, "flow-rail-settings");
    assert!(cx.debug_bounds("flow-screen-settings").is_some());
    // the section's list picks one group, and the detail shows only that one
    assert!(cx.debug_bounds("flow-settings-appearance").is_some());
    assert!(cx.debug_bounds("flow-settings-about").is_some());
    assert!(cx.debug_bounds("settings-row-text-size").is_some());
    assert!(
        cx.debug_bounds("settings-row-folder").is_none(),
        "the Files group is not on the Appearance page"
    );
    click(cx, "flow-settings-files");
    assert!(cx.debug_bounds("settings-row-folder").is_some());
    assert!(
        cx.debug_bounds("settings-row-text-size").is_none(),
        "Appearance left with its group"
    );
    // the About page is the last Settings group: the installed family, this
    // build and the license, still the kit's own screen
    click(cx, "flow-settings-about");
    assert!(
        cx.debug_bounds("flow-about").is_some(),
        "the About group shows the family's page"
    );
    assert!(
        cx.debug_bounds("flow-screen-settings").is_none(),
        "the settings rows leave when About takes the detail"
    );
    assert!(
        cx.debug_bounds("flow-list").is_none(),
        "the group list makes way for the About page's own family list"
    );
    assert!(
        cx.debug_bounds("about-list").is_some(),
        "the About page brings the installed family with it"
    );
    // the Legal card's View license opens the family's modal, not a browser tab
    click(cx, "about-link-license");
    assert!(
        cx.debug_bounds("about-license-dialog").is_some(),
        "the license dialog is the suite's modal"
    );
    click(cx, "about-license-close");
    assert!(
        cx.debug_bounds("about-license-dialog").is_none(),
        "closing it takes it away"
    );
    // the About page has its own way back to the Settings groups
    click(cx, "flow-about-back");
    assert!(
        cx.debug_bounds("flow-settings-appearance").is_some(),
        "Back to settings returns to the group list"
    );
    assert!(
        cx.debug_bounds("flow-about").is_none(),
        "the About page leaves with its back link"
    );
    click(cx, "flow-settings-about");
    assert!(
        cx.debug_bounds("flow-about").is_some(),
        "the About group opens again"
    );
    // the rail's Settings item is the way back from the About page to the
    // section's group list
    click(cx, "flow-rail-settings");
    assert!(
        cx.debug_bounds("flow-settings-appearance").is_some(),
        "a second press on Settings returns to its groups"
    );
    assert!(cx.debug_bounds("flow-about").is_none());

    // and Runs brings the scope list back with the run still open on its tab
    click(cx, "flow-rail-runs");
    assert!(
        cx.debug_bounds("flow-runs-all").is_some(),
        "the Runs list comes back"
    );
    assert!(
        cx.debug_bounds("flow-detail").is_some(),
        "the run stays open across a trip through the rail"
    );
    assert!(
        cx.debug_bounds("flow-changes-rail").is_some(),
        "Runs keeps the last run tab open across a trip through the rail"
    );

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn a_plan_rejection_takes_its_note_and_sends_it_with_the_no(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("question-details");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_waiting_repo(&home, 1);

    let handle = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-demo-run");
    assert!(
        cx.debug_bounds("flow-run-question").is_some(),
        "the open question draws its card"
    );
    assert!(
        window_has_label(cx, "Approve the plan") && window_has_label(cx, "Send it back to analyze"),
        "the plan gate offers its two sides"
    );

    click(cx, "flow-answer-no");
    assert!(
        window_has_label(cx, "Send prompt to analyze"),
        "the rejection CTA names where the run goes"
    );
    let path = repo.join(".scratch/demo-run/questions/01.md");
    let question = std::fs::read_to_string(&path).expect("question file");
    assert!(
        !question.contains("answer:"),
        "a chosen side writes nothing until Answer is pressed: {question}"
    );

    click(cx, "flow-answer-field");
    cx.simulate_input("the API should stay synchronous");
    settle(cx);
    click(cx, "flow-answer-submit");
    settle(cx);

    let question = std::fs::read_to_string(&path).expect("question file");
    assert!(
        question.contains("answer: no: the API should stay synchronous"),
        "the note travels with the literal no: {question}"
    );
    assert!(
        question.contains("state: answered"),
        "the engine can take the answer up: {question}"
    );

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn several_open_questions_name_the_first_of_them(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("question-count");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_waiting_repo(&home, 2);

    let handle = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-demo-run");

    assert!(
        cx.debug_bounds("flow-run-question").is_some(),
        "the first open question still draws the one card"
    );
    assert!(
        cx.debug_bounds("flow-question-count").is_some(),
        "a second open question is named as a count on the card"
    );

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn entering_a_run_still_opens_the_run_screen(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("enter");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home);

    let handle = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    click(cx, "flow-card-repo-a-demo-run");
    assert!(
        cx.debug_bounds("flow-run-workflow").is_some(),
        "the detail pane's Open run still opens the run screen"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// `Ctrl+\` is the title bar's list toggle from the keyboard. It is bound in
/// the app's bootstrap ([`warp_flow::app::bind_keys`]), so the probe installs
/// the same table and presses the real keystroke rather than dispatching the
/// action by hand: the binding and the handler are what the tooltip promises.
#[gpui_kit::gpui::test]
fn ctrl_backslash_folds_the_list_away_and_back(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("list-key");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    // the app's bootstrap installs these keys; this probe builds the window
    // itself, so it binds the same table instead of reaching the action
    cx.update(warp_flow::app::bind_keys);
    let repo = seed_repo(&home);

    let handle = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);

    assert!(
        cx.debug_bounds("flow-list").is_some(),
        "the list starts open on Runs"
    );

    cx.simulate_keystrokes("ctrl-\\");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-list").is_none(),
        "Ctrl+\\ folds the list pane away"
    );
    assert!(
        cx.debug_bounds("flow-board").is_some(),
        "the board is the detail pane and stays while the list folds"
    );
    assert!(
        cx.debug_bounds("flow-no-run").is_none(),
        "the board fills the detail the list leaves"
    );

    cx.simulate_keystrokes("ctrl-\\");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-list").is_some(),
        "the same key brings the pane back"
    );

    // the title bar's toggle is the one act, so the two cannot drift
    click(cx, "flow-list-toggle");
    assert!(
        cx.debug_bounds("flow-list").is_none(),
        "the title bar's toggle still folds the pane"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// The rail's foot item is found by the name a screen reader hears, and a
/// press at the point that name names opens Settings' group list.
///
/// The rail is the window's only `page tab` set: Runs and Repos come from
/// `Section::WORK`, Settings is the item the rail pins to its foot after the
/// `flex_1` spacer. A missing or renamed name here would take Settings away
/// from assistive technology, so this probe reads the name, the role, the
/// announced selection and the point, then presses that point — not the
/// debug selector — and asserts the section's page actually opened.
///
/// The kit's rail item is a `div` with an `on_click` listener. GPUI exposes it
/// to AT-SPI as a tab with a Click action, but `on_a11y_action` listeners only
/// exist when an app registers one, and the headless test adapter never
/// activates accessibility, so there is no a11y action to dispatch in a probe;
/// the press is the pointer click the other probes make, aimed from the tree's
/// own point instead of `debug_bounds`.
#[gpui_kit::gpui::test]
fn the_rails_settings_item_is_named_at_its_foot_and_opens_its_groups(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("rail-settings");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home);

    let handle = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // start elsewhere, so the press below is a real section change
    click(cx, "flow-rail-repos");
    assert!(
        cx.debug_bounds("flow-repo-detail").is_some(),
        "the rail's second item put the window on Repos"
    );

    // the rail's whole tab set, by accessible name: Settings is a page tab
    // like the two work sections, and it is the only one at the foot
    assert_eq!(
        page_tab_names(cx),
        ["Runs", "Repos", "Settings"],
        "the rail is three named page tabs, Settings included"
    );
    let settings = named(cx, "Settings");
    assert_eq!(
        settings.role,
        Some(Role::Tab),
        "the foot item is exposed with the rail's role, not as a plain label"
    );
    assert_eq!(
        settings.label, "Settings",
        "the accessible name is the section's word"
    );
    assert_eq!(
        settings.selected,
        Some(false),
        "the tab says Repos, not Settings, is the open section"
    );

    // the named point is a real point in the window, at the rail's foot: a
    // screen reader's press and a pointer press must reach the same control.
    let viewport = cx.update(|window, _| window.viewport_size());
    let bounds = settings.bounds;
    let center = Point {
        x: bounds.origin.x + bounds.size.width / 2.,
        y: bounds.origin.y + bounds.size.height / 2.,
    };
    assert!(
        bounds.origin.x >= px(0.)
            && bounds.origin.y >= px(0.)
            && bounds.origin.x + bounds.size.width <= viewport.width
            && bounds.origin.y + bounds.size.height <= viewport.height,
        "the named point {bounds:?} is outside the {viewport:?} window"
    );
    assert!(
        center.x < px(120.) && center.y > viewport.height - px(120.),
        "Settings is the rail's foot item; its point {center:?} is not at the \
         left edge near the bottom of the {viewport:?} window"
    );

    // press the point the name names
    cx.simulate_click(center, Modifiers::default());
    settle(cx);
    assert!(
        cx.debug_bounds("flow-screen-settings").is_some(),
        "a press at the Settings tab's named point opened the Settings page"
    );
    for group in ["appearance", "notifications", "engine", "files", "about"] {
        assert!(
            cx.debug_bounds(selector(&format!("flow-settings-{group}")))
                .is_some(),
            "the group list is the Settings page's signal: {group} is missing"
        );
    }
    assert!(
        cx.debug_bounds("settings-row-text-size").is_some(),
        "the section opens on its first group, not on an empty page"
    );
    assert_eq!(
        named(cx, "Settings").selected,
        Some(true),
        "the tab now announces that Settings is the open section"
    );

    let _ = std::fs::remove_dir_all(&home);
}
