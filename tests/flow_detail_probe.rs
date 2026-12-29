//! Headless probe for the read-only Flow detail screen and its shared
//! presentation: the 12- and 15-step diagrams, node selection and the complete
//! inspector, flow facts, the Loops legend from every declared edge, the
//! absence of editor controls, honest broken/missing/empty states, narrow
//! scrolling, selection/scroll preservation across an unchanged refresh, and
//! the Flow compose preview prefix.
//!
//! The flows are real engine files: the shipped `.flow/workflow.toml` and a
//! seeded named 12-step flow, both discovered through `store::scan`. The pure
//! wording/legend tests run on the same parsed `Workflow`s.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    Context, Entity, IntoElement, Modifiers, Point, Render, ScrollDelta, ScrollEvent, ScrollSource,
    TestAppContext, TouchPhase, VisualTestContext, Window, WindowHandle, div, point, px, size,
};
use gpui_kit::test::TestQueryExt as _;
use warp_flow::store::{self, FlowSource, FlowView};
use warp_flow::theme;
use warp_flow::ui::flow_detail::{
    DETAIL_PREFIX, FlowDetail, FlowDetailEvent, FlowDetailMode, PREVIEW_PREFIX,
};
use warp_flow::ui::flow_facts::{
    StepReading, flow_facts, loop_facts, relative_flow_path, step_reading,
};
use warp_flow_core::flows::FlowRef;
use warp_flow_core::graph::{OnExhausted, StepKind, Trigger, Workflow};
use warpui_kit_core::controls;

/// The shipped 15-step pipeline, the example flow this repository carries.
const SHIPPED: &str = include_str!("../.flow/workflow.toml");

/// A seeded named 12-step flow covering every step kind, defaults and an edge
/// whose target is not an ancestor of its sender (`lint → fmt`). `lint` is
/// deliberately disabled so the inspector's disabled state is exercised too.
const DELIVERY: &str = r#"
schema = 3
name = "delivery"
revision = 7
max_parallel = 2

[[step]]
id = "plan"
kind = "harness"
skill = "analyze"
harness = "dsh"
model = "commandcode/deepseek/deepseek-v4.1-flash"
effort = "max"
produces = "spec.md"

[[step]]
id = "approve-plan"
kind = "question"

[[step.edges]]
to = "plan"
when = "answer_no"
max = 2
on_exhausted = "continue"

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true
depends_on = ["approve-plan"]

[[step]]
id = "version"
kind = "gate"
command = "python3 scripts/version.py check"
cwd = "."
timeout_secs = 300
depends_on = ["code"]
per_task = true

[[step.edges]]
to = "code"
when = "gate_failed"
max = 1

[[step]]
id = "fmt"
kind = "gate"
command = "cargo fmt --all --check"
depends_on = ["version"]
per_task = true

[[step.edges]]
to = "version"
when = "gate_failed"
max = 2
on_exhausted = "continue"

[[step]]
id = "lint"
kind = "gate"
enabled = false
command = "cargo clippy --locked --all-targets -- -D warnings"
depends_on = ["code"]
per_task = true

[[step.edges]]
to = "fmt"
when = "gate_failed"
max = 3

[[step]]
id = "test"
kind = "gate"
command = "cargo test --locked"
depends_on = ["lint", "fmt"]
per_task = true

[[step.edges]]
to = "code"
when = "gate_failed"
max = 2

[[step]]
id = "review"
kind = "harness"
skill = "review"
harness = "dsh"
model = "commandcode/deepseek/deepseek-v4.1-flash"
effort = "high"
produces = "review.md"
depends_on = ["test"]
per_task = true

[[step.edges]]
to = "code"
when = "verdict_changes"
max = 3

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
push = false
on_conflict = "resolve-conflict"
on_gate_failed = "fix-gates"

[[step]]
id = "resolve-conflict"
kind = "harness"
skill = "merge-conflict"
harness = "dsh"
model = "commandcode/deepseek/deepseek-v4.1-flash"
effort = "max"
depends_on = ["merge"]
per_task = true

[[step]]
id = "fix-gates"
kind = "harness"
skill = "code"
harness = "dsh"
model = "commandcode/deepseek/deepseek-v4.1-flash"
effort = "high"
depends_on = ["merge"]
per_task = true

[[step]]
id = "cleanup"
kind = "cleanup"
depends_on = ["merge"]
"#;

/// A valid flow carrying every `Trigger`, so the pure legend formatter is
/// checked against all seven triggers, explicit budgets and defaults.
const TRIGGERS: &str = r#"
schema = 3
name = "triggers"
revision = 1

[[step]]
id = "start"
kind = "harness"
skill = "analyze"
produces = "start.md"

[[step.edges]]
to = "gate_a"
when = "verdict_changes"

[[step.edges]]
to = "gate_b"
when = "verdict_ready"
max = 3
on_exhausted = "continue"

[[step.edges]]
to = "ask"
when = "blocked"
max = 7
on_exhausted = "block"

[[step]]
id = "gate_a"
kind = "gate"
command = "true"
depends_on = ["start"]

[[step.edges]]
to = "start"
when = "gate_failed"
max = 2
on_exhausted = "continue"

[[step.edges]]
to = "start"
when = "gate_passed"

[[step]]
id = "gate_b"
kind = "gate"
command = "true"
depends_on = ["start"]

[[step]]
id = "ask"
kind = "question"
depends_on = ["gate_a"]

[[step.edges]]
to = "start"
when = "answer_no"

[[step.edges]]
to = "gate_a"
when = "answer_yes"
max = 4
on_exhausted = "continue"
"#;

/// The three dependency states: an explicit root and a following step that
/// omits `depends_on`.
const DEPENDENCIES: &str = r#"
schema = 3
name = "dependencies"
revision = 1

[[step]]
id = "root"
kind = "gate"
command = "true"
depends_on = []

[[step]]
id = "next"
kind = "gate"
command = "true"
"#;

fn graph(text: &str) -> Workflow {
    let graph = Workflow::parse(text).expect("the fixture parses as TOML");
    graph.validate().expect("the fixture is a valid workflow");
    graph
}

fn flow_view(
    id: Option<&str>,
    source: FlowSource,
    path: &str,
    graph: Option<Workflow>,
    revision: Option<u32>,
    problem: Option<&str>,
) -> FlowView {
    let (steps, gates) = graph.as_ref().map_or((0, 0), |graph| {
        (
            graph.steps.len(),
            graph
                .steps
                .iter()
                .filter(|step| step.kind == StepKind::Gate)
                .count(),
        )
    });
    FlowView {
        id: id.map(str::to_owned),
        source,
        path: PathBuf::from(path),
        revision,
        graph,
        steps,
        gates,
        problem: problem.map(str::to_owned),
    }
}

