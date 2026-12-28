//! Headless probe for the settings screen: the rows it shows, and that the
//! reduced-motion switch reaches both the kit and the settings document.
//!
//! `motion::set_reduced` is process-global, so the scenario takes the one test
//! in this binary and puts the switch back the way it found it.

use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    Entity, IntoElement, Modifiers, Point, Render, TestAppContext, VisualTestContext, px, size,
};
use warp_flow::isolation_install;
use warp_flow::store::Settings;
use warp_flow::theme;
use warp_flow::ui::screens::{SettingsGroup, SettingsScreen};
use warp_flow_core::graph::Workflow;
use warp_flow_core::isolation::materialize::{self, MachineEnv};
use warp_flow_core::isolation::{Policy, create_flow_with_policy};
use warp_flow_core::layout;

/// The window's root: a screen is a child entity, not a window.
struct ScreenHost(Entity<SettingsScreen>);

impl Render for ScreenHost {
    fn render(
        &mut self,
        _window: &mut gpui::Window,
        _cx: &mut gpui::Context<Self>,
    ) -> impl IntoElement {
        gpui::div().size_full().child(self.0.clone())
    }
}

static HOME_LOCK: Mutex<()> = Mutex::new(());

fn hold_home() -> MutexGuard<'static, ()> {
    HOME_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn scratch_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!(
        "warpflow-settings-probe-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: the probe holds HOME_LOCK for its whole scenario.
    unsafe { std::env::set_var("HOME", &home) };
    home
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

#[test]
fn an_update_repairs_a_corrupt_settings_file() {
    let _guard = hold_home();
    let home = scratch_home("repair");
    let path = home.join(".warp/flow/settings.json");
    fs::create_dir_all(path.parent().expect("settings folder")).expect("settings folder");
    fs::write(&path, "{not json\n").expect("corrupt settings");

    Settings::update(|saved| saved.reduce_motion = true);

    let written = fs::read_to_string(&path).expect("settings repaired");
    let value: serde_json::Value = serde_json::from_str(&written).expect("valid settings JSON");
    assert_eq!(value["schema_version"], 1, "{written}");
    assert_eq!(value["reduce_motion"], true, "{written}");
    assert!(Settings::load().reduce_motion);
}

#[gpui_kit::gpui::test]
fn the_settings_rows_and_the_motion_switch(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("rows");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    // a settings document with a repository, so the switch's save has to keep
    // both the schema and the unknown-key contract
    let settings = Settings {
        repos: vec![PathBuf::from("/tmp/some-repository")],
        reduce_motion: false,
        favorites: Vec::new(),
        archived: Vec::new(),
        list_width: None,
        catalog: Vec::new(),
        notifications: warp_flow::store::Notifications::default(),
        repo_sort: Default::default(),
        last_view: None,
    };
    settings.save();
    assert!(!warpui_kit_core::motion::reduced());

    let handle = cx.open_window(size(px(1100.), px(800.)), |_, cx| {
        let screen = cx.new(|cx| SettingsScreen::new(Settings::load(), cx));
        ScreenHost(screen)
    });
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // the screen's own name, and the rows that say where things live
    assert!(cx.debug_bounds("flow-screen-settings").is_some());
    assert!(cx.debug_bounds("settings-row-folder").is_some());
    assert!(cx.debug_bounds("settings-row-logs").is_some());
    assert!(cx.debug_bounds("settings-row-door").is_some());
    assert!(cx.debug_bounds("settings-row-version").is_some());
    assert!(
        cx.debug_bounds("settings-row-reduce-motion").is_some(),
        "the switch row is the first row"
    );

    // flipping the switch reaches the kit and the document
    click(cx, "switch-Reduce motion");
    assert!(
        warpui_kit_core::motion::reduced(),
        "reduced motion applies at once"
    );
    let written = std::fs::read_to_string(home.join(".warp/flow/settings.json"))
        .expect("the switch saves the document");
    let value: serde_json::Value = serde_json::from_str(&written).expect("settings.json is JSON");
    assert_eq!(value["reduce_motion"], true, "{written}");
    assert_eq!(value["schema_version"], 1, "{written}");
    assert_eq!(
        value["repos"].as_array().map(Vec::len),
        Some(1),
        "the repository list survives the switch: {written}"
    );

    // Another surface adds a repository while this screen holds its launch
    // snapshot. Flipping a switch here must persist only its own field and
    // leave the repository list intact.
    let mut elsewhere = Settings::load();
    elsewhere.repos.push(PathBuf::from("/tmp/added-elsewhere"));
    elsewhere.save();

    // The notification switches are one row per event plus the desktop
    // channel, and a flip is the same save path.
    for row in ["waiting", "blocked", "finished", "desktop"] {
        assert!(
            cx.debug_bounds(selector(&format!("settings-row-notify-{row}")))
                .is_some(),
            "{row} has a notification row"
        );
    }
    click(cx, "switch-Questions");
    let written = std::fs::read_to_string(home.join(".warp/flow/settings.json"))
        .expect("the notification switch saves the document");
    let value: serde_json::Value = serde_json::from_str(&written).expect("settings.json is JSON");
    assert_eq!(value["notifications"]["waiting"], false, "{written}");
    assert_eq!(value["notifications"]["desktop"], false, "{written}");
    assert_eq!(
        value["repos"].as_array().map(Vec::len),
        Some(2),
        "the notification switch did not revert another screen's repository: {written}"
    );
    click(cx, "switch-Questions");

    // and back
    click(cx, "switch-Reduce motion");
    let written =
        std::fs::read_to_string(home.join(".warp/flow/settings.json")).expect("settings.json");
    assert!(written.contains("\"reduce_motion\": false"), "{written}");

    // the door is not published in a scratch home
    warpui_kit_core::motion::set_reduced(false);
    let _ = std::fs::remove_dir_all(&home);
}

/// Put the isolation bridge on a scratch machine for one test and restore
/// the real paths when the test ends (even if it panics).
struct MachineEnvGuard;

impl MachineEnvGuard {
    fn install(env: MachineEnv) -> Self {
        isolation_install::set_machine_env_for_probe(Some(env));
        Self
    }
}

impl Drop for MachineEnvGuard {
    fn drop(&mut self) {
        isolation_install::set_machine_env_for_probe(None);
    }
}

#[gpui_kit::gpui::test]
fn orphaned_agent_installs_are_listed_and_removed_only_on_request(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("agents");
    let machine_home = home.join("machine/home");
    let env = MachineEnv {
        home: machine_home.clone(),
        dsh_home: machine_home.join(".dsh"),
        opencode_config: machine_home.join(".config/opencode"),
        warp_flow_home: machine_home.join(".warp/flow"),
    };
    let _machine = MachineEnvGuard::install(env.clone());

    const ORPHAN: &str = "warp-flow-orphan-flow-111111";
    const LIVE: &str = "warp-flow-live-flow-222222";
    let seed = |name: &str, flow: &str, agent: &str, remove_policy: bool| {
        let repo = home.join(name);
        fs::create_dir_all(&repo).expect("repo folder");
        let workflow = Workflow::parse(&format!(
            "schema = 3\nname = \"{flow}\"\nrevision = 1\n\n[[step]]\nid = \"code\"\nkind = \
             \"harness\"\nskill = \"code\"\nagent = \"{agent}\"\n"
        ))
        .expect("the workflow parses");
        let policy = Policy::base(flow, agent, vec!["code".to_owned()]);
        create_flow_with_policy(&repo, &workflow, &policy).expect("the flow and policy");
        materialize::approve(&env, &policy, &repo).expect("approve the install");
        if remove_policy {
            fs::remove_file(layout::agent_policy_file(&repo, agent)).expect("remove the policy");
        }
    };
    seed("orphan-repo", "orphanflow", ORPHAN, true);
    seed("live-repo", "liveflow", LIVE, false);

    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let handle = cx.open_window(size(px(1200.), px(900.)), |_, cx| {
        let screen = cx.new(|cx| SettingsScreen::new(Settings::load(), cx));
        screen.update(cx, |screen, cx| {
            screen.show_group(SettingsGroup::Agents, cx)
        });
        ScreenHost(screen)
    });
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    assert!(cx.debug_bounds("settings-row-agents").is_some());
    assert!(cx.debug_bounds("settings-orphan-row-0").is_some());
    assert!(cx.debug_bounds("settings-orphan-0-remove").is_some());
    assert!(
        cx.debug_bounds("settings-agent-row-0").is_some(),
        "the live install is listed as a fact"
    );
    assert!(cx.debug_bounds("settings-orphans-none").is_none());
    assert!(cx.debug_bounds("settings-agents-notice").is_none());

    click(cx, "settings-orphan-0-remove");
    let deadline = Instant::now() + Duration::from_secs(10);
    while materialize::state_path(&env, ORPHAN).exists() {
        settle(cx);
        assert!(Instant::now() < deadline, "the orphan removal timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut shown = false;
    for _ in 0..50 {
        settle(cx);
        if cx.debug_bounds("settings-orphans-none").is_some()
            && cx.debug_bounds("settings-orphan-row-0").is_none()
        {
            shown = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(shown, "the list refreshed after the removal");
    assert!(cx.debug_bounds("settings-agents-notice").is_some());
    assert!(
        materialize::state_path(&env, LIVE).exists(),
        "the live install was not touched by removing the orphan"
    );

    let _ = fs::remove_dir_all(&home);
}