/// A throwaway directory for one scenario.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "warpflow-flow-detail-probe-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("scratch root");
        Self { root }
    }

    /// Write the given flow files through the engine's path rule and return
    /// the repository folder.
    fn repo(&self, flows: &[(FlowRef, &str)]) -> PathBuf {
        let repo = self.root.join("repo");
        fs::create_dir_all(&repo).expect("repository folder");
        for (flow, text) in flows {
            let path = warp_flow_core::flows::flow_path(&repo, flow);
            fs::create_dir_all(path.parent().expect("the .flow folder")).expect(".flow folder");
            fs::write(path, text).expect("flow file");
        }
        repo
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn scan_flows(repo: &Path) -> Vec<FlowView> {
    let snapshot = store::scan(&[repo.to_path_buf()]);
    snapshot
        .repos
        .into_iter()
        .next()
        .expect("the repository is scanned")
        .flows
}

fn find_flow(flows: &[FlowView], id: &str) -> FlowView {
    flows
        .iter()
        .find(|flow| flow.id.as_deref() == Some(id))
        .cloned()
        .unwrap_or_else(|| panic!("flow `{id}` is in the scanned set"))
}

// ---- minimal host and probe helpers ---------------------------------------

/// Renders the detail entity and records the events the window will subscribe
/// to once Task 16 routes it.
struct Host {
    detail: Entity<FlowDetail>,
    events: Rc<RefCell<Vec<FlowDetailEvent>>>,
}

impl Host {
    fn new(repo: &str, flow: FlowView, cx: &mut Context<Self>) -> Self {
        let events: Rc<RefCell<Vec<FlowDetailEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let detail = cx.new(|_| FlowDetail::new(repo, flow));
        let sink = Rc::clone(&events);
        cx.subscribe(
            &detail,
            move |_host, _detail, event: &FlowDetailEvent, cx| {
                sink.borrow_mut().push(event.clone());
                cx.notify();
            },
        )
        .detach();
        Self { detail, events }
    }
}

impl Render for Host {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.detail.clone())
    }
}

/// The Flow compose side of the preview: the caller's own header/actions and
/// the shared read-only body beneath them.
struct PreviewHost {
    detail: Entity<FlowDetail>,
    title: String,
}

impl PreviewHost {
    fn new(repo: &str, flow: FlowView, cx: &mut Context<Self>) -> Self {
        let title = format!("{repo} / {}", flow.label());
        let detail = cx.new(|_| FlowDetail::new_preview(repo, flow));
        Self { detail, title }
    }
}

impl Render for PreviewHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let title = self.title.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("test-preview-header")
                    .debug_selector(|| "test-preview-header".into())
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(16.))
                    .py(px(10.))
                    .border_b_1()
                    .border_color(theme::hairline())
                    .child(
                        div()
                            .id("test-preview-title")
                            .debug_selector(|| "test-preview-title".into())
                            .child(title),
                    )
                    .child(div().flex_1())
                    .child(div().debug_selector(|| "test-preview-close".into()).child(
                        controls::button(
                            "test-preview-close-button",
                            "Close",
                            controls::BtnKind::Chip,
                            theme::accent(),
                            theme::font_control(),
                            true,
                            |_, _, _| {},
                        ),
                    ))
                    .child(div().debug_selector(|| "test-preview-use".into()).child(
                        controls::button(
                            "test-preview-use-button",
                            "Use as example",
                            controls::BtnKind::Primary(theme::on_accent()),
                            theme::accent(),
                            theme::font_control(),
                            true,
                            |_, _, _| {},
                        ),
                    )),
            )
            .child(div().flex_1().min_h_0().child(self.detail.clone()))
    }
}

fn open_host(
    cx: &mut TestAppContext,
    repo: &str,
    flow: FlowView,
    width: f32,
    height: f32,
) -> WindowHandle<Host> {
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = repo.to_owned();
    cx.open_window(size(px(width), px(height)), move |_window, cx| {
        Host::new(&repo, flow, cx)
    })
}

fn open_preview_host(
    cx: &mut TestAppContext,
    repo: &str,
    flow: FlowView,
    width: f32,
    height: f32,
) -> WindowHandle<PreviewHost> {
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = repo.to_owned();
    cx.open_window(size(px(width), px(height)), move |_window, cx| {
        PreviewHost::new(&repo, flow, cx)
    })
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

fn assert_selector(cx: &mut VisualTestContext, name: &str) {
    assert!(
        cx.debug_bounds(selector(name)).is_some(),
        "{name} is missing from the frame"
    );
}

fn assert_no_selector(cx: &mut VisualTestContext, name: &str) {
    assert!(
        cx.debug_bounds(selector(name)).is_none(),
        "{name} should not be in the frame"
    );
}

fn label_count(cx: &mut VisualTestContext, label: &str) -> usize {
    cx.update(|window, _| {
        window
            .elements()
            .into_iter()
            .filter(|element| element.label() == Some(label))
            .count()
    })
}

fn assert_label(cx: &mut VisualTestContext, label: &str) {
    assert_eq!(
        label_count(cx, label),
        1,
        "the accessible label {label:?} should appear exactly once"
    );
}

fn assert_no_label(cx: &mut VisualTestContext, label: &str) {
    assert_eq!(
        label_count(cx, label),
        0,
        "the accessible label {label:?} should not appear"
    );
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

fn scroll(cx: &mut VisualTestContext, name: &str, dx: f32, dy: f32) {
    let bounds = cx
        .debug_bounds(selector(name))
        .unwrap_or_else(|| panic!("{name} is missing from the frame"));
    cx.simulate_event(ScrollEvent {
        position: bounds.center(),
        delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    });
    settle(cx);
}

fn selected(handle: WindowHandle<Host>, cx: &mut VisualTestContext) -> Option<String> {
    handle
        .read_with(cx, |host, cx| {
            host.detail.read(cx).selected_step().map(str::to_owned)
        })
        .expect("the host window is open")
}

fn scroll_offset(handle: WindowHandle<Host>, cx: &mut VisualTestContext) -> (f32, f32) {
    handle
        .read_with(cx, |host, cx| {
            host.detail.read(cx).scroll_offset_for_probe()
        })
        .expect("the host window is open")
}

fn events(handle: WindowHandle<Host>, cx: &mut VisualTestContext) -> Vec<FlowDetailEvent> {
    handle
        .read_with(cx, |host, _| host.events.borrow().clone())
        .expect("the host window is open")
}

fn refresh(handle: WindowHandle<Host>, cx: &mut VisualTestContext, repo: &str, flow: FlowView) {
    let repo = repo.to_owned();
    handle
        .update(cx, |host, _window, cx| {
            host.detail
                .update(cx, |detail, cx| detail.show(repo, flow, cx));
        })
        .expect("the host window is open");
    settle(cx);
}

fn set_based_on(handle: WindowHandle<Host>, cx: &mut VisualTestContext, label: Option<&str>) {
    let label = label.map(str::to_owned);
    handle
        .update(cx, |host, _window, cx| {
            host.detail
                .update(cx, |detail, cx| detail.set_based_on(label, cx));
        })
        .expect("the host window is open");
    settle(cx);
}

fn select(handle: WindowHandle<Host>, cx: &mut VisualTestContext, id: &str) {
    let id = id.to_owned();
    handle
        .update(cx, |host, _window, cx| {
            host.detail.update(cx, |detail, cx| {
                assert!(
                    detail.select_step(&id, cx),
                    "step `{id}` exists and can be selected"
                );
            });
        })
        .expect("the host window is open");
    settle(cx);
}

fn preview_selected(
    handle: WindowHandle<PreviewHost>,
    cx: &mut VisualTestContext,
) -> Option<String> {
    handle
        .read_with(cx, |host, cx| {
            host.detail.read(cx).selected_step().map(str::to_owned)
        })
        .expect("the preview window is open")
}

fn assert_reading_rendered(cx: &mut VisualTestContext, prefix: &str, reading: &StepReading) {
    for section in &reading.sections {
        assert_selector(cx, &format!("{prefix}-section-{}", section.key));
        for fact in &section.facts {
            assert_selector(cx, &format!("{prefix}-fact-{}", fact.key));
            assert_label(cx, &fact.accessible());
        }
    }
}

// ---- pure wording and legend tests ----------------------------------------

#[test]
fn flow_facts_name_the_flow_repository_file_revision_and_counts() {
    let shipped = graph(SHIPPED);
    assert_eq!(shipped.steps.len(), 15);
    assert_eq!(
        shipped
            .steps
            .iter()
            .filter(|step| step.kind == StepKind::Gate)
            .count(),
        5
    );
    let legacy = flow_view(
        Some("implement"),
        FlowSource::Legacy,
        "/work/repo/.flow/workflow.toml",
        Some(shipped),
        Some(6),
        None,
    );
    let facts = flow_facts("repo", &legacy);
    let pairs: Vec<(&str, &str)> = facts
        .iter()
        .map(|fact| (fact.key.as_str(), fact.value.as_str()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("flow", "implement"),
            ("repo", "repo"),
            ("path", ".flow/workflow.toml"),
            ("revision", "6"),
            ("size", "15 steps · 5 gates"),
        ]
    );
    assert_eq!(facts[2].accessible(), "File: .flow/workflow.toml");
    assert!(facts[0].mono, "the flow id draws in the code face");
    assert!(facts[2].mono, "the file path draws in the code face");
    assert!(
        facts
            .iter()
            .all(|fact| !fact.key.to_lowercase().contains("based")
                && !fact.label.to_lowercase().contains("based")
                && !fact.value.to_lowercase().contains("based")),
        "based_on is transient compose state, never a flow-file fact"
    );

    let delivery = graph(DELIVERY);
    assert_eq!(delivery.steps.len(), 12);
    assert_eq!(
        delivery
            .steps
            .iter()
            .filter(|step| step.kind == StepKind::Gate)
            .count(),
        4
    );
    let named = flow_view(
        Some("delivery"),
        FlowSource::Named,
        "/work/repo/.flow/delivery.toml",
        Some(delivery),
        Some(7),
        None,
    );
    let facts = flow_facts("repo", &named);
    let value = |key: &str| {
        facts
            .iter()
            .find(|fact| fact.key == key)
            .unwrap_or_else(|| panic!("fact `{key}`"))
            .value
            .clone()
    };
    assert_eq!(value("flow"), "delivery");
    assert_eq!(value("path"), ".flow/delivery.toml");
    assert_eq!(value("revision"), "7");
    assert_eq!(value("size"), "12 steps · 4 gates");
}

#[test]
fn relative_flow_paths_strip_only_the_repository_prefix() {
    assert_eq!(
        relative_flow_path(Path::new("/home/me/proj/.flow/workflow.toml")),
        ".flow/workflow.toml"
    );
    assert_eq!(
        relative_flow_path(Path::new(
            "/home/me/.flow/checkouts/repo/.flow/delivery.toml"
        )),
        ".flow/delivery.toml",
        "the last .flow folder is the repository's flow folder"
    );
    assert_eq!(
        relative_flow_path(Path::new("/tmp/loose.toml")),
        "loose.toml",
        "a path outside .flow falls back to its file name"
    );
}

#[test]
fn step_reading_formats_every_kind_and_the_dependency_states() {
    let delivery = graph(DELIVERY);
    let value = |id: &str, key: &str| {
        let step = delivery.step(id).unwrap_or_else(|| panic!("step `{id}`"));
        let reading = step_reading(&delivery, step);
        reading
            .fact(key)
            .unwrap_or_else(|| panic!("step `{id}` fact `{key}`"))
            .value
            .clone()
    };
    let section_keys = |id: &str| {
        let step = delivery.step(id).expect("step");
        step_reading(&delivery, step)
            .sections
            .iter()
            .map(|section| section.key)
            .collect::<Vec<_>>()
    };
    let outgoing = |id: &str| {
        let step = delivery.step(id).expect("step");
        step_reading(&delivery, step).edges
    };

    // A harness step that writes an artifact, omits depends_on and sends no
    // loops.
    assert_eq!(
        section_keys("plan"),
        vec!["step", "harness", "dependencies", "edges"]
    );
    assert_eq!(value("plan", "id"), "plan");
    assert_eq!(value("plan", "kind"), "harness");
    assert_eq!(value("plan", "enabled"), "enabled");
    assert_eq!(value("plan", "per_task"), "no");
    assert_eq!(value("plan", "produces"), "spec.md");
    assert_eq!(value("plan", "skill"), "analyze");
    assert_eq!(value("plan", "harness"), "dsh");
    assert_eq!(
        value("plan", "model"),
        "commandcode/deepseek/deepseek-v4.1-flash"
    );
    assert_eq!(value("plan", "effort"), "max");
    assert_eq!(value("plan", "depends-declared"), "all above (default)");
    assert_eq!(value("plan", "depends-resolved"), "nothing");
    assert_eq!(value("plan", "edges"), "no loops");
    assert!(outgoing("plan").is_empty());

    // A question step with a non-default exhaustion policy.
    assert_eq!(
        section_keys("approve-plan"),
        vec!["step", "question", "dependencies", "edges"]
    );
    assert_eq!(value("approve-plan", "kind"), "question");
    assert_eq!(
        value("approve-plan", "depends-declared"),
        "all above (default)"
    );
    assert_eq!(value("approve-plan", "depends-resolved"), "plan");
    assert_eq!(value("approve-plan", "edges"), "1 loop");
    assert_eq!(value("approve-plan", "edge-0-to"), "plan");
    assert_eq!(value("approve-plan", "edge-0-when"), "answer_no");
    assert_eq!(value("approve-plan", "edge-0-budget"), "2");
    assert_eq!(value("approve-plan", "edge-0-exhausted"), "continue");
    assert_eq!(outgoing("approve-plan").len(), 1);

    // A per-task harness step with no produces and a named dependency.
    assert_eq!(value("code", "per_task"), "yes");
    assert_eq!(value("code", "produces"), "not set");
    assert_eq!(value("code", "depends-declared"), "approve-plan");
    assert_eq!(value("code", "depends-resolved"), "approve-plan");
    assert_eq!(value("code", "edges"), "no loops");

    // A gate with its own command, folder and timeout.
    assert_eq!(
        section_keys("version"),
        vec!["step", "gate", "dependencies", "edges"]
    );
    assert_eq!(value("version", "kind"), "gate");
    assert_eq!(
        value("version", "command"),
        "python3 scripts/version.py check"
    );
    assert_eq!(value("version", "cwd"), ".");
    assert_eq!(value("version", "timeout"), "300s");
    assert_eq!(value("version", "depends-declared"), "code");
    assert_eq!(value("version", "depends-resolved"), "code");
    assert_eq!(value("version", "edge-0-to"), "code");
    assert_eq!(value("version", "edge-0-when"), "gate_failed");
    assert_eq!(value("version", "edge-0-budget"), "1");
    assert_eq!(value("version", "edge-0-exhausted"), "block (default)");

    // A gate whose folder and timeout are left to the engine defaults.
    assert_eq!(value("fmt", "cwd"), "the tree root");
    assert_eq!(value("fmt", "timeout"), "900s (default)");
    assert_eq!(value("fmt", "edge-0-budget"), "2");
    assert_eq!(value("fmt", "edge-0-exhausted"), "continue");

    // A disabled gate whose edge targets a sibling branch (not an ancestor).
    assert_eq!(value("lint", "enabled"), "disabled");
    assert_eq!(value("lint", "per_task"), "yes");
    assert_eq!(value("lint", "depends-declared"), "code");
    assert_eq!(value("lint", "depends-resolved"), "code");
    assert_eq!(value("lint", "edge-0-to"), "fmt");
    assert_eq!(value("lint", "edge-0-when"), "gate_failed");
    assert_eq!(value("lint", "edge-0-budget"), "3");
    assert_eq!(value("lint", "edge-0-exhausted"), "block (default)");
    assert_eq!(
        delivery.dependencies(delivery.step("lint").expect("lint")),
        vec!["code".to_owned()],
        "fmt is not one of lint's dependencies: the legend must not filter this edge out"
    );

    // A list dependency: declared and resolved both keep the disabled step,
    // because `Workflow::dependencies` is the resolver (not `resolve`).
    assert_eq!(value("test", "depends-declared"), "lint, fmt");
    assert_eq!(value("test", "depends-resolved"), "lint, fmt");

    // A harness step with a verdict edge.
    assert_eq!(value("review", "produces"), "review.md");
    assert_eq!(value("review", "effort"), "high");
    assert_eq!(value("review", "edge-0-when"), "verdict_changes");
    assert_eq!(value("review", "edge-0-budget"), "3");

    // A merge step: its policy fields, its omitted dependencies resolved to
    // every step above (including the disabled one), and no loops.
    assert_eq!(
        section_keys("merge"),
        vec!["step", "merge", "dependencies", "edges"]
    );
    assert_eq!(value("merge", "kind"), "merge");
    assert_eq!(value("merge", "per_task"), "yes");
    assert_eq!(value("merge", "on_conflict"), "resolve-conflict");
    assert_eq!(value("merge", "on_gate_failed"), "fix-gates");
    assert_eq!(value("merge", "mode"), "local");
    assert_eq!(value("merge", "push"), "no");
    assert_eq!(value("merge", "depends-declared"), "all above (default)");
    assert_eq!(
        value("merge", "depends-resolved"),
        "plan, approve-plan, code, version, fmt, lint, test, review"
    );
    assert_eq!(value("merge", "edges"), "no loops");

    // Repair harness steps named by the merge.
    assert_eq!(value("resolve-conflict", "skill"), "merge-conflict");
    assert_eq!(value("resolve-conflict", "depends-declared"), "merge");
    assert_eq!(value("resolve-conflict", "depends-resolved"), "merge");
    assert_eq!(value("fix-gates", "skill"), "code");
    assert_eq!(value("fix-gates", "depends-resolved"), "merge");

    // Cleanup carries nothing to run and has no kind-specific section.
    assert_eq!(
        section_keys("cleanup"),
        vec!["step", "dependencies", "edges"]
    );
    assert_eq!(value("cleanup", "kind"), "cleanup");
    assert_eq!(value("cleanup", "per_task"), "no");
    assert_eq!(value("cleanup", "produces"), "not set");
    assert_eq!(value("cleanup", "depends-declared"), "merge");
    assert_eq!(value("cleanup", "depends-resolved"), "merge");
    assert_eq!(value("cleanup", "edges"), "no loops");

    // `depends_on = []` is a root that waits for nothing.
    let dependencies = graph(DEPENDENCIES);
    let root = step_reading(&dependencies, dependencies.step("root").expect("root"));
    assert_eq!(
        root.fact("depends-declared").expect("declared").value,
        "nothing"
    );
    assert_eq!(
        root.fact("depends-resolved").expect("resolved").value,
        "nothing"
    );
    let next = step_reading(&dependencies, dependencies.step("next").expect("next"));
    assert_eq!(
        next.fact("depends-declared").expect("declared").value,
        "all above (default)"
    );
    assert_eq!(
        next.fact("depends-resolved").expect("resolved").value,
        "root"
    );
}

#[test]
fn loop_facts_include_every_declared_edge_and_every_trigger() {
    // Every edge the shipped graph declares: six, all shown, in order.
    let shipped = graph(SHIPPED);
    let loops = loop_facts(&shipped);
    assert_eq!(loops.len(), shipped.edges().len());
    assert_eq!(loops.len(), 6);
    let pairs: Vec<(&str, &str, &str)> = loops
        .iter()
        .map(|edge| (edge.sender.as_str(), edge.to.as_str(), edge.when_word()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("approve-plan", "analyze", "answer_no"),
            ("version", "code", "gate_failed"),
            ("fmt", "code", "gate_failed"),
            ("clippy", "code", "gate_failed"),
            ("test", "code", "gate_failed"),
            ("review", "code", "verdict_changes"),
        ]
    );

    // The delivery flow's `lint → fmt` edge is not ancestor-filtered out.
    let delivery = graph(DELIVERY);
    let loops = loop_facts(&delivery);
    assert_eq!(loops.len(), delivery.edges().len());
    assert_eq!(loops.len(), 6);
    let non_ancestor = loops
        .iter()
        .find(|edge| edge.sender == "lint")
        .expect("lint's edge is in the legend");
    assert_eq!(non_ancestor.to, "fmt");
    assert_eq!(non_ancestor.when, Trigger::GateFailed);
    assert_eq!(non_ancestor.max, Some(3));
    assert_eq!(non_ancestor.budget, 3);
    assert_eq!(non_ancestor.budget_word(), "3");
    assert_eq!(non_ancestor.on_exhausted, None);
    assert_eq!(non_ancestor.exhausted, OnExhausted::Block);
    assert_eq!(non_ancestor.exhausted_word(), "block (default)");
    assert_eq!(
        non_ancestor.line(),
        "lint → fmt · when gate_failed · max 3 · on exhaustion block (default)"
    );
    let approve_plan = loops
        .iter()
        .find(|edge| edge.sender == "approve-plan")
        .expect("approve-plan's edge");
    assert_eq!(
        approve_plan.line(),
        "approve-plan → plan · when answer_no · max 2 · on exhaustion continue"
    );

    // All seven triggers, with explicit and default budget/exhaustion.
    let triggers = graph(TRIGGERS);
    let loops = loop_facts(&triggers);
    let seen: Vec<&'static str> = loops.iter().map(|edge| edge.when_word()).collect();
    for trigger in Trigger::ALL {
        assert!(
            seen.contains(&trigger.as_str()),
            "trigger {} is in the legend",
            trigger.as_str()
        );
    }
    let edge = |when: Trigger| {
        loops
            .iter()
            .find(|edge| edge.when == when)
            .unwrap_or_else(|| panic!("edge for {}", when.as_str()))
    };
    let verdict_changes = edge(Trigger::VerdictChanges);
    assert_eq!(verdict_changes.max, None);
    assert_eq!(verdict_changes.budget, 1);
    assert_eq!(verdict_changes.budget_word(), "1 (default)");
    assert_eq!(verdict_changes.exhausted, OnExhausted::Block);
    assert_eq!(verdict_changes.exhausted_word(), "block (default)");

    let verdict_ready = edge(Trigger::VerdictReady);
    assert_eq!(verdict_ready.budget_word(), "3");
    assert_eq!(verdict_ready.exhausted, OnExhausted::Continue);
    assert_eq!(verdict_ready.exhausted_word(), "continue");

    let blocked = edge(Trigger::Blocked);
    assert_eq!(blocked.budget_word(), "7");
    assert_eq!(blocked.on_exhausted, Some(OnExhausted::Block));
    assert_eq!(blocked.exhausted_word(), "block");

    let gate_failed = edge(Trigger::GateFailed);
    assert_eq!(gate_failed.budget_word(), "2");
    assert_eq!(gate_failed.exhausted_word(), "continue");

    let gate_passed = edge(Trigger::GatePassed);
    assert_eq!(gate_passed.budget_word(), "1 (default)");
    assert_eq!(gate_passed.exhausted_word(), "block (default)");

    let answer_no = edge(Trigger::AnswerNo);
    assert_eq!(answer_no.budget_word(), "1 (default)");
    assert_eq!(answer_no.exhausted_word(), "block (default)");

    let answer_yes = edge(Trigger::AnswerYes);
    assert_eq!(answer_yes.budget_word(), "4");
    assert_eq!(answer_yes.exhausted_word(), "continue");
}

// ---- headless probes -------------------------------------------------------

#[gpui_kit::gpui::test]
fn detail_draws_twelve_and_fifteen_step_flows_with_facts_and_loops(cx: &mut TestAppContext) {
    let scratch = Scratch::new("twelve-fifteen");
    let repo = scratch.repo(&[
        (FlowRef::Legacy, SHIPPED),
        (FlowRef::Named("delivery".to_owned()), DELIVERY),
    ]);
    let flows = scan_flows(&repo);
    assert_eq!(
        flows.len(),
        2,
        "the legacy and named flows are both scanned"
    );
    let legacy = find_flow(&flows, "implement");
    let delivery = find_flow(&flows, "delivery");
    assert_eq!(legacy.path, warp_flow_core::layout::workflow_file(&repo));
    assert_eq!(
        delivery.path,
        warp_flow_core::layout::named_flow_file(&repo, "delivery")
    );
    assert_eq!(legacy.steps, 15);
    assert_eq!(legacy.gates, 5);
    assert_eq!(legacy.revision, Some(7));
    assert_eq!(delivery.steps, 12);
    assert_eq!(delivery.gates, 4);
    assert_eq!(delivery.revision, Some(7));
    assert!(legacy.is_valid() && delivery.is_valid());

    let handle = open_host(cx, "repo", legacy.clone(), 1200., 1400.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    assert_selector(cx, "flow-flowdetail-page");
    assert_selector(cx, "flow-flowdetail-header");
    assert_selector(cx, "flow-flowdetail-back");
    assert_selector(cx, "flow-flowdetail-title");
    assert_selector(cx, "flow-flowdetail-meta");
    assert_selector(cx, "flow-flowdetail-open-editor");
    assert_selector(cx, "flow-flowdetail-graph-head");
    assert_selector(cx, "flow-flowdetail-graph-title");
    assert_selector(cx, "flow-flowdetail-graph-hint");
    assert_selector(cx, "flow-flowdetail-column");
    assert_selector(cx, "flow-flowdetail-diagram");
    assert_selector(cx, "flow-flowdetail-inspector");
    assert_selector(cx, "flow-flowdetail-step-head");
    assert_selector(cx, "flow-flowdetail-step-title");
    assert_selector(cx, "flow-flowdetail-step-kind");
    assert_selector(cx, "flow-flowdetail-inspector-divider");
    assert_selector(cx, "flow-flowdetail-flow-facts");
    assert_selector(cx, "flow-flowdetail-loops");
    assert_selector(cx, "flow-flowdetail-loops-title");
    assert_label(cx, "implement");
    assert_label(cx, "repo · 15 steps · 5 gates");
    // The one heading over the canvas names the diagram a flow's (S5): the
    // word `workflow` is not an on-screen word for the entity.
    assert_label(cx, "Flow diagram");
    assert_no_label(cx, "Workflow diagram");
    assert_label(cx, "Arrows read downwards; accent arrows loop back");
    assert_label(cx, "analyze");
    assert_label(cx, "harness · step 1 of 15");
    assert_label(cx, "Flow facts");
    assert_eq!(selected(handle, cx).as_deref(), Some("analyze"));

    // The design has no separate subtitle/path row, no top facts strip and no
    // visible Read-only badge.
    for name in [
        "flow-flowdetail-subtitle",
        "flow-flowdetail-facts-strip",
        "flow-flowdetail-read-only",
        "flow-flowdetail-back-button",
    ] {
        assert_no_selector(cx, name);
    }
    assert_no_label(cx, "Read-only");

    let legacy_graph = legacy.graph.as_ref().expect("the legacy graph");
    assert_eq!(legacy_graph.steps.len(), 15);
    for step in &legacy_graph.steps {
        assert_selector(cx, &format!("flow-flowdetail-node-{}", step.id));
    }
    assert_selector(cx, "flow-flowdetail-selected-analyze");

    // Flow facts are the store's real reading, never invented.
    assert_label(cx, "Flow: implement");
    assert_label(cx, "Repository: repo");
    assert_label(cx, "File: .flow/workflow.toml");
    assert_label(cx, "Revision: 7");
    assert_label(cx, "Size: 15 steps · 5 gates");

    // The column grows to the picture, like the workflow editor's.
    let layout = warp_flow::ui::graph::layout(legacy_graph);
    let column = cx
        .debug_bounds("flow-flowdetail-column")
        .expect("the diagram column is drawn");
    assert!(
        (f32::from(column.size.width) - layout.column_width()).abs() < 1.5,
        "the column is the picture's width: {} vs {}",
        f32::from(column.size.width),
        layout.column_width()
    );

    // The Loops legend has every declared edge and each line matches the
    // shared formatter.
    let loops = loop_facts(legacy_graph);
    assert_eq!(loops.len(), 6);
    for (index, edge) in loops.iter().enumerate() {
        assert_selector(cx, &format!("flow-flowdetail-loop-{index}"));
        assert_label(cx, &edge.line());
    }

    // No edit/add/save/delete/move control exists in the read-only screen.
    for name in [
        "flow-flowdetail-add",
        "flow-flowdetail-add-front",
        "flow-flowdetail-add-end",
        "flow-flowdetail-save",
        "flow-flowdetail-edit",
        "flow-flowdetail-remove",
        "flow-flowdetail-delete",
        "flow-flowdetail-up",
        "flow-flowdetail-down",
        "flow-flowdetail-enabled",
        "flow-flowdetail-run",
        "flow-workflow-add",
        "flow-workflow-save",
        "flow-workflow-step-0",
    ] {
        assert_no_selector(cx, name);
    }

    // Refresh to the named 12-step flow: deterministic selection, new facts,
    // 12 nodes and the full legend including the non-ancestor edge.
    refresh(handle, cx, "repo", delivery.clone());
    assert_eq!(selected(handle, cx).as_deref(), Some("plan"));
    assert_selector(cx, "flow-flowdetail-node-plan");
    assert_no_selector(cx, "flow-flowdetail-node-analyze");
    assert_label(cx, "Flow: delivery");
    assert_label(cx, "File: .flow/delivery.toml");
    assert_label(cx, "Revision: 7");
    assert_label(cx, "Size: 12 steps · 4 gates");
    assert_label(cx, "repo · 12 steps · 4 gates");
    assert_label(cx, "harness · step 1 of 12");
    assert_no_label(cx, "File: .flow/workflow.toml");
    let delivery_graph = delivery.graph.as_ref().expect("the delivery graph");
    assert_eq!(delivery_graph.steps.len(), 12);
    for step in &delivery_graph.steps {
        assert_selector(cx, &format!("flow-flowdetail-node-{}", step.id));
    }
    let loops = loop_facts(delivery_graph);
    assert_eq!(loops.len(), 6);
    for (index, edge) in loops.iter().enumerate() {
        assert_selector(cx, &format!("flow-flowdetail-loop-{index}"));
        assert_label(cx, &edge.line());
    }
    let non_ancestor = loops
        .iter()
        .find(|edge| edge.sender == "lint")
        .expect("lint's non-ancestor edge is in the legend");
    assert_eq!(non_ancestor.to, "fmt");
    assert_label(cx, &non_ancestor.line());
}

#[gpui_kit::gpui::test]
fn clicking_nodes_renders_every_kind_and_every_inspector_fact(cx: &mut TestAppContext) {
    let scratch = Scratch::new("inspector");
    let repo = scratch.repo(&[(FlowRef::Named("delivery".to_owned()), DELIVERY)]);
    let flow = find_flow(&scan_flows(&repo), "delivery");
    let graph = flow.graph.clone().expect("the delivery graph");

    let handle = open_host(cx, "repo", flow, 1200., 1400.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    assert_eq!(selected(handle, cx).as_deref(), Some("plan"));
    assert_no_selector(cx, "flow-flowdetail-read-only");
    assert_no_label(cx, "Read-only");

    for (index, step) in graph.steps.iter().enumerate() {
        click(cx, &format!("flow-flowdetail-node-{}", step.id));
        assert_eq!(
            selected(handle, cx).as_deref(),
            Some(step.id.as_str()),
            "clicking the node selects {}",
            step.id
        );
        assert_selector(cx, &format!("flow-flowdetail-selected-{}", step.id));
        assert_label(
            cx,
            &format!(
                "{} · step {} of {}",
                warp_flow::ui::graph::kind_word(step.kind),
                index + 1,
                graph.steps.len()
            ),
        );
        let reading = step_reading(&graph, step);
        assert_reading_rendered(cx, "flow-flowdetail", &reading);
    }

    // Specific readings that prove the shared formatter is wired to real
    // data, including defaults, disabled, merge policy and edges.
    let just = |id: &str, key: &str| {
        let step = graph.step(id).unwrap_or_else(|| panic!("step `{id}`"));
        step_reading(&graph, step)
            .fact(key)
            .unwrap_or_else(|| panic!("fact `{key}` on `{id}`"))
            .value
            .clone()
    };
    assert_eq!(just("plan", "skill"), "analyze");
    assert_eq!(just("plan", "depends-declared"), "all above (default)");
    assert_eq!(just("plan", "depends-resolved"), "nothing");
    assert_eq!(just("approve-plan", "edge-0-when"), "answer_no");
    assert_eq!(just("approve-plan", "edge-0-exhausted"), "continue");
    assert_eq!(
        just("version", "command"),
        "python3 scripts/version.py check"
    );
    assert_eq!(just("version", "cwd"), ".");
    assert_eq!(just("version", "timeout"), "300s");
    assert_eq!(just("version", "edge-0-budget"), "1");
    assert_eq!(just("version", "edge-0-exhausted"), "block (default)");
    assert_eq!(just("fmt", "cwd"), "the tree root");
    assert_eq!(just("fmt", "timeout"), "900s (default)");
    assert_eq!(just("lint", "enabled"), "disabled");
    assert_eq!(just("lint", "edge-0-to"), "fmt");
    assert_eq!(just("test", "depends-declared"), "lint, fmt");
    assert_eq!(just("test", "depends-resolved"), "lint, fmt");
    assert_eq!(just("review", "produces"), "review.md");
    assert_eq!(just("review", "edge-0-when"), "verdict_changes");
    assert_eq!(just("merge", "on_conflict"), "resolve-conflict");
    assert_eq!(just("merge", "on_gate_failed"), "fix-gates");
    assert_eq!(just("merge", "mode"), "local");
    assert_eq!(just("merge", "push"), "no");
    assert_eq!(just("merge", "edges"), "no loops");
    assert_eq!(just("cleanup", "kind"), "cleanup");
    assert_eq!(just("cleanup", "produces"), "not set");

    // The kind-specific sections come and go with the selected step.
    click(cx, "flow-flowdetail-node-merge");
    assert_selector(cx, "flow-flowdetail-section-merge");
    assert_no_selector(cx, "flow-flowdetail-section-harness");
    assert_no_selector(cx, "flow-flowdetail-section-gate");
    click(cx, "flow-flowdetail-node-cleanup");
    assert_no_selector(cx, "flow-flowdetail-section-harness");
    assert_no_selector(cx, "flow-flowdetail-section-gate");
    assert_no_selector(cx, "flow-flowdetail-section-merge");

    // The selected node mark moves and the old one is gone.
    click(cx, "flow-flowdetail-node-version");
    assert_selector(cx, "flow-flowdetail-selected-version");
    assert_no_selector(cx, "flow-flowdetail-selected-cleanup");

    // No edit/save/delete/add control or edit wording is present anywhere.
    let labels: Vec<String> = cx.update(|window, _| {
        window
            .elements()
            .into_iter()
            .filter_map(|element| element.label().map(str::to_owned))
            .collect()
    });
    for label in &labels {
        let lower = label.to_lowercase();
        for forbidden in [
            "save",
            "add step",
            "remove",
            "delete",
            "edit",
            "move up",
            "move down",
        ] {
            assert!(
                !lower.contains(forbidden),
                "the read-only screen carries {label:?} (matched {forbidden:?})"
            );
        }
    }
    for name in [
        "flow-flowdetail-add",
        "flow-flowdetail-add-front",
        "flow-flowdetail-add-end",
        "flow-flowdetail-save",
        "flow-flowdetail-remove",
        "flow-flowdetail-delete",
        "flow-flowdetail-edit",
        "flow-flowdetail-up",
        "flow-flowdetail-down",
        "flow-flowdetail-enabled",
        "flow-workflow-add",
        "flow-workflow-save",
        "flow-workflow-inspector",
    ] {
        assert_no_selector(cx, name);
    }
}

#[gpui_kit::gpui::test]
fn the_header_actions_emit_events_and_do_not_route(cx: &mut TestAppContext) {
    let scratch = Scratch::new("events");
    let repo = scratch.repo(&[
        (FlowRef::Legacy, SHIPPED),
        (FlowRef::Named("delivery".to_owned()), DELIVERY),
    ]);
    let flows = scan_flows(&repo);
    let legacy = find_flow(&flows, "implement");
    let delivery = find_flow(&flows, "delivery");

    let handle = open_host(cx, "repo", delivery.clone(), 1200., 1400.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    click(cx, "flow-flowdetail-back");
    assert_eq!(events(handle, cx), vec![FlowDetailEvent::Back]);
    assert_eq!(
        selected(handle, cx).as_deref(),
        Some("plan"),
        "Back is emitted, not routed by the detail entity"
    );

    click(cx, "flow-flowdetail-open-editor");
    let recorded = events(handle, cx);
    assert_eq!(recorded.len(), 2);
    assert_eq!(
        recorded[1],
        FlowDetailEvent::OpenInEditor {
            repo: "repo".to_owned(),
            flow: Some(FlowRef::Named("delivery".to_owned())),
            path: delivery.path.clone(),
        }
    );

    // The legacy slot hands off as the engine's legacy identity.
    refresh(handle, cx, "repo", legacy.clone());
    click(cx, "flow-flowdetail-open-editor");
    let recorded = events(handle, cx);
    assert_eq!(
        recorded.last(),
        Some(&FlowDetailEvent::OpenInEditor {
            repo: "repo".to_owned(),
            flow: Some(FlowRef::Legacy),
            path: legacy.path.clone(),
        })
    );
}

#[gpui_kit::gpui::test]
fn the_header_meta_line_shows_a_transient_based_on_label_only_when_passed(cx: &mut TestAppContext) {
    let scratch = Scratch::new("based-on");
    let repo = scratch.repo(&[
        (FlowRef::Legacy, SHIPPED),
        (FlowRef::Named("delivery".to_owned()), DELIVERY),
    ]);
    let flows = scan_flows(&repo);
    let legacy = find_flow(&flows, "implement");
    let delivery = find_flow(&flows, "delivery");

    let handle = open_host(cx, "repo", legacy, 1200., 1000.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // No label is invented: the meta line is the repository and the size.
    assert_label(cx, "repo · 15 steps · 5 gates");
    assert_no_selector(cx, "flow-flowdetail-based-on");
    assert_no_label(cx, "from warp-flow / implement");

    // A caller's transient label appears after the size, as in the design.
    set_based_on(handle, cx, Some("warp-flow / implement"));
    assert_selector(cx, "flow-flowdetail-based-on");
    assert_label(cx, "repo · 15 steps · 5 gates · from warp-flow / implement");
    assert_eq!(
        handle
            .read_with(cx, |host, cx| host
                .detail
                .read(cx)
                .based_on()
                .map(str::to_owned))
            .expect("the host window is open"),
        Some("warp-flow / implement".to_owned())
    );

    // Whitespace is not a label.
    set_based_on(handle, cx, Some("   "));
    assert_no_selector(cx, "flow-flowdetail-based-on");
    assert_label(cx, "repo · 15 steps · 5 gates");

    // Switching flows drops the stale label instead of carrying it over.
    set_based_on(handle, cx, Some("warp-flow / implement"));
    assert_selector(cx, "flow-flowdetail-based-on");
    refresh(handle, cx, "repo", delivery);
    assert_no_selector(cx, "flow-flowdetail-based-on");
    assert_label(cx, "repo · 12 steps · 4 gates");
}

#[gpui_kit::gpui::test]
fn broken_and_missing_flows_show_an_honest_error_without_fabricated_facts(cx: &mut TestAppContext) {
    let scratch = Scratch::new("broken");
    let cycle = r#"
schema = 3
name = "broken"
revision = 2

[[step]]
id = "a"
kind = "harness"
skill = "code"
depends_on = ["b"]

[[step]]
id = "b"
kind = "harness"
skill = "code"
depends_on = ["a"]
"#;
    let repo = scratch.repo(&[(FlowRef::Named("broken".to_owned()), cycle)]);
    let flows = scan_flows(&repo);
    let broken = find_flow(&flows, "broken");
    let problem = broken
        .problem
        .clone()
        .expect("the cyclic flow carries a problem");
    assert!(
        broken.graph.is_none(),
        "no graph is fabricated for a broken flow"
    );
    assert!(!broken.is_valid());

    let handle = open_host(cx, "repo", broken.clone(), 1200., 900.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    assert_selector(cx, "flow-flowdetail-error");
    assert_selector(cx, "flow-flowdetail-error-title");
    assert_selector(cx, "flow-flowdetail-error-path");
    assert_selector(cx, "flow-flowdetail-error-message");
    assert_label(cx, "This flow could not be shown");
    assert_label(cx, ".flow/broken.toml");
    assert_label(cx, &problem);
    // Beside an error the meta line names the repository only: no zero
    // step/gate count is passed off as a fact of an unreadable file.
    assert_label(cx, "repo");
    assert_no_label(cx, "repo · 0 steps · 0 gates");

    // No graph, no inspector, no legend and no flow facts for a broken flow.
    for name in [
        "flow-flowdetail-diagram",
        "flow-flowdetail-inspector",
        "flow-flowdetail-loops",
        "flow-flowdetail-empty",
        "flow-flowdetail-flow-facts",
        "flow-flowdetail-fact-flow",
        "flow-flowdetail-fact-revision",
        "flow-flowdetail-fact-steps",
        "flow-flowdetail-selected-broken",
    ] {
        assert_no_selector(cx, name);
    }
    assert_selector(cx, "flow-flowdetail-back");
    assert_selector(cx, "flow-flowdetail-open-editor");
    click(cx, "flow-flowdetail-back");
    assert_eq!(events(handle, cx), vec![FlowDetailEvent::Back]);

    // A store reading with no graph and no problem is still an honest error,
    // not an empty diagram or invented facts.
    let missing = flow_view(
        Some("gone"),
        FlowSource::Named,
        "/work/repo/.flow/gone.toml",
        None,
        None,
        None,
    );
    refresh(handle, cx, "repo", missing);
    assert_selector(cx, "flow-flowdetail-error");
    assert_label(cx, "The flow file has no readable graph.");
    assert_label(cx, ".flow/gone.toml");
    assert_no_label(cx, &problem);
    assert_no_selector(cx, "flow-flowdetail-diagram");
    assert_no_selector(cx, "flow-flowdetail-flow-facts");
    assert_no_selector(cx, "flow-flowdetail-fact-flow");
}

#[gpui_kit::gpui::test]
fn a_valid_but_empty_graph_shows_an_empty_state(cx: &mut TestAppContext) {
    let empty_graph = Workflow {
        schema: 3,
        name: "empty".to_owned(),
        revision: 2,
        max_parallel: 2,
        steps: Vec::new(),
        repo_map_cmd: None,
        repo_map: Default::default(),
        env: Default::default(),
        reviewer_read_only: true,
    };
    let flow = flow_view(
        Some("empty"),
        FlowSource::Named,
        "/work/repo/.flow/empty.toml",
        Some(empty_graph),
        Some(2),
        None,
    );

    let handle = open_host(cx, "repo", flow, 1200., 900.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    assert_selector(cx, "flow-flowdetail-empty");
    assert_no_selector(cx, "flow-flowdetail-error");
    assert_no_selector(cx, "flow-flowdetail-diagram");
    assert_no_selector(cx, "flow-flowdetail-inspector");
    assert_no_selector(cx, "flow-flowdetail-loops");
    // The header still names the flow and its real size; the empty panel
    // replaces the graph and the step inspector (and its flow facts).
    assert_label(cx, "empty");
    assert_label(cx, "repo · 0 steps · 0 gates");
    assert_no_selector(cx, "flow-flowdetail-flow-facts");
    assert_no_selector(cx, "flow-flowdetail-fact-flow");
    assert_eq!(selected(handle, cx), None);
    click(cx, "flow-flowdetail-back");
    assert_eq!(events(handle, cx), vec![FlowDetailEvent::Back]);
}

#[gpui_kit::gpui::test]
fn a_narrow_window_scrolls_the_diagram_inside_its_column(cx: &mut TestAppContext) {
    let scratch = Scratch::new("narrow");
    let repo = scratch.repo(&[(FlowRef::Legacy, SHIPPED)]);
    let flow = find_flow(&scan_flows(&repo), "implement");
    let graph = flow.graph.clone().expect("the shipped graph");
    let layout = warp_flow::ui::graph::layout(&graph);

    let handle = open_host(cx, "repo", flow, 900., 800.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let column = cx
        .debug_bounds("flow-flowdetail-column")
        .expect("the diagram column is drawn");
    assert!(
        f32::from(column.size.width) <= 900. * 0.68 + 1.5,
        "the column leaves the inspector its share of the pane"
    );
    assert!(
        f32::from(column.size.width) < layout.column_width(),
        "the picture is wider than the column at this width"
    );
    let scroller = cx
        .debug_bounds("flow-flowdetail-scroll")
        .expect("the diagram scroller is drawn");
    let diagram = cx
        .debug_bounds("flow-flowdetail-diagram")
        .expect("the picture is drawn");
    assert!(
        f32::from(diagram.size.width) > f32::from(scroller.size.width),
        "the picture overflows sideways"
    );
    assert!(
        f32::from(diagram.size.height) > f32::from(scroller.size.height),
        "the 15-step picture overflows vertically"
    );

    let rightmost = layout
        .nodes
        .iter()
        .max_by(|left, right| left.x.total_cmp(&right.x))
        .expect("the layout has nodes");
    let right_selector = format!("flow-flowdetail-node-{}", rightmost.id);
    let before = cx
        .debug_bounds(selector(&right_selector))
        .expect("the rightmost node is drawn");
    assert!(
        f32::from(before.right()) > f32::from(scroller.right()) + 1.,
        "the picture's tail is off the right edge before a scroll"
    );
    scroll(cx, "flow-flowdetail-scroll", -200., 0.);
    let after = cx
        .debug_bounds(selector(&right_selector))
        .expect("the rightmost node is still drawn");
    assert!(
        f32::from(after.left()) < f32::from(before.left()) - 1.,
        "a sideways scroll moves the picture"
    );
    assert!(
        f32::from(after.right()) <= f32::from(scroller.right()) + 1.,
        "and the picture's tail is reachable inside the column"
    );

    let lowest = layout
        .nodes
        .iter()
        .max_by(|left, right| left.y.total_cmp(&right.y))
        .expect("the layout has nodes");
    let low_selector = format!("flow-flowdetail-node-{}", lowest.id);
    let before = cx
        .debug_bounds(selector(&low_selector))
        .expect("the lowest node is drawn");
    assert!(
        f32::from(before.bottom()) > f32::from(scroller.bottom()) + 1.,
        "the picture's end is off the bottom edge before a scroll"
    );
    scroll(cx, "flow-flowdetail-scroll", 0., -160.);
    let after = cx
        .debug_bounds(selector(&low_selector))
        .expect("the lowest node is still drawn");
    assert!(
        f32::from(after.top()) < f32::from(before.top()) - 1.,
        "a vertical scroll moves the picture up"
    );
}

#[gpui_kit::gpui::test]
fn a_refresh_preserves_selection_and_scroll_then_reselects_deterministically(
    cx: &mut TestAppContext,
) {
    let scratch = Scratch::new("refresh");
    let repo = scratch.repo(&[(FlowRef::Legacy, SHIPPED)]);
    let flow = find_flow(&scan_flows(&repo), "implement");
    let original_graph = flow.graph.clone().expect("the shipped graph");

    let handle = open_host(cx, "repo", flow.clone(), 900., 700.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // Scroll in both directions and pick a step below the fold.
    scroll(cx, "flow-flowdetail-scroll", -150., -220.);
    let offset = scroll_offset(handle, cx);
    assert!(
        offset.0 != 0.0 || offset.1 != 0.0,
        "the diagram is scrolled before the refresh"
    );
    select(handle, cx, "test");
    assert_eq!(selected(handle, cx).as_deref(), Some("test"));
    let offset = scroll_offset(handle, cx);

    // An identical scan refresh keeps both the selected step and the offset.
    refresh(handle, cx, "repo", flow.clone());
    assert_eq!(selected(handle, cx).as_deref(), Some("test"));
    assert_eq!(scroll_offset(handle, cx), offset);
    assert_selector(cx, "flow-flowdetail-selected-test");

    // A changed revision that still carries the selected step keeps both too.
    let mut bumped_graph = original_graph.clone();
    bumped_graph.revision = 5;
    let bumped = flow_view(
        Some("implement"),
        FlowSource::Legacy,
        flow.path.to_str().expect("the flow path is UTF-8"),
        Some(bumped_graph),
        Some(5),
        None,
    );
    refresh(handle, cx, "repo", bumped);
    assert_eq!(selected(handle, cx).as_deref(), Some("test"));
    assert_eq!(scroll_offset(handle, cx), offset);

    // A changed graph that no longer carries the selected step selects the
    // first enabled step deterministically and returns the view to the top.
    let mut without_test = original_graph.clone();
    without_test.steps.retain(|step| step.id != "test");
    if let Some(review) = without_test
        .steps
        .iter_mut()
        .find(|step| step.id == "review")
    {
        let dependency = review
            .depends_on
            .as_mut()
            .expect("review names its dependency");
        *dependency = vec!["clippy".to_owned()];
    }
    without_test.revision = 6;
    without_test.validate().expect("the trimmed graph is valid");
    let trimmed = flow_view(
        Some("implement"),
        FlowSource::Legacy,
        flow.path.to_str().expect("the flow path is UTF-8"),
        Some(without_test),
        Some(6),
        None,
    );
    refresh(handle, cx, "repo", trimmed);
    assert_eq!(
        selected(handle, cx).as_deref(),
        Some("analyze"),
        "the first enabled step is the deterministic replacement"
    );
    assert_eq!(scroll_offset(handle, cx), (0.0, 0.0));
    assert_selector(cx, "flow-flowdetail-selected-analyze");
    assert_no_selector(cx, "flow-flowdetail-node-test");
    assert_no_selector(cx, "flow-flowdetail-selected-test");
}

#[gpui_kit::gpui::test]
fn the_preview_uses_its_own_prefix_and_caller_supplied_chrome(cx: &mut TestAppContext) {
    let scratch = Scratch::new("preview");
    let repo = scratch.repo(&[(FlowRef::Named("delivery".to_owned()), DELIVERY)]);
    let flow = find_flow(&scan_flows(&repo), "delivery");

    let handle = open_preview_host(cx, "repo", flow.clone(), 1200., 1400.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // The caller supplies the header and its Close / Use as example actions.
    assert_selector(cx, "test-preview-header");
    assert_selector(cx, "test-preview-title");
    assert_selector(cx, "test-preview-close");
    assert_selector(cx, "test-preview-use");

    // The shared body uses the preview prefix, not the detail prefix.
    for name in [
        "flow-example-preview-page",
        "flow-example-preview-graph-head",
        "flow-example-preview-graph-title",
        "flow-example-preview-graph-hint",
        "flow-example-preview-flow-facts",
        "flow-example-preview-fact-path",
        "flow-example-preview-column",
        "flow-example-preview-scroll",
        "flow-example-preview-diagram",
        "flow-example-preview-node-plan",
        "flow-example-preview-inspector",
        "flow-example-preview-step-head",
        "flow-example-preview-step-title",
        "flow-example-preview-step-kind",
        "flow-example-preview-inspector-divider",
        "flow-example-preview-loops",
        "flow-example-preview-loops-title",
        "flow-example-preview-loop-0",
    ] {
        assert_selector(cx, name);
    }
    for name in [
        "flow-example-preview-header",
        "flow-example-preview-back",
        "flow-example-preview-meta",
        "flow-example-preview-facts-strip",
        "flow-example-preview-read-only",
        "flow-flowdetail-page",
        "flow-flowdetail-header",
        "flow-flowdetail-back",
        "flow-flowdetail-open-editor",
        "flow-flowdetail-node-plan",
        "flow-flowdetail-inspector",
    ] {
        assert_no_selector(cx, name);
    }
    handle
        .read_with(cx, |host, cx| {
            (
                host.detail.read(cx).mode(),
                host.detail.read(cx).prefix().to_owned(),
            )
        })
        .map(|(mode, prefix)| {
            assert_eq!(mode, FlowDetailMode::Preview);
            assert_eq!(prefix, PREVIEW_PREFIX);
        })
        .expect("the preview window is open");
    assert_label(cx, "File: .flow/delivery.toml");
    assert_label(cx, "Size: 12 steps · 4 gates");
    assert_label(cx, "Flow diagram");
    assert_no_label(cx, "Workflow diagram");
    assert_label(cx, "Arrows read downwards; accent arrows loop back");
    assert_no_label(cx, "Read-only");

    // Node selection works in the preview and updates the shared inspector.
    click(cx, "flow-example-preview-node-version");
    assert_eq!(preview_selected(handle, cx).as_deref(), Some("version"));
    assert_selector(cx, "flow-example-preview-selected-version");
    assert_no_selector(cx, "flow-example-preview-selected-plan");
    assert_label(cx, "Kind: gate");
    assert_label(cx, "Command: python3 scripts/version.py check");
    assert_label(cx, "Loop 1 target: code");
    assert_label(cx, "gate · step 4 of 12");
    let step = flow
        .graph
        .as_ref()
        .and_then(|graph| graph.step("version"))
        .cloned()
        .expect("the version step");
    let graph = flow.graph.as_ref().expect("the delivery graph");
    let reading = step_reading(graph, &step);
    let prefix = PREVIEW_PREFIX;
    for section in &reading.sections {
        assert_selector(cx, &format!("{prefix}-section-{}", section.key));
        for fact in &section.facts {
            assert_selector(cx, &format!("{prefix}-fact-{}", fact.key));
            assert_label(cx, &fact.accessible());
        }
    }
}

// The prefix constants are part of the public contract Task 13/16 build on;
// this keeps them checked against the selectors this probe actually drives.
#[test]
fn the_selector_prefixes_are_the_documented_ones() {
    assert_eq!(DETAIL_PREFIX, "flow-flowdetail");
    assert_eq!(PREVIEW_PREFIX, "flow-example-preview");
}
