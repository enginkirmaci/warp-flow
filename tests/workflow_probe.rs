//! Headless probe for the workflow editor: the graph it loads, the revision it
//! appends on save, the validation that stops a graph the engine would refuse,
//! and the empty-folder start.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use gpui::prelude::*;
use gpui::{
    Entity, IntoElement, Modifiers, Point, Render, ScrollDelta, ScrollEvent, ScrollSource,
    TestAppContext, TouchPhase, VisualTestContext, Window, div, point, px, size,
};
use gpui_kit::test::TestQueryExt as _;
use warp_flow::store;
use warp_flow::theme;
use warp_flow::ui::screens::{ScreenRun, WorkflowScreen};
use warp_flow_core::flows::FlowRef;
use warp_flow_core::graph::{OnExhausted, StepKind, Trigger, Workflow};

static HOME_LOCK: Mutex<()> = Mutex::new(());

fn hold_home() -> MutexGuard<'static, ()> {
    HOME_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn scratch_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!(
        "warpflow-workflow-probe-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: the probe holds HOME_LOCK for its whole scenario. The agent
    // materializer honors DSH_HOME and XDG_CONFIG_HOME as well as HOME, so
    // they must point into the scratch home too: a probe must never write the
    // real OpenCode agents or DSH profile.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
        std::env::set_var("DSH_HOME", home.join(".dsh"));
    }
    home
}

const WORKFLOW: &str = r#"
schema = 3
name = "implement"
revision = 4

[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"
produces = "spec.md"

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true
depends_on = ["analyze"]

[[step]]
id = "check"
kind = "gate"
command = "cargo test"
depends_on = ["code"]
"#;

/// Two roots, and two children of the first: a step's siblings are the steps
/// with the same parent, and nothing else.
const SIBLINGS: &str = r#"
schema = 3
name = "siblings"
revision = 3
max_parallel = 2

[[step]]
id = "first"
kind = "harness"
skill = "analyze"

# a second root: `depends_on = []` is what says "wait for nothing" when the
# default is "wait for everything above" (ADR-0018)
[[step]]
id = "second"
kind = "harness"
skill = "analyze"
depends_on = []

[[step]]
id = "left"
kind = "harness"
skill = "code"
depends_on = ["first"]

[[step]]
id = "right"
kind = "harness"
skill = "code"
depends_on = ["first"]
"#;

/// A merge that names no conflict step yet, the harness step that could resolve
/// one, and the run's cleanup: the merge form's field, and a kind whose shape
/// the schema refuses to carry fields.
const CONFLICT: &str = r#"
schema = 3
name = "conflict"
revision = 2
max_parallel = 2

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
push = false

[[step]]
id = "resolver"
kind = "harness"
skill = "merge-conflict"
per_task = true
harness = "dsh"
model = "deepseek/v4"
effort = "max"
depends_on = ["merge"]

[[step]]
id = "cleanup"
kind = "cleanup"
per_task = false
depends_on = ["merge"]
"#;

/// A workflow file that parses with no steps at all: the editor must treat it
/// as an empty menu, not crash when asked to add to it.
const ZERO_STEPS: &str = r#"
schema = 3
name = "implement"
revision = 1
max_parallel = 2
"#;

/// A valid named flow: its name equals its file id, and its one step is not
/// the legacy template's pipeline.
const NAMED_REVIEW: &str = r#"
schema = 3
name = "review"
revision = 2

[[step]]
id = "inspect"
kind = "harness"
skill = "review"
produces = "review.md"
"#;

/// A second valid named flow, at a different revision.
const NAMED_BUILD: &str = r#"
schema = 3
name = "build"
revision = 6

[[step]]
id = "compile"
kind = "gate"
command = "cargo build"
depends_on = []
"#;

/// Write a named flow through the engine's path rule.
fn seed_named(repo: &Path, id: &str, template: &str) -> PathBuf {
    let path = warp_flow_core::layout::named_flow_file(repo, id);
    std::fs::create_dir_all(path.parent().expect("the .flow folder")).expect("the .flow folder");
    std::fs::write(&path, template).expect("the named flow");
    path
}

/// A committed throwaway repository with one issue folder.
fn seed_repo(home: &Path, workflow: Option<&str>) -> (PathBuf, PathBuf) {
    let repo = home.join("repo");
    let issue = repo.join(".scratch/demo");
    std::fs::create_dir_all(issue.join("issues")).expect("issue folder");
    std::fs::write(
        issue.join("spec.md"),
        "---\nstatus: ready-for-agent\n---\n\n# A workflow to edit\n\nBody.\n",
    )
    .expect("spec.md");
    if let Some(workflow) = workflow {
        std::fs::write(warp_flow_core::layout::pinned_workflow(&issue), workflow)
            .expect("workflow.toml");
    }
    std::fs::create_dir_all(warp_flow_core::layout::dir(&repo)).expect("the .flow folder");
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
struct ScreenHost(Entity<WorkflowScreen>);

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

/// Poll until an asynchronous editor action has landed. The editor's Save,
/// Add isolation and Install work run on a background task and come back
/// through the window's update; `settle` alone may run before they finish.
fn pump_until(
    cx: &mut VisualTestContext,
    what: &str,
    mut done: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !done(cx) {
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn selector(name: &str) -> &'static str {
    Box::leak(name.to_string().into_boxed_str())
}

fn click(cx: &mut VisualTestContext, name: &str) {
    reveal(cx, name);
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

/// Wheel the inspector's form until `name` is wholly inside the window.
///
/// The form is taller than a 860-px window at the default text size, and the
/// edge rows sit near its bottom, so a press on them scrolls the way a
/// person's would — the probe follows the row instead of pretending the whole
/// form fits.
fn reveal(cx: &mut VisualTestContext, name: &str) {
    let inspector = cx
        .debug_bounds("flow-workflow-inspector")
        .expect("the inspector is drawn");
    for _ in 0..10 {
        let bounds = cx
            .debug_bounds(selector(name))
            .unwrap_or_else(|| panic!("{name} is missing from the frame"));
        let window = cx.update(|window, _| window.bounds());
        if bounds.origin.y + bounds.size.height <= window.origin.y + window.size.height {
            return;
        }
        let at = Point {
            x: inspector.origin.x + inspector.size.width / 2.,
            y: inspector.origin.y + inspector.size.height / 2.,
        };
        cx.simulate_event(ScrollEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(px(0.), px(-160.))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        });
        settle(cx);
    }
    panic!("{name} never scrolled into view");
}

/// Wheel the inspector's form back up until `name` is inside the scroll body.
///
/// `reveal` only scrolls downwards. A form tall enough to need scrolling to
/// its bottom can leave an earlier control under the fixed head, so a probe
/// that returns to the top of the form calls this first.
fn reveal_up(cx: &mut VisualTestContext, name: &str) {
    let body = cx
        .debug_bounds("flow-workflow-body")
        .expect("the inspector body is drawn");
    for _ in 0..10 {
        let bounds = cx
            .debug_bounds(selector(name))
            .unwrap_or_else(|| panic!("{name} is missing from the frame"));
        if bounds.origin.y >= body.origin.y {
            return;
        }
        let at = Point {
            x: body.origin.x + body.size.width / 2.,
            y: body.origin.y + body.size.height / 2.,
        };
        cx.simulate_event(ScrollEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(px(0.), px(160.))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        });
        settle(cx);
    }
    panic!("{name} never scrolled back up into view");
}

/// Click into a field and type `value` into it.
fn set_field(cx: &mut VisualTestContext, name: &str, value: &str) {
    let bounds = cx
        .debug_bounds(selector(name))
        .unwrap_or_else(|| panic!("{name} is missing from the frame"));
    let center = Point {
        x: bounds.origin.x + bounds.size.width / 2.,
        y: bounds.origin.y + bounds.size.height / 2.,
    };
    cx.simulate_click(center, Modifiers::default());
    settle(cx);
    cx.simulate_input(value);
    settle(cx);
}

/// A node's left edge in window pixels: where the diagram draws it.
fn indent_of(cx: &mut VisualTestContext, index: usize) -> f32 {
    let bounds = cx
        .debug_bounds(selector(&format!("flow-workflow-step-{index}")))
        .unwrap_or_else(|| panic!("step {index} is a node in the diagram"));
    f32::from(bounds.origin.x)
}

/// The graph's step ids in declaration order, for a probe that reorders them.
fn step_ids(handle: &gpui::WindowHandle<ScreenHost>, cx: &mut VisualTestContext) -> Vec<String> {
    handle
        .read_with(cx, |host, cx| {
            host.0.read(cx).graph_for_probe().map(|graph| {
                graph
                    .steps
                    .iter()
                    .map(|step| step.id.clone())
                    .collect::<Vec<String>>()
            })
        })
        .expect("the window is open")
        .expect("a graph")
}

fn screen_run(repo: &Path) -> ScreenRun {
    let snapshot = store::scan(&[repo.to_path_buf()]);
    let run = snapshot
        .runs()
        .next()
        .expect("the seeded run is scanned")
        .clone();
    ScreenRun {
        run: Arc::new(run),
        repo: repo.to_path_buf(),
        driving: false,
        read_only: false,
    }
}

fn open(cx: &mut TestAppContext, run: ScreenRun) -> gpui::WindowHandle<ScreenHost> {
    cx.open_window(size(px(1200.), px(860.)), |_window, cx| {
        let screen = cx.new(WorkflowScreen::new);
        screen.update(cx, |screen, cx| screen.show(run.clone(), cx));
        ScreenHost(screen)
    })
}

/// Write `template` as the repository's workflow and open `Repos › Workflow`
/// on it, the way the tab does.
fn open_template(
    cx: &mut TestAppContext,
    repo: &Path,
    template: &str,
) -> gpui::WindowHandle<ScreenHost> {
    open_template_sized(cx, repo, template, 1200., 860.)
}

/// The same, at a chosen window size: the diagram shows the whole picture at a
/// wide window and scrolls sideways at a narrow one.
fn open_template_sized(
    cx: &mut TestAppContext,
    repo: &Path,
    template: &str,
    width: f32,
    height: f32,
) -> gpui::WindowHandle<ScreenHost> {
    std::fs::write(warp_flow_core::layout::workflow_file(repo), template)
        .expect("the repository template");
    let repo = repo.to_path_buf();
    cx.open_window(size(px(width), px(height)), |_window, cx| {
        let screen = cx.new(WorkflowScreen::new);
        screen.update(cx, |screen, cx| {
            screen.show_repository(repo.clone(), cx);
        });
        ScreenHost(screen)
    })
}

/// Open `Repos › Workflow` on `repo` without writing a template: the path a
/// repository with no `.flow/workflow.toml` takes.
fn open_repository(cx: &mut TestAppContext, repo: &Path) -> gpui::WindowHandle<ScreenHost> {
    let repo = repo.to_path_buf();
    cx.open_window(size(px(1200.), px(860.)), |_window, cx| {
        let screen = cx.new(WorkflowScreen::new);
        screen.update(cx, |screen, cx| {
            screen.show_repository(repo.clone(), cx);
        });
        ScreenHost(screen)
    })
}

/// Open the flow-scoped editor on one exact flow slot.
fn open_flow_at(
    cx: &mut TestAppContext,
    repo: &Path,
    flow: FlowRef,
) -> gpui::WindowHandle<ScreenHost> {
    let repo = repo.to_path_buf();
    cx.open_window(size(px(1200.), px(860.)), |_window, cx| {
        let screen = cx.new(WorkflowScreen::new);
        screen.update(cx, |screen, cx| {
            screen.show_flow(repo.clone(), flow.clone(), cx);
        });
        ScreenHost(screen)
    })
}

/// Point an open editor at another repository flow, as a route/poll would.
fn show_flow_on(
    handle: &gpui::WindowHandle<ScreenHost>,
    cx: &mut VisualTestContext,
    repo: &Path,
    flow: FlowRef,
) {
    let repo = repo.to_path_buf();
    handle
        .update(cx, |host, _, cx| {
            host.0
                .update(cx, |screen, cx| screen.show_flow(repo.clone(), flow, cx));
        })
        .expect("the window is open");
    settle(cx);
}

/// Point an open editor at a repository's default flow, as the window's poll
/// does.
fn show_repository_on(
    handle: &gpui::WindowHandle<ScreenHost>,
    cx: &mut VisualTestContext,
    repo: &Path,
) {
    let repo = repo.to_path_buf();
    handle
        .update(cx, |host, _, cx| {
            host.0
                .update(cx, |screen, cx| screen.show_repository(repo.clone(), cx));
        })
        .expect("the window is open");
    settle(cx);
}

/// The flow slot the editor reports.
fn flow_of(handle: &gpui::WindowHandle<ScreenHost>, cx: &mut VisualTestContext) -> Option<FlowRef> {
    handle
        .read_with(cx, |host, cx| host.0.read(cx).flow_for_probe())
        .expect("the window is open")
}

/// The exact file the editor reports it reads and saves.
fn flow_path_of(
    handle: &gpui::WindowHandle<ScreenHost>,
    cx: &mut VisualTestContext,
) -> Option<PathBuf> {
    handle
        .read_with(cx, |host, cx| host.0.read(cx).flow_path_for_probe())
        .expect("the window is open")
}

/// The working graph as the editor holds it.
fn graph_of(handle: &gpui::WindowHandle<ScreenHost>, cx: &mut VisualTestContext) -> Workflow {
    handle
        .read_with(cx, |host, cx| host.0.read(cx).graph_for_probe().cloned())
        .expect("the window is open")
        .expect("a graph")
}

/// Select a step by index, as clicking its row does, and draw the result.
fn select(handle: &gpui::WindowHandle<ScreenHost>, cx: &mut VisualTestContext, index: usize) {
    handle
        .update(cx, |host, _, cx| {
            host.0
                .update(cx, |screen, cx| screen.select_for_probe(index, cx));
        })
        .expect("the window is open");
    settle(cx);
}

/// One row's meta line, as the list draws it.
fn meta_of(
    handle: &gpui::WindowHandle<ScreenHost>,
    cx: &mut VisualTestContext,
    index: usize,
) -> String {
    handle
        .read_with(cx, |host, cx| host.0.read(cx).meta_for_probe(index))
        .expect("the window is open")
        .expect("a row")
}

/// The default document a repository with no `.flow/workflow.toml` starts
/// from: the shipped template's 15-step pipeline in template order, every step
/// off, the CI checks in their repository-agnostic form, and the merge naming
/// no disabled repair step.
fn assert_default_pipeline(graph: &Workflow) {
    assert_eq!(
        graph
            .steps
            .iter()
            .map(|step| step.id.as_str())
            .collect::<Vec<_>>(),
        [
            "analyze",
            "approve-plan",
            "code",
            "version",
            "format",
            "lint",
            "test",
            "review",
            "bump",
            "merge",
            "resolve-conflict",
            "fix-gates",
            "summary",
            "approve-result",
            "cleanup",
        ],
        "the default document is the shipped template's pipeline in template order"
    );
    assert!(
        graph.steps.iter().all(|step| !step.enabled),
        "the default document is a menu: every step arrives off"
    );
    graph
        .validate()
        .expect("the default document is a graph the editor may save");

    // The file reads downwards: the header, the joins and merge omit
    // `depends_on`; each chain names the step it leaves from; no step is an
    // unintended explicit root.
    for id in ["analyze", "approve-plan", "code", "bump", "merge"] {
        let step = graph.step(id).unwrap_or_else(|| panic!("`{id}` is a step"));
        assert_eq!(
            step.depends_on, None,
            "`{id}` waits for every step above it, because it omits depends_on"
        );
    }
    assert!(
        graph
            .steps
            .iter()
            .all(|step| step.depends_on != Some(Vec::new())),
        "no default step is an explicit root"
    );

    // `Workflow::dependencies` is the resolver the run reads: an omitted set
    // expands to every step above, so the resolved chain must match the
    // template instead of only counting its steps.
    let expected: [(&str, &[&str]); 15] = [
        ("analyze", &[]),
        ("approve-plan", &["analyze"]),
        ("code", &["analyze", "approve-plan"]),
        ("version", &["code"]),
        ("format", &["version"]),
        ("lint", &["format"]),
        ("test", &["lint"]),
        ("review", &["test"]),
        (
            "bump",
            &[
                "analyze",
                "approve-plan",
                "code",
                "version",
                "format",
                "lint",
                "test",
                "review",
            ],
        ),
        (
            "merge",
            &[
                "analyze",
                "approve-plan",
                "code",
                "version",
                "format",
                "lint",
                "test",
                "review",
                "bump",
            ],
        ),
        ("resolve-conflict", &["merge"]),
        ("fix-gates", &["merge"]),
        ("summary", &["merge"]),
        ("approve-result", &["summary"]),
        ("cleanup", &["approve-result"]),
    ];
    for (id, waits_for) in expected {
        let step = graph.step(id).unwrap_or_else(|| panic!("`{id}` is a step"));
        assert_eq!(
            graph.dependencies(step),
            waits_for
                .iter()
                .map(|id| (*id).to_owned())
                .collect::<Vec<String>>(),
            "`{id}` resolves to the template's dependencies"
        );
    }

    // The pipeline's shape: the analyze session writes the spec, then the
    // first human gate, then per-task code and its four gates.
    let analyze = graph.step("analyze").expect("analyze");
    assert_eq!(analyze.kind, StepKind::Harness);
    assert_eq!(analyze.skill.as_deref(), Some("analyze"));
    assert_eq!(analyze.produces.as_deref(), Some("spec.md"));
    assert!(!analyze.per_task);
    let code = graph.step("code").expect("code");
    assert_eq!(code.kind, StepKind::Harness);
    assert_eq!(code.skill.as_deref(), Some("code"));
    assert!(code.per_task);

    // The checks are language-neutral `REPLACE:` placeholders: a repository of
    // any toolchain enables the steps it has and writes its own commands.
    for (id, command) in [
        (
            "version",
            "REPLACE: the repository's version consistency check",
        ),
        ("format", "REPLACE: the repository's format check"),
        ("lint", "REPLACE: the repository's lint or build check"),
        ("test", "REPLACE: the repository's test command"),
    ] {
        let step = graph.step(id).unwrap_or_else(|| panic!("`{id}` is a step"));
        assert_eq!(step.kind, StepKind::Gate);
        assert_eq!(step.command.as_deref(), Some(command), "`{id}`'s command");
        assert!(step.per_task, "`{id}` measures one task's branch");
    }

    // The bump gate stays in the menu as the template's mechanical bump.
    let bump = graph.step("bump").expect("bump");
    assert_eq!(bump.kind, StepKind::Gate);
    assert_eq!(
        bump.command.as_deref(),
        Some("REPLACE: the repository's version bump")
    );
    assert!(!bump.per_task, "the bump runs once for the run");

    // The two human gates: the plan approval keeps its rejection edge, while
    // the result approval deliberately has none.
    let approve_plan = graph.step("approve-plan").expect("approve-plan");
    assert_eq!(approve_plan.kind, StepKind::Question);
    assert_eq!(approve_plan.edges.len(), 1);
    assert_eq!(approve_plan.edges[0].to, "analyze");
    assert_eq!(approve_plan.edges[0].when, Trigger::AnswerNo);
    assert_eq!(approve_plan.edges[0].max, Some(2));
    let approve_result = graph.step("approve-result").expect("approve-result");
    assert_eq!(approve_result.kind, StepKind::Question);
    assert!(
        approve_result.edges.is_empty(),
        "a rejected result blocks the run and its cleanup; it has nowhere to loop"
    );

    // The cleanup chain is summary → approve-result → cleanup, never cleanup
    // straight from merge: the branches stay until a person accepted the report.
    let summary = graph.step("summary").expect("summary");
    assert_eq!(
        summary.depends_on.as_deref(),
        Some(&["merge".to_owned()][..])
    );
    assert_eq!(summary.produces.as_deref(), Some("summary.md"));
    assert!(!summary.per_task, "the report belongs to the run");
    assert_eq!(
        approve_result.depends_on.as_deref(),
        Some(&["summary".to_owned()][..])
    );
    let cleanup = graph.step("cleanup").expect("cleanup");
    assert_eq!(cleanup.kind, StepKind::Cleanup);
    assert_eq!(
        cleanup.depends_on.as_deref(),
        Some(&["approve-result".to_owned()][..]),
        "cleanup waits for the result approval, not the merge"
    );
    assert!(!cleanup.per_task);

    // Review writes its verdict artifact and loops back to code with a budget.
    let review = graph.step("review").expect("review");
    assert_eq!(review.kind, StepKind::Harness);
    assert_eq!(review.skill.as_deref(), Some("review"));
    assert_eq!(review.produces.as_deref(), Some("review.md"));
    assert!(review.per_task);
    let edge = review
        .edges
        .iter()
        .find(|edge| edge.when == Trigger::VerdictChanges)
        .expect("review loops back on a changes verdict");
    assert_eq!(edge.to, "code");
    assert_eq!(edge.max, Some(3));
    assert_eq!(
        edge.on_exhausted, None,
        "the default review edge keeps its default block behaviour"
    );
    assert_eq!(edge.exhausted(), OnExhausted::Block);

    // The merge is the barrier and names no repair step while they are off:
    // validation refuses a named step that is disabled.
    let merge = graph.step("merge").expect("merge");
    assert_eq!(merge.kind, StepKind::Merge);
    assert!(merge.per_task);
    assert_eq!(merge.mode.as_deref(), Some("local"));
    assert_eq!(merge.on_conflict, None);
    assert_eq!(merge.on_gate_failed, None);
    for (id, skill) in [
        ("resolve-conflict", "merge-conflict"),
        ("fix-gates", "fix-gates"),
    ] {
        let step = graph.step(id).unwrap_or_else(|| panic!("`{id}` is a step"));
        assert_eq!(step.kind, StepKind::Harness);
        assert_eq!(step.skill.as_deref(), Some(skill));
        assert!(step.per_task);
        assert_eq!(step.depends_on.as_deref(), Some(&["merge".to_owned()][..]));
    }
}

#[gpui_kit::gpui::test]
fn the_editor_loads_saves_a_new_revision_and_refuses_a_cycle(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("editor");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, issue) = seed_repo(&home, Some(WORKFLOW));
    let run = screen_run(&repo);

    let handle = open(cx, run);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // the seeded steps are the working graph
    assert!(cx.debug_bounds("flow-workflow-step-0").is_some());
    assert!(cx.debug_bounds("flow-workflow-step-2").is_some());
    assert!(cx.debug_bounds("flow-workflow-inspector").is_some());
    let graph = handle
        .read_with(cx, |host, cx| host.0.read(cx).graph_for_probe().cloned())
        .expect("the window is open")
        .expect("the graph loaded");
    assert_eq!(graph.revision, 4);
    assert_eq!(graph.steps.len(), 3);

    // add a step: the toolbar marks the graph dirty and offers Save
    click(cx, "flow-workflow-add");
    assert!(cx.debug_bounds("flow-workflow-dirty").is_some());
    let graph = handle
        .read_with(cx, |host, cx| host.0.read(cx).graph_for_probe().cloned())
        .expect("the window is open")
        .expect("the graph is still there");
    assert_eq!(graph.steps.len(), 4);
    assert_eq!(graph.steps[1].kind, StepKind::Harness);

    // save writes the file as the next revision
    click(cx, "flow-workflow-save");
    let on_disk = Workflow::read(warp_flow_core::layout::pinned_workflow(&issue))
        .expect("the editor wrote the file");
    assert_eq!(on_disk.revision, 5, "a change appends a revision");
    assert_eq!(on_disk.steps.len(), 4);
    assert_eq!(on_disk.steps[1].id, "step-4");
    assert!(cx.debug_bounds("flow-workflow-status").is_some());

    // a cycle is refused by the validator and nothing is written
    let mut cycle = on_disk.clone();
    cycle.steps[0].depends_on = Some(vec![cycle.steps[2].id.clone()]);
    cycle.steps[2].depends_on = Some(vec![cycle.steps[0].id.clone()]);
    handle
        .update(cx, |host, _window, cx| {
            host.0
                .update(cx, |screen, cx| screen.set_graph_for_probe(cycle, cx));
        })
        .expect("the window is open");
    settle(cx);
    click(cx, "flow-workflow-save");
    assert!(
        cx.debug_bounds("flow-workflow-error").is_some(),
        "the cycle is refused in one line"
    );
    let after = Workflow::read(warp_flow_core::layout::pinned_workflow(&issue))
        .expect("the file is untouched");
    assert_eq!(
        after.revision, on_disk.revision,
        "a refused save writes nothing"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// A question step's shape and options are edited in the inspector: the Ask
/// select switches the shape, Options rows add/edit/remove values, the engine's
/// diagnostics appear live before Save, and the saved file carries both fields.
#[gpui_kit::gpui::test]
fn a_question_step_edits_ask_options_validation_and_saves(cx: &mut TestAppContext) {
    const QUESTIONS: &str = r#"
schema = 3
name = "questions"
revision = 2

[[step]]
id = "pick"
kind = "question"
ask = "select"
options = ["A", "B"]
"#;
    let _guard = hold_home();
    let home = scratch_home("question-editor");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(QUESTIONS));
    let handle = open_template(cx, &repo, QUESTIONS);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // The inspector shows the Ask shape and the option rows of the selected
    // question step.
    assert!(cx.debug_bounds("flow-step-ask-row").is_some());
    assert!(cx.debug_bounds("flow-step-ask-select").is_some());
    assert!(cx.debug_bounds("flow-step-options").is_some());
    assert!(cx.debug_bounds("flow-field-option-0").is_some());
    assert!(cx.debug_bounds("flow-field-option-1").is_some());
    assert_eq!(
        graph_of(&handle, cx).steps[0].ask.as_deref(),
        Some("select")
    );

    // Switching to text clears the options a text question may not carry.
    click(cx, "flow-step-ask-text");
    let graph = graph_of(&handle, cx);
    assert_eq!(graph.steps[0].ask.as_deref(), Some("text"));
    assert_eq!(graph.steps[0].options, None);
    assert!(
        cx.debug_bounds("flow-step-options").is_none(),
        "a valid text question shows no option rows"
    );
    assert!(
        validation_of(&handle, cx).is_empty(),
        "a text question with no options is valid"
    );

    // Switching to multi makes options required; the live validation names
    // the step and the options field before any Save.
    click(cx, "flow-step-ask-multi");
    let graph = graph_of(&handle, cx);
    assert_eq!(graph.steps[0].ask.as_deref(), Some("multi"));
    assert_eq!(graph.steps[0].options, None);
    assert!(cx.debug_bounds("flow-step-options").is_some());
    let issues = validation_of(&handle, cx);
    let missing = issues
        .iter()
        .find(|(step, field, ..)| step.as_deref() == Some("pick") && *field == Some("options"))
        .unwrap_or_else(|| panic!("missing options finding: {issues:?}"));
    assert!(missing.2, "missing options blocks Save");
    assert!(
        missing.3.contains("declares no `options`"),
        "the message names the missing options: {missing:?}"
    );
    assert!(
        missing.4.contains("options = [\"A\", \"B\"]"),
        "the hint gives a concrete fix: {missing:?}"
    );

    // Add two empty rows: the engine's diagnostics name the empty entries.
    click(cx, "flow-step-option-add");
    click(cx, "flow-step-option-add");
    let graph = graph_of(&handle, cx);
    assert_eq!(
        graph.steps[0].options,
        Some(vec![String::new(), String::new()])
    );
    assert!(cx.debug_bounds("flow-field-option-0").is_some());
    assert!(cx.debug_bounds("flow-field-option-1").is_some());
    let issues = validation_of(&handle, cx);
    assert!(
        issues.iter().any(|(step, field, _, message, _)| {
            step.as_deref() == Some("pick")
                && *field == Some("options")
                && message.contains("empty option at index 0")
        }),
        "empty options are named live: {issues:?}"
    );

    // Typing the option values clears the findings and writes both fields.
    type_field(cx, "flow-field-option-0", "Alpha");
    type_field(cx, "flow-field-option-1", "Beta");
    let graph = graph_of(&handle, cx);
    assert_eq!(
        graph.steps[0].options,
        Some(vec!["Alpha".to_owned(), "Beta".to_owned()])
    );
    assert!(
        validation_of(&handle, cx).is_empty(),
        "valid options leave no finding"
    );

    click(cx, "flow-workflow-page-save");
    pump_until(cx, "the question step to save", |_cx| {
        Workflow::read(warp_flow_core::layout::workflow_file(&repo))
            .is_ok_and(|graph| graph.revision == 3)
    });
    let on_disk =
        Workflow::read(warp_flow_core::layout::workflow_file(&repo)).expect("the saved file");
    assert_eq!(on_disk.steps[0].ask.as_deref(), Some("multi"));
    assert_eq!(
        on_disk.steps[0].options,
        Some(vec!["Alpha".to_owned(), "Beta".to_owned()])
    );

    // Removing every option leaves the shape requiring options again.
    click(cx, "flow-step-option-remove-0");
    let graph = graph_of(&handle, cx);
    assert_eq!(graph.steps[0].options, Some(vec!["Beta".to_owned()]));
    assert!(cx.debug_bounds("flow-field-option-1").is_none());
    click(cx, "flow-step-option-remove-0");
    let graph = graph_of(&handle, cx);
    assert_eq!(graph.steps[0].options, None);
    assert!(
        validation_of(&handle, cx)
            .iter()
            .any(|(step, field, blocking, ..)| {
                step.as_deref() == Some("pick") && *field == Some("options") && *blocking
            }),
        "removing the last option brings the validation finding back"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// `ask` and `options` are execution-affecting: changing the shape or the
/// offered options shows on the diff's execution side, while writing the
/// default `approve` explicitly is not an execution change.
#[gpui_kit::gpui::test]
fn ask_and_options_differ_on_the_execution_side(cx: &mut TestAppContext) {
    const QUESTIONS: &str = r#"
schema = 3
name = "questions"
revision = 2

[[step]]
id = "pick"
kind = "question"
ask = "select"
options = ["A", "B"]

[[step]]
id = "confirm"
kind = "question"
"#;
    let _guard = hold_home();
    let home = scratch_home("question-diff");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(QUESTIONS));
    let handle = open_template(cx, &repo, QUESTIONS);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let mut working = graph_of(&handle, cx);
    working.steps[0].ask = Some("multi".to_owned());
    working.steps[0].options = Some(vec!["A".to_owned(), "B".to_owned(), "C".to_owned()]);
    // Writing the default `approve` explicitly changes no execution.
    working.steps[1].ask = Some("approve".to_owned());
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.set_graph_for_probe(working.clone(), cx)
            });
        })
        .expect("the window is open");
    settle(cx);

    let (execution, metadata) = handle
        .read_with(cx, |host, cx| host.0.read(cx).revision_diff_for_probe(2))
        .expect("the window is open")
        .expect("revision 2 is in the card");
    let ask_line = execution
        .iter()
        .find(|line| line.contains("`pick`") && line.contains("`ask`"))
        .unwrap_or_else(|| panic!("ask is execution-affecting: {execution:?}"));
    assert!(
        ask_line.contains("`select`") && ask_line.contains("`multi`"),
        "{ask_line}"
    );
    let options_line = execution
        .iter()
        .find(|line| line.contains("`pick`") && line.contains("`options`"))
        .unwrap_or_else(|| panic!("options are execution-affecting: {execution:?}"));
    assert!(
        options_line.contains("`A`, `B`") && options_line.contains("`A`, `B`, `C`"),
        "{options_line}"
    );
    assert!(
        !execution
            .iter()
            .any(|line| line.contains("`confirm`") && line.contains("`ask`")),
        "explicit default approve is not an execution change: {execution:?}"
    );
    assert!(
        metadata.is_empty(),
        "ask/options never land on the metadata side: {metadata:?}"
    );

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn removing_a_step_rewires_explicit_dependents_and_discard_restores(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("remove-inherit");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(WORKFLOW));
    let handle = open_template(cx, &repo, WORKFLOW);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // Removing `code` must not leave `check` as a root: it inherits `analyze`.
    select(&handle, cx, 1);
    click(cx, "flow-workflow-remove");
    let graph = graph_of(&handle, cx);
    assert_eq!(
        graph
            .steps
            .iter()
            .map(|step| step.id.as_str())
            .collect::<Vec<_>>(),
        vec!["analyze", "check"]
    );
    assert_eq!(
        graph.steps[1].depends_on,
        Some(vec!["analyze".to_owned()]),
        "an explicit dependent inherits the removed step's resolved dependencies"
    );
    let notice = handle
        .read_with(cx, |host, cx| {
            host.0.read(cx).notice_for_probe().map(str::to_owned)
        })
        .expect("the window is open")
        .expect("the removal notice");
    assert!(
        notice.contains("check") && notice.contains("analyze"),
        "the notice names the rewired edge: {notice}"
    );
    assert!(cx.debug_bounds("flow-workflow-notice").is_some());
    assert!(cx.debug_bounds("flow-workflow-dirty").is_some());

    // Discard puts the last saved graph back.
    assert!(cx.debug_bounds("flow-workflow-page-bar").is_some());
    click(cx, "flow-workflow-page-discard");
    let restored = graph_of(&handle, cx);
    assert_eq!(restored.steps.len(), 3);
    assert_eq!(restored.steps[2].depends_on, Some(vec!["code".to_owned()]));
    assert!(cx.debug_bounds("flow-workflow-dirty").is_none());

    // Remove again and save from the page-level button: the file keeps the
    // rewired edge.
    select(&handle, cx, 1);
    click(cx, "flow-workflow-remove");
    click(cx, "flow-workflow-page-save");
    pump_until(cx, "the page-level save to land", |_cx| {
        Workflow::read(warp_flow_core::layout::workflow_file(&repo))
            .is_ok_and(|graph| graph.steps.len() == 2)
    });
    let saved =
        Workflow::read(warp_flow_core::layout::workflow_file(&repo)).expect("the saved flow");
    assert_eq!(saved.steps[1].id, "check");
    assert_eq!(saved.steps[1].depends_on, Some(vec!["analyze".to_owned()]));

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn an_unfilled_replace_gate_is_refused_by_save(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("replace-refusal");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(WORKFLOW));
    let handle = open_template(cx, &repo, WORKFLOW);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let mut graph = graph_of(&handle, cx);
    graph.steps[2].command = Some("REPLACE: the repository's test command".to_owned());
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.set_graph_for_probe(graph, cx);
            });
        })
        .expect("the window is open");
    settle(cx);

    click(cx, "flow-workflow-save");
    let error = handle
        .read_with(cx, |host, cx| {
            host.0.read(cx).error_for_probe().map(str::to_owned)
        })
        .expect("the window is open")
        .expect("the save is refused");
    assert!(
        error.contains("REPLACE:") && error.contains("check"),
        "the refusal names the gate and the placeholder: {error}"
    );
    assert!(cx.debug_bounds("flow-workflow-error").is_some());
    let on_disk = Workflow::read(warp_flow_core::layout::workflow_file(&repo)).expect("the file");
    assert_eq!(
        on_disk.steps[2].command.as_deref(),
        Some("cargo test"),
        "the refused save left the file untouched"
    );
    assert_eq!(on_disk.revision, 4);

    // The page-level Save takes the same validation path.
    click(cx, "flow-workflow-page-save");
    let on_disk = Workflow::read(warp_flow_core::layout::workflow_file(&repo)).expect("the file");
    assert_eq!(on_disk.revision, 4);
    assert_eq!(on_disk.steps[2].command.as_deref(), Some("cargo test"));

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn a_save_warns_which_live_runs_the_dirty_checkout_blocks(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("save-warning");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(WORKFLOW));
    let handle = open_template(cx, &repo, WORKFLOW);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let mut graph = graph_of(&handle, cx);
    graph.steps[0].produces = Some("plan.md".to_owned());
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.set_graph_for_probe(graph, cx);
                screen.set_live_runs_for_probe(
                    vec![
                        "Fix login (Paused)".to_owned(),
                        "Ship docs (Waiting on you)".to_owned(),
                    ],
                    cx,
                );
            });
        })
        .expect("the window is open");
    settle(cx);
    click(cx, "flow-workflow-page-save");
    pump_until(cx, "the save warning to name the live runs", |cx| {
        handle
            .read_with(cx, |host, cx| {
                host.0.read(cx).save_warning_for_probe().map(str::to_owned)
            })
            .expect("the window is open")
            .is_some()
    });
    let warning = handle
        .read_with(cx, |host, cx| {
            host.0.read(cx).save_warning_for_probe().map(str::to_owned)
        })
        .expect("the window is open")
        .expect("the clean-tree warning");
    assert!(
        warning.contains("Fix login (Paused)") && warning.contains("Ship docs (Waiting on you)"),
        "the warning names the live runs: {warning}"
    );
    assert!(
        warning.contains("Start and Resume"),
        "the warning states the clean-tree consequence: {warning}"
    );
    assert!(cx.debug_bounds("flow-workflow-warning").is_some());
    assert!(
        cx.debug_bounds("flow-workflow-status").is_some(),
        "the save still reports the revision it appended"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// A save refuses when another writer has moved the file to a newer revision,
/// surfaces the refusal, and leaves the external edit untouched.
#[gpui_kit::gpui::test]
fn a_workflow_save_refuses_an_external_edit(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("save-external");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(WORKFLOW));
    let path = warp_flow_core::layout::workflow_file(&repo);

    let handle = open_template(cx, &repo, WORKFLOW);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // Another writer appends a revision to the template while this screen
    // holds the revision it loaded.
    let mut external = Workflow::read(&path).expect("the template reads");
    external.steps[0].produces = Some("external.md".to_owned());
    let external_saved = external.save(&path).expect("the external save");
    assert_eq!(external_saved.revision, 5);

    // The editor edits its own loaded copy and saves: the save is refused.
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                let mut graph = screen.graph_for_probe().cloned().expect("the template");
                graph.steps[1].per_task = false;
                screen.set_graph_for_probe(graph, cx);
                screen.save_for_probe(cx);
            });
        })
        .expect("the window is open");
    settle(cx);

    let error = handle
        .read_with(cx, |host, cx| {
            host.0.read(cx).error_for_probe().map(str::to_owned)
        })
        .expect("the window is open")
        .expect("the refusal reaches the error line");
    assert!(
        error.contains("the file changed on disk; reload"),
        "the refusal says what to do: {error}"
    );
    assert!(
        cx.debug_bounds("flow-workflow-error").is_some(),
        "the refusal is drawn"
    );
    let on_disk = Workflow::read(&path).expect("the template still reads");
    assert_eq!(
        on_disk, external_saved,
        "the refused save leaves the external edit and its revision untouched"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// A second Save while the first write is in flight is ignored: only one
/// revision lands and it carries the first graph.
#[gpui_kit::gpui::test]
fn a_second_save_while_one_is_in_flight_is_ignored(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("save-in-flight");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(WORKFLOW));
    let path = warp_flow_core::layout::workflow_file(&repo);

    let handle = open_template(cx, &repo, WORKFLOW);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // Two saves are started inside one update, before the in-flight one can
    // finish: the second press must not start a second write.
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                let mut first = screen.graph_for_probe().cloned().expect("the template");
                first.steps[0].produces = Some("first.md".to_owned());
                screen.set_graph_for_probe(first, cx);
                screen.save_for_probe(cx);
                let mut second = screen
                    .graph_for_probe()
                    .cloned()
                    .expect("the working graph");
                second.steps[0].produces = Some("second.md".to_owned());
                screen.set_graph_for_probe(second, cx);
                screen.save_for_probe(cx);
            });
        })
        .expect("the window is open");
    settle(cx);

    let on_disk = Workflow::read(&path).expect("the template reads");
    assert_eq!(on_disk.revision, 5, "exactly one revision was written");
    assert_eq!(
        on_disk.steps[0].produces.as_deref(),
        Some("first.md"),
        "the second press was ignored while the first save was in flight"
    );
    let error = handle
        .read_with(cx, |host, cx| {
            host.0.read(cx).error_for_probe().map(str::to_owned)
        })
        .expect("the window is open");
    assert_eq!(error, None, "the ignored press did not fail a save");

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn a_run_with_no_workflow_starts_from_the_shipped_shape(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("empty");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, issue) = seed_repo(&home, None);
    let run = screen_run(&repo);

    let handle = open(cx, run);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let graph = handle
        .read_with(cx, |host, cx| host.0.read(cx).graph_for_probe().cloned())
        .expect("the window is open")
        .expect("a graph is offered");
    assert_default_pipeline(&graph);
    assert!(!warp_flow_core::layout::pinned_workflow(&issue).is_file());

    // saving with no file creates it
    click(cx, "flow-workflow-add");
    click(cx, "flow-workflow-save");
    let on_disk = Workflow::read(warp_flow_core::layout::pinned_workflow(&issue))
        .expect("the editor created the file");
    assert_eq!(
        on_disk.steps.len(),
        16,
        "the default document, plus the step the editor added"
    );
    assert_eq!(on_disk.revision, 2, "a fresh graph starts at revision 1");
    on_disk
        .validate()
        .expect("the written default is a valid graph");

    let _ = std::fs::remove_dir_all(&home);
}

/// A repository with no `.flow/workflow.toml` opens `Repos › Workflow` on the
/// same 15-step default document: the profile the new-run path offers is the
/// one the editor shows a fresh repository.
#[gpui_kit::gpui::test]
fn a_fresh_repository_template_starts_from_the_shipped_pipeline(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("fresh-template");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, None);

    let handle = open_repository(cx, &repo);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let graph = graph_of(&handle, cx);
    assert_default_pipeline(&graph);
    assert_eq!(graph.steps.len(), 15);
    assert!(
        cx.debug_bounds("flow-workflow-dirty").is_some(),
        "the default shape is offered unsaved until the first Save"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// The repository's template is the editor's file: `Repos › Workflow` writes
/// `<repo>/.flow/workflow.toml`, appends a revision, and never touches an issue
/// folder's copy.
#[gpui_kit::gpui::test]
fn the_repository_template_is_what_the_repos_tab_edits(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("template");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    // the issue folder carries no copy: the template is the repository's own
    let (repo, issue) = seed_repo(&home, Some(WORKFLOW));
    std::fs::remove_file(warp_flow_core::layout::pinned_workflow(&issue))
        .expect("the issue copy is gone");
    std::fs::write(warp_flow_core::layout::workflow_file(&repo), WORKFLOW)
        .expect("the repository template");

    let handle = cx.open_window(size(px(1200.), px(860.)), |_window, cx| {
        let screen = cx.new(WorkflowScreen::new);
        screen.update(cx, |screen, cx| {
            screen.show_repository(repo.clone(), cx);
        });
        ScreenHost(screen)
    });
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // the repository's revision is what the tab loaded
    let graph = handle
        .read_with(cx, |host, cx| host.0.read(cx).graph_for_probe().cloned())
        .expect("the window is open")
        .expect("the template loaded");
    assert_eq!(graph.revision, 4);
    assert!(cx.debug_bounds("flow-workflow-inspector").is_some());

    // the template's own steps are the list's rows: the screen that edits a
    // repository's workflow must show that workflow, not an empty list
    for index in 0..graph.steps.len() {
        assert!(
            cx.debug_bounds(selector(&format!("flow-workflow-step-{index}")))
                .is_some(),
            "step {index} is a row in the list"
        );
    }
    // and the rows are the template's own: analyze → code → check is a plain
    // chain, so the tree is drawn flat — a link is not a branch
    let root = indent_of(cx, 0);
    let child = indent_of(cx, 1);
    assert!(
        (child - root).abs() < 0.5,
        "a chain is flat, so code sits at analyze's level: {root} vs {child}"
    );

    // an edit, then a save: a save appends a revision to the repository's file,
    // not to an issue copy
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                let mut graph = screen.graph_for_probe().cloned().expect("the template");
                // a real edit: one step stops running once per task
                graph.steps[1].per_task = false;
                screen.set_graph_for_probe(graph, cx);
                screen.save_for_probe(cx);
            });
        })
        .expect("the window is open");
    settle(cx);
    let saved =
        Workflow::read(warp_flow_core::layout::workflow_file(&repo)).expect("the template reads");
    assert_eq!(saved.revision, 5, "a save appends one revision");
    assert!(
        !warp_flow_core::layout::pinned_workflow(&issue).exists(),
        "the editor never writes an issue folder"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// A repository configured by a subfolder edits the checkout's one template at
/// `<git-root>/.flow/workflow.toml`, and a run prepared from that repository
/// reads what the editor saved.
#[gpui_kit::gpui::test]
fn the_repository_template_is_edited_at_the_git_root_for_a_subfolder(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("subfolder-template");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let root = home.join("repo");
    let configured = root.join("packages/app");
    let issue = root.join(".scratch/demo");
    std::fs::create_dir_all(issue.join("issues")).expect("issue folder");
    std::fs::write(
        issue.join("spec.md"),
        "---\nstatus: ready-for-agent\n---\n\n# A nested repository\n",
    )
    .expect("spec.md");
    std::fs::create_dir_all(&configured).expect("configured subfolder");
    std::fs::create_dir_all(warp_flow_core::layout::dir(&root)).expect("the root .flow folder");
    let root_template = warp_flow_core::layout::workflow_file(&root);
    std::fs::write(&root_template, WORKFLOW).expect("the root template");
    // A second template under the configured folder must neither be read nor
    // written: the checkout's template is the root's one.
    std::fs::create_dir_all(warp_flow_core::layout::dir(&configured))
        .expect("the subfolder .flow folder");
    let decoy = WORKFLOW.replace("revision = 4", "revision = 9");
    let decoy_path = warp_flow_core::layout::workflow_file(&configured);
    std::fs::write(&decoy_path, &decoy).expect("the subfolder decoy");
    for args in [
        vec!["init", "--initial-branch=main", "--quiet"],
        vec!["config", "user.email", "probe@example.com"],
        vec!["config", "user.name", "Probe"],
        vec!["config", "commit.gpgsign", "false"],
        vec!["add", "-A"],
        vec!["commit", "--quiet", "-m", "seed"],
    ] {
        let status = std::process::Command::new("git")
            .args(&args)
            .current_dir(&root)
            .env("GIT_TERMINAL_PROMPT", "0")
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?} failed");
    }

    let handle = open_repository(cx, &configured);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let graph = graph_of(&handle, cx);
    assert_eq!(
        graph.revision, 4,
        "the editor loaded the git root's template, not the subfolder's"
    );

    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                let mut graph = screen.graph_for_probe().cloned().expect("the template");
                graph.steps[0].produces = Some("root-template.md".to_owned());
                screen.set_graph_for_probe(graph, cx);
                screen.save_for_probe(cx);
            });
        })
        .expect("the window is open");
    settle(cx);

    let saved = Workflow::read(&root_template).expect("the root template reads");
    assert_eq!(saved.revision, 5, "the save appended to the root template");
    assert_eq!(saved.steps[0].produces.as_deref(), Some("root-template.md"));
    assert_eq!(
        std::fs::read_to_string(&decoy_path).expect("the decoy is untouched"),
        decoy,
        "the subfolder's own .flow/workflow.toml was never written"
    );

    // The graph a run prepared from the configured repository reads is the one
    // the editor saved at the root.
    let prepared = warp_flow_core::prepare(&issue).expect("the run prepares");
    assert_eq!(prepared.workflow_path, root_template);
    assert_eq!(prepared.workflow.revision, 5);
    assert_eq!(
        prepared.workflow.steps[0].produces.as_deref(),
        Some("root-template.md")
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// The editor builds a graph: a step at the front waits for nothing, one at the
/// end waits for the current leaves, and a disabled step stays in the file.
#[gpui_kit::gpui::test]
fn the_editor_adds_at_both_ends_and_disables_a_step(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("graph");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(WORKFLOW));
    std::fs::write(warp_flow_core::layout::workflow_file(&repo), WORKFLOW)
        .expect("the repository template");

    let handle = cx.open_window(size(px(1200.), px(860.)), |_window, cx| {
        let screen = cx.new(WorkflowScreen::new);
        screen.update(cx, |screen, cx| {
            screen.show_repository(repo.clone(), cx);
        });
        ScreenHost(screen)
    });
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // a step at the front waits for nothing
    handle
        .update(cx, |host, _, cx| {
            host.0
                .update(cx, |screen, cx| screen.add_step_for_probe("front", cx));
        })
        .expect("the window is open");
    let graph = handle
        .read_with(cx, |host, cx| host.0.read(cx).graph_for_probe().cloned())
        .expect("the window is open")
        .expect("a graph");
    assert_eq!(graph.steps[0].id, "step-4", "the new step is first");
    assert_eq!(
        graph.steps[0].depends_on,
        Some(Vec::new()),
        "a step at the front waits for nothing, and says so"
    );

    // a step at the end waits for the current leaves
    handle
        .update(cx, |host, _, cx| {
            host.0
                .update(cx, |screen, cx| screen.add_step_for_probe("end", cx));
        })
        .expect("the window is open");
    let graph = handle
        .read_with(cx, |host, cx| host.0.read(cx).graph_for_probe().cloned())
        .expect("the window is open")
        .expect("a graph");
    let last = graph.steps.last().expect("a last step");
    assert_eq!(last.id, "step-5");
    assert_eq!(
        last.depends_on, None,
        "a step at the end names nothing, so it waits for every step above it"
    );

    // disabling a step keeps it in the graph and marks it off
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.select_for_probe(1, cx);
                screen.toggle_enabled_for_probe(cx);
            });
        })
        .expect("the window is open");
    let graph = handle
        .read_with(cx, |host, cx| host.0.read(cx).graph_for_probe().cloned())
        .expect("the window is open")
        .expect("a graph");
    assert!(!graph.steps[1].enabled, "the step is off");
    assert_eq!(graph.steps.len(), 5, "and still in the graph");

    let _ = std::fs::remove_dir_all(&home);
}

/// A zero-step file is a valid empty menu, not a crash: the editor draws it
/// and offers only the two end links until there is a step to insert after.
/// Adding at the start writes a graph the engine accepts.
#[gpui_kit::gpui::test]
fn a_zero_step_template_loads_and_adds_at_the_start(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("zero-front");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, None);

    let handle = open_template(cx, &repo, ZERO_STEPS);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let graph = graph_of(&handle, cx);
    assert!(
        graph.steps.is_empty(),
        "the zero-step file loaded as written"
    );
    assert!(
        cx.debug_bounds("flow-workflow-unreadable").is_none(),
        "a zero-step file parsed, so it is not the unreadable state"
    );
    assert!(
        cx.debug_bounds("flow-workflow-add-front").is_some(),
        "the start link is offered"
    );
    assert!(
        cx.debug_bounds("flow-workflow-add-end").is_some(),
        "the end link is offered"
    );
    assert!(
        cx.debug_bounds("flow-workflow-add").is_none(),
        "there is no selected step to add After"
    );

    click(cx, "flow-workflow-add-front");
    let graph = graph_of(&handle, cx);
    assert_eq!(graph.steps.len(), 1, "the empty graph took one step");
    assert_eq!(graph.steps[0].id, "step-1");
    assert_eq!(
        graph.steps[0].depends_on,
        Some(Vec::new()),
        "a step at the start is an explicit root"
    );
    click(cx, "flow-workflow-save");
    let on_disk = Workflow::read(warp_flow_core::layout::workflow_file(&repo))
        .expect("the editor wrote the graph");
    assert_eq!(on_disk.steps.len(), 1);
    assert_eq!(
        on_disk.steps[0].depends_on,
        Some(Vec::new()),
        "the root state round-trips through the file"
    );
    assert_eq!(on_disk.revision, 2, "a save appends a revision");
    on_disk.validate().expect("the saved graph is valid");

    let _ = std::fs::remove_dir_all(&home);
}

/// The same empty menu, adding at the end: the step names nothing and reads
/// downwards, and the saved file is a graph the engine accepts.
#[gpui_kit::gpui::test]
fn a_zero_step_template_loads_and_adds_at_the_end(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("zero-end");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, None);

    let handle = open_template(cx, &repo, ZERO_STEPS);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let graph = graph_of(&handle, cx);
    assert!(graph.steps.is_empty());
    assert!(
        cx.debug_bounds("flow-workflow-add").is_none(),
        "there is no selected step to add After"
    );

    click(cx, "flow-workflow-add-end");
    let graph = graph_of(&handle, cx);
    assert_eq!(graph.steps.len(), 1, "the empty graph took one step");
    assert_eq!(graph.steps[0].id, "step-1");
    assert_eq!(
        graph.steps[0].depends_on, None,
        "a step at the end names nothing, so it waits for every step above it"
    );
    click(cx, "flow-workflow-save");
    let on_disk = Workflow::read(warp_flow_core::layout::workflow_file(&repo))
        .expect("the editor wrote the graph");
    assert_eq!(on_disk.steps.len(), 1);
    assert_eq!(on_disk.steps[0].depends_on, None);
    on_disk.validate().expect("the saved graph is valid");

    let _ = std::fs::remove_dir_all(&home);
}

/// With no selected step the head hides "After"; a direct call still cannot
/// index past the empty list and inserts at the end instead. Once a step
/// exists, "After" is offered again and behaves as it did.
#[gpui_kit::gpui::test]
fn adding_after_an_empty_graph_inserts_at_the_end(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("zero-after");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, None);

    let handle = open_template(cx, &repo, ZERO_STEPS);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    assert!(graph_of(&handle, cx).steps.is_empty());
    assert!(
        cx.debug_bounds("flow-workflow-add").is_none(),
        "there is no selected step to add After"
    );

    // The direct hook is the path the link would take; with an empty graph it
    // must insert at the end rather than index past the empty list.
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.add_step_for_probe("after", cx);
            });
        })
        .expect("the window is open");
    settle(cx);
    let graph = graph_of(&handle, cx);
    assert_eq!(graph.steps.len(), 1, "the empty graph took one step");
    assert_eq!(graph.steps[0].id, "step-1");
    assert_eq!(
        graph.steps[0].depends_on, None,
        "with no selection, After falls back to the end"
    );
    assert!(
        cx.debug_bounds("flow-workflow-add").is_some(),
        "After is offered once there is a selected step"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// A step's dependencies are chips picked from the graph, not a typed list: a
/// mistyped id is a graph the engine refuses, and the fix is a name a person
/// cannot see.
#[gpui_kit::gpui::test]
fn dependencies_are_chips_picked_from_the_graph(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("chips");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(WORKFLOW));
    std::fs::write(warp_flow_core::layout::workflow_file(&repo), WORKFLOW)
        .expect("the repository template");

    let handle = cx.open_window(size(px(1200.), px(860.)), |_window, cx| {
        let screen = cx.new(WorkflowScreen::new);
        screen.update(cx, |screen, cx| {
            screen.show_repository(repo.clone(), cx);
        });
        ScreenHost(screen)
    });
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // the chips are there, one per other step, and never the step itself
    assert!(cx.debug_bounds("flow-step-depends").is_some());
    assert!(
        cx.debug_bounds("flow-step-depends-code").is_some(),
        "another step is a chip"
    );
    assert!(
        cx.debug_bounds("flow-step-depends-check").is_some(),
        "a gate step is a chip too"
    );
    assert!(
        cx.debug_bounds("flow-step-depends-analyze").is_none(),
        "a step is not its own dependency, because it is the selected one"
    );

    // pressing `check` on `analyze` makes analyze wait for it
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.select_for_probe(0, cx);
            });
        })
        .expect("the window is open");
    settle(cx);
    click(cx, "flow-step-depends-check");
    let graph = handle
        .read_with(cx, |host, cx| host.0.read(cx).graph_for_probe().cloned())
        .expect("the window is open")
        .expect("a graph");
    assert!(
        graph.steps[0]
            .named_dependencies()
            .contains(&"check".to_owned()),
        "pressing a chip adds the dependency: {:?}",
        graph.steps[0].depends_on
    );

    // pressing it again takes it away
    click(cx, "flow-step-depends-check");
    let graph = handle
        .read_with(cx, |host, cx| host.0.read(cx).graph_for_probe().cloned())
        .expect("the window is open")
        .expect("a graph");
    assert!(
        !graph.steps[0]
            .named_dependencies()
            .contains(&"check".to_owned()),
        "pressing it again removes it: {:?}",
        graph.steps[0].depends_on
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// A step's back-edges are edited on the step: pressing a target adds an edge,
/// the trigger chips pick what sends the work back, the budget chips pick how
/// many rounds, and the cross takes the edge away. A merge — which either lands
/// or fails — offers no target at all.
#[gpui_kit::gpui::test]
fn an_edge_is_edited_on_the_step(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("edge-edit");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, None);

    let handle = open_template(cx, &repo, SIBLINGS);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // The step has no loop yet: every other step is offered as a target.
    select(&handle, cx, 2);
    assert!(cx.debug_bounds("flow-step-edges").is_some());
    assert!(cx.debug_bounds("flow-step-edge-add-first").is_some());

    // Pressing a target adds the edge with the natural trigger for the kind.
    click(cx, "flow-step-edge-add-first");
    let graph = graph_of(&handle, cx);
    assert_eq!(graph.steps[2].edges.len(), 1);
    assert_eq!(graph.steps[2].edges[0].to, "first");
    assert_eq!(
        graph.steps[2].edges[0].when,
        warp_flow_core::graph::Trigger::VerdictChanges,
        "a harness step loops back on a changes verdict"
    );
    assert!(
        cx.debug_bounds("flow-workflow-dirty").is_some(),
        "editing an edge is an unsaved change"
    );
    let meta = meta_of(&handle, cx, 2);
    assert!(meta.contains("returns to first"), "{meta}");

    // The budget belongs to the edge.
    click(cx, "flow-step-edge-0-max-3");
    let graph = graph_of(&handle, cx);
    assert_eq!(graph.steps[2].edges[0].budget(), 3);

    // Removing it takes the whole edge away.
    click(cx, "flow-step-edge-0-remove");
    let graph = graph_of(&handle, cx);
    assert!(graph.steps[2].edges.is_empty(), "the edge is removed");
    let meta = meta_of(&handle, cx, 2);
    assert!(!meta.contains("returns to"), "{meta}");

    // A merge either lands or fails, so it offers nothing to press.
    reveal_up(cx, "flow-step-kind-merge");
    click(cx, "flow-step-kind-merge");
    assert!(cx.debug_bounds("flow-step-edges").is_some());
    assert!(
        cx.debug_bounds("flow-step-edge-add-first").is_none(),
        "a merge offers no target"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// An edge's exhaustion policy is editable beside its trigger and budget:
/// new edges stay at the default block, choosing continue writes the field,
/// and the choice round-trips through save and reload.
#[gpui_kit::gpui::test]
fn an_edge_chooses_block_or_continue_when_exhausted(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("edge-exhausted");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, None);
    let path = warp_flow_core::layout::workflow_file(&repo);

    let handle = open_template(cx, &repo, WORKFLOW);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    select(&handle, cx, 2);
    click(cx, "flow-step-edge-add-code");
    let graph = graph_of(&handle, cx);
    assert_eq!(graph.steps[2].edges.len(), 1);
    assert_eq!(graph.steps[2].edges[0].to, "code");
    assert_eq!(
        graph.steps[2].edges[0].on_exhausted, None,
        "a new edge keeps the default block with no field written"
    );
    assert_eq!(graph.steps[2].edges[0].exhausted(), OnExhausted::Block);
    assert!(
        cx.debug_bounds("flow-step-edge-0-on-exhausted-block")
            .is_some(),
        "the edge row offers block"
    );
    assert!(
        cx.debug_bounds("flow-step-edge-0-on-exhausted-continue")
            .is_some(),
        "the edge row offers continue"
    );

    click(cx, "flow-step-edge-0-on-exhausted-continue");
    let graph = graph_of(&handle, cx);
    assert_eq!(
        graph.steps[2].edges[0].on_exhausted,
        Some(OnExhausted::Continue)
    );
    assert_eq!(graph.steps[2].edges[0].exhausted(), OnExhausted::Continue);

    // Choosing block again writes the default as None.
    click(cx, "flow-step-edge-0-on-exhausted-block");
    let graph = graph_of(&handle, cx);
    assert_eq!(graph.steps[2].edges[0].on_exhausted, None);

    // Existing edge editing still works beside the new control.
    click(cx, "flow-step-edge-0-on-exhausted-continue");
    click(cx, "flow-step-edge-0-max-2");
    let graph = graph_of(&handle, cx);
    assert_eq!(graph.steps[2].edges[0].to, "code");
    assert_eq!(
        graph.steps[2].edges[0].when,
        warp_flow_core::graph::Trigger::GateFailed
    );
    assert_eq!(graph.steps[2].edges[0].max, Some(2));
    assert_eq!(
        graph.steps[2].edges[0].on_exhausted,
        Some(OnExhausted::Continue)
    );

    click(cx, "flow-workflow-save");
    let saved = Workflow::read(&path).expect("the saved template reads");
    assert_eq!(
        saved.steps[2].edges[0].on_exhausted,
        Some(OnExhausted::Continue),
        "continue survives a save"
    );
    assert_eq!(saved.steps[2].edges[0].max, Some(2));
    saved.validate().expect("the saved graph validates");

    // Reloading the template reads the same choice back.
    let reloaded = open_repository(cx, &repo);
    let cx = VisualTestContext::from_window(reloaded.into(), cx).into_mut();
    settle(cx);
    let graph = graph_of(&reloaded, cx);
    assert_eq!(
        graph.steps[2].edges[0].on_exhausted,
        Some(OnExhausted::Continue),
        "continue survives a reload"
    );
    assert_eq!(graph.steps[2].edges[0].to, "code");
    assert_eq!(
        graph.steps[2].edges[0].when,
        warp_flow_core::graph::Trigger::GateFailed
    );
    assert_eq!(graph.steps[2].edges[0].max, Some(2));

    let _ = std::fs::remove_dir_all(&home);
}

/// A merge names the step that resolves its conflict (ADR-0020), and a cleanup
/// is the engine's own housekeeping (ADR-0021): the form shows the conflict
/// field on the merge and nowhere else, typing it writes the graph and the
/// file, and switching a step to cleanup takes its fields with the kind.
#[gpui_kit::gpui::test]
fn a_merge_names_its_conflict_step_and_a_cleanup_carries_nothing(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("conflict-cleanup");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(CONFLICT));

    let handle = open_template(cx, &repo, CONFLICT);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // Only a merge shows the field: the resolver step is a harness step and
    // has no conflict of its own to name.
    select(&handle, cx, 0);
    assert!(
        cx.debug_bounds("flow-field-on-conflict").is_some(),
        "the merge form names the step that resolves its conflict"
    );
    select(&handle, cx, 1);
    assert!(
        cx.debug_bounds("flow-field-on-conflict").is_none(),
        "a harness step has no conflict step to name"
    );

    // Typing the name writes the graph and the file: it is the merge's field,
    // not a note beside it.
    select(&handle, cx, 0);
    set_field(cx, "flow-field-on-conflict", "resolver");
    assert_eq!(
        graph_of(&handle, cx).steps[0].on_conflict.as_deref(),
        Some("resolver")
    );
    assert!(
        cx.debug_bounds("flow-workflow-dirty").is_some(),
        "naming the conflict step is an unsaved change"
    );
    click(cx, "flow-workflow-save");
    let saved = Workflow::read(warp_flow_core::layout::workflow_file(&repo))
        .expect("the template was written");
    assert_eq!(
        saved.steps[0].on_conflict.as_deref(),
        Some("resolver"),
        "the field round-trips through the file"
    );

    // The kind chooser offers cleanup, and a cleanup step carries nothing for
    // a session or a command: the engine does the housekeeping itself.
    select(&handle, cx, 1);
    assert!(
        cx.debug_bounds("flow-step-kind-cleanup").is_some(),
        "the chooser offers the cleanup kind"
    );
    click(cx, "flow-step-kind-cleanup");
    let graph = graph_of(&handle, cx);
    assert_eq!(graph.steps[1].kind, StepKind::Cleanup);
    assert!(
        !graph.steps[1].per_task,
        "a run cleans up once, not per task"
    );
    for (field, carried) in [
        ("command", graph.steps[1].command.is_some()),
        ("skill", graph.steps[1].skill.is_some()),
        ("harness", graph.steps[1].harness.is_some()),
        ("model", graph.steps[1].model.is_some()),
        ("effort", graph.steps[1].effort.is_some()),
        ("mode", graph.steps[1].mode.is_some()),
        ("push", graph.steps[1].push),
        ("produces", graph.steps[1].produces.is_some()),
        ("edges", !graph.steps[1].edges.is_empty()),
        ("on_conflict", graph.steps[1].on_conflict.is_some()),
    ] {
        assert!(!carried, "a cleanup step carries no {field}");
    }

    // A merge's own policy and conflict step go with its kind too.
    select(&handle, cx, 0);
    click(cx, "flow-step-kind-cleanup");
    let graph = graph_of(&handle, cx);
    assert_eq!(graph.steps[0].kind, StepKind::Cleanup);
    assert!(!graph.steps[0].per_task);
    assert_eq!(graph.steps[0].mode, None, "a merge policy is the merge's");
    assert!(!graph.steps[0].push);
    assert_eq!(graph.steps[0].on_conflict, None);
    assert!(
        cx.debug_bounds("flow-field-on-conflict").is_none(),
        "the form stops offering the merge's field"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// A merge step picks `local` or `pr` mode in the form, and `mode = "pr"`
/// beside `push = true` is refused live, naming both fields (ADR-0035).
#[gpui_kit::gpui::test]
fn a_merge_mode_is_local_or_pr_and_pr_refuses_push(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("merge-mode");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(CONFLICT));

    let handle = open_template(cx, &repo, CONFLICT);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    select(&handle, cx, 0);
    assert!(cx.debug_bounds("flow-step-mode").is_some());
    assert!(cx.debug_bounds("flow-step-mode-local").is_some());
    assert!(cx.debug_bounds("flow-step-mode-pr").is_some());
    assert!(cx.debug_bounds("flow-step-push").is_some());
    assert_eq!(
        graph_of(&handle, cx).steps[0].mode.as_deref(),
        Some("local")
    );

    // Pull request mode is selectable.
    click(cx, "flow-step-mode-pr");
    let graph = graph_of(&handle, cx);
    assert_eq!(graph.steps[0].mode.as_deref(), Some("pr"));
    assert!(
        validation_of(&handle, cx)
            .iter()
            .all(|(step, field, ..)| !(step.as_deref() == Some("merge") && *field == Some("mode"))),
        "pr without push is valid"
    );

    // Turning push on beside pr mode is a live finding naming both fields.
    click(cx, "switch-Push");
    let graph = graph_of(&handle, cx);
    assert!(graph.steps[0].push);
    let issues = validation_of(&handle, cx);
    let conflict = issues
        .iter()
        .find(|(step, field, ..)| step.as_deref() == Some("merge") && *field == Some("mode"))
        .unwrap_or_else(|| panic!("the pr + push conflict is a finding: {issues:?}"));
    assert!(conflict.2, "the conflict blocks Save");
    assert!(
        conflict.3.contains("mode") && conflict.3.contains("push"),
        "the finding names both fields: {}",
        conflict.3
    );
    assert!(
        conflict.4.contains("push") && conflict.4.contains("mode"),
        "the fix hint names both fields: {}",
        conflict.4
    );

    // Save refuses the combination.
    click(cx, "flow-workflow-page-save");
    let error = handle
        .read_with(cx, |host, cx| {
            host.0.read(cx).error_for_probe().map(str::to_owned)
        })
        .expect("the window is open")
        .expect("Save is refused");
    assert!(
        error.contains("mode") && error.contains("push"),
        "the Save refusal names both fields: {error}"
    );

    // Turning push off saves `mode = "pr"` to the file.
    click(cx, "switch-Push");
    assert!(!graph_of(&handle, cx).steps[0].push);
    click(cx, "flow-workflow-save");
    let saved = template_of(&repo);
    assert_eq!(saved.steps[0].mode.as_deref(), Some("pr"));
    assert!(!saved.steps[0].push);
    saved.validate().expect("the saved pr merge validates");

    let _ = std::fs::remove_dir_all(&home);
}

/// A merge's mode is execution-affecting when it changes to or from `pr`;
/// writing the default `local` explicitly is not an execution change.
#[gpui_kit::gpui::test]
fn merge_mode_diffs_on_the_execution_side(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("merge-diff");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(CONFLICT));
    let handle = open_template(cx, &repo, CONFLICT);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // Omitted mode means local, so clearing the explicit `local` is no change.
    let mut working = graph_of(&handle, cx);
    working.steps[0].mode = None;
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.set_graph_for_probe(working.clone(), cx)
            });
        })
        .expect("the window is open");
    settle(cx);
    let (execution, _metadata) = handle
        .read_with(cx, |host, cx| host.0.read(cx).revision_diff_for_probe(2))
        .expect("the window is open")
        .expect("revision 2 is in the card");
    assert!(
        !execution
            .iter()
            .any(|line| line.contains("`merge`") && line.contains("`mode`")),
        "omitted mode equals local: {execution:?}"
    );

    // Switching to pr mode is execution-affecting.
    working.steps[0].mode = Some("pr".to_owned());
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.set_graph_for_probe(working.clone(), cx)
            });
        })
        .expect("the window is open");
    settle(cx);
    let (execution, metadata) = handle
        .read_with(cx, |host, cx| host.0.read(cx).revision_diff_for_probe(2))
        .expect("the window is open")
        .expect("revision 2 is in the card");
    let mode_line = execution
        .iter()
        .find(|line| line.contains("`merge`") && line.contains("`mode`"))
        .unwrap_or_else(|| panic!("mode is execution-affecting: {execution:?}"));
    assert!(
        mode_line.contains("`local`") && mode_line.contains("`pr`"),
        "{mode_line}"
    );
    assert!(
        metadata.is_empty(),
        "mode never lands on the metadata side: {metadata:?}"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// A gate step's folder and timeout are editable; the run-at-once row is gone
/// from step settings and the MCP switch belongs to harness steps only.
#[gpui_kit::gpui::test]
fn a_gate_step_edits_its_folder_and_timeout(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("gate-fields");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(WORKFLOW));
    std::fs::write(warp_flow_core::layout::workflow_file(&repo), WORKFLOW)
        .expect("the repository template");

    let handle = cx.open_window(size(px(1200.), px(900.)), |_window, cx| {
        let screen = cx.new(WorkflowScreen::new);
        screen.update(cx, |screen, cx| {
            screen.show_repository(repo.clone(), cx);
        });
        ScreenHost(screen)
    });
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // select the gate step (the fixture's third) and type its folder and timeout
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.select_for_probe(2, cx);
            });
        })
        .expect("the window is open");
    settle(cx);
    set_field(cx, "flow-field-cwd", "src");
    set_field(cx, "flow-field-timeout", "45");
    let graph = handle
        .read_with(cx, |host, cx| host.0.read(cx).graph_for_probe().cloned())
        .expect("the window is open")
        .expect("a graph");
    assert_eq!(graph.steps[2].cwd.as_deref(), Some("src"));
    assert_eq!(graph.steps[2].timeout_secs, Some(45));

    // The run-at-once row is removed from step settings, and a gate step has
    // no MCP switch of its own.
    assert!(cx.debug_bounds("flow-workflow-parallel").is_none());
    assert!(cx.debug_bounds("flow-step-disable-mcp").is_none());

    // A harness step has the Disable MCP switch, and toggling it sets and
    // serializes `disable_mcp`.
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.select_for_probe(0, cx);
            });
        })
        .expect("the window is open");
    settle(cx);
    assert!(cx.debug_bounds("flow-step-disable-mcp").is_some());
    click(cx, "switch-Disable MCP");
    let graph = handle
        .read_with(cx, |host, cx| host.0.read(cx).graph_for_probe().cloned())
        .expect("the window is open")
        .expect("a graph");
    assert!(
        graph.steps[0].disable_mcp,
        "the switch turns disable_mcp on"
    );
    let toml = graph.to_toml().expect("the graph serializes");
    assert!(
        toml.contains("disable_mcp = true"),
        "serialized TOML carries disable_mcp: {toml}"
    );
    click(cx, "switch-Disable MCP");
    let graph = handle
        .read_with(cx, |host, cx| host.0.read(cx).graph_for_probe().cloned())
        .expect("the window is open")
        .expect("a graph");
    assert!(
        !graph.steps[0].disable_mcp,
        "clicking again turns disable_mcp off"
    );
    let toml = graph.to_toml().expect("the graph serializes");
    assert!(
        !toml.contains("disable_mcp"),
        "an omitted disable_mcp keeps TOML compact: {toml}"
    );

    // Switching kind away from harness clears disable_mcp so the hidden switch
    // never strands Save behind a non-harness-disable-mcp error.
    click(cx, "switch-Disable MCP");
    click(cx, "flow-step-kind-gate");
    let graph = handle
        .read_with(cx, |host, cx| host.0.read(cx).graph_for_probe().cloned())
        .expect("window open")
        .expect("graph");
    assert!(
        !graph.steps[0].disable_mcp,
        "leaving harness clears disable_mcp"
    );
    let blocking_mcp = handle
        .read_with(cx, |host, cx| host.0.read(cx).validation_for_probe())
        .expect("window open")
        .into_iter()
        .any(|(_, _, blocking, message, _)| blocking && message.contains("disable_mcp"));
    assert!(
        !blocking_mcp,
        "no blocking disable_mcp finding after kind switch"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// A file that will not parse is left alone: the editor refuses to offer the
/// default document over it, because Save would replace the graph a person
/// wrote with the all-off menu.
#[gpui_kit::gpui::test]
fn a_broken_template_is_not_overwritten(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("broken");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(WORKFLOW));
    let path = warp_flow_core::layout::workflow_file(&repo);
    let broken = "schema = 3\nname = \"implement\"\nrevision = 4\n\n[[step]]\nid = \"a\"\n\
                  kind = \"nonsense\"\n";
    std::fs::write(&path, broken).expect("a broken template");

    let handle = cx.open_window(size(px(1200.), px(860.)), |_window, cx| {
        let screen = cx.new(WorkflowScreen::new);
        screen.update(cx, |screen, cx| {
            screen.show_repository(repo.clone(), cx);
        });
        ScreenHost(screen)
    });
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // no working graph, so nothing Save could write
    let graph = handle
        .read_with(cx, |host, cx| host.0.read(cx).graph_for_probe().cloned())
        .expect("the window is open");
    assert!(graph.is_none(), "a broken file has no working copy");
    assert!(
        cx.debug_bounds("flow-workflow-unreadable").is_some(),
        "the screen says the file could not be read"
    );
    for link in [
        "flow-workflow-add-front",
        "flow-workflow-add",
        "flow-workflow-add-end",
    ] {
        assert!(
            cx.debug_bounds(link).is_none(),
            "an unparsed file offers no `{link}`: adding would overwrite it"
        );
    }

    // and the file is byte-for-byte what it was
    let after = std::fs::read_to_string(&path).expect("the file is still there");
    assert_eq!(after, broken, "the file was never touched");

    let _ = std::fs::remove_dir_all(&home);
}

/// The arrows reorder siblings only: `↑` trades a step with the previous step
/// under the same parent, `↓` with the next, and a step with no sibling leaves
/// the graph clean and the buttons off.
#[gpui_kit::gpui::test]
fn the_arrows_move_a_step_only_among_its_siblings(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("siblings");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(WORKFLOW));
    std::fs::write(warp_flow_core::layout::workflow_file(&repo), SIBLINGS)
        .expect("the repository template");

    let handle = cx.open_window(size(px(1200.), px(860.)), |_window, cx| {
        let screen = cx.new(WorkflowScreen::new);
        screen.update(cx, |screen, cx| {
            screen.show_repository(repo.clone(), cx);
        });
        ScreenHost(screen)
    });
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // the rows start clean, and the roots keep their declaration order
    assert_eq!(
        step_ids(&handle, cx),
        vec!["first", "second", "left", "right"]
    );
    assert!(cx.debug_bounds("flow-workflow-dirty").is_none());

    // a root with no previous sibling does not move, and leaves the graph clean
    click(cx, "flow-workflow-step-0");
    click(cx, "flow-workflow-up");
    assert_eq!(
        step_ids(&handle, cx),
        vec!["first", "second", "left", "right"]
    );
    assert!(
        cx.debug_bounds("flow-workflow-dirty").is_none(),
        "a root with no previous sibling is not a change"
    );

    // the last root has no next sibling either
    click(cx, "flow-workflow-step-1");
    click(cx, "flow-workflow-down");
    assert_eq!(
        step_ids(&handle, cx),
        vec!["first", "second", "left", "right"]
    );
    assert!(cx.debug_bounds("flow-workflow-dirty").is_none());

    // ↑ on the second root trades it with the first, and the row visibly moves
    // from the bottom of the tree to its top
    let before = cx
        .debug_bounds("flow-workflow-selected-1")
        .expect("the selected row carries its mark")
        .origin
        .y;
    click(cx, "flow-workflow-up");
    assert_eq!(
        step_ids(&handle, cx),
        vec!["second", "first", "left", "right"],
        "the root traded places with its previous sibling"
    );
    assert!(
        cx.debug_bounds("flow-workflow-dirty").is_some(),
        "a move a person can see is a change Save may offer"
    );
    let after = cx
        .debug_bounds("flow-workflow-selected-0")
        .expect("the mark follows the step")
        .origin
        .x;
    assert!(
        f32::from(after) != f32::from(before),
        "the node moved in its row: {before:?} -> {after:?}"
    );

    // ↓ on a child trades it with its next sibling, never with a step in
    // another branch: `left` and `right` are `first`'s children
    click(cx, "flow-workflow-step-2");
    click(cx, "flow-workflow-down");
    assert_eq!(
        step_ids(&handle, cx),
        vec!["second", "first", "right", "left"]
    );

    // ↑ on the first child has no sibling above it, so it moves nowhere
    click(cx, "flow-workflow-step-3");
    click(cx, "flow-workflow-up");
    assert_eq!(
        step_ids(&handle, cx),
        vec!["second", "first", "left", "right"]
    );

    // and it never crosses into the branch above it, which is what the old
    // array swap did
    let order = step_ids(&handle, cx);
    click(cx, "flow-workflow-step-2");
    click(cx, "flow-workflow-up");
    assert_eq!(
        step_ids(&handle, cx),
        order,
        "↑ stays inside the sibling group"
    );

    let _ = std::fs::remove_dir_all(&home);
}

// ---- the catalog selects ---------------------------------------------------

/// The door's catalog as the editor caches it: two harnesses, one model with
/// efforts and one without.
fn seed_catalog() {
    let mut settings = store::Settings::load();
    settings.catalog = vec![
        store::CatalogEntry {
            id: "dsh".to_owned(),
            label: "DeepSeek Harness".to_owned(),
            models: vec![
                store::CatalogModelEntry {
                    key: "deepseek/v4".to_owned(),
                    variants: vec!["low".to_owned(), "high".to_owned()],
                },
                // a model with no efforts of its own
                store::CatalogModelEntry {
                    key: "deepseek/v4-mini".to_owned(),
                    variants: Vec::new(),
                },
            ],
            agents: Vec::new(),
        },
        store::CatalogEntry {
            id: "oc".to_owned(),
            label: "OpenCode".to_owned(),
            models: vec![store::CatalogModelEntry {
                key: "anthropic/x".to_owned(),
                variants: Vec::new(),
            }],
            agents: Vec::new(),
        },
    ];
    settings.save();
}

/// A step that already names a harness the catalog does not publish.
const GHOST: &str = r#"
schema = 3
name = "ghost"
revision = 3

[[step]]
id = "code"
kind = "harness"
skill = "code"
harness = "ghost"
model = "nowhere/model"
"#;

#[gpui_kit::gpui::test]
fn a_step_picks_its_harness_model_and_effort_from_the_catalog(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("select");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    seed_catalog();
    let (repo, _issue) = seed_repo(&home, Some(WORKFLOW));
    let handle = open_template(cx, &repo, WORKFLOW);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    select(&handle, cx, 0);

    // the field is a box, not a text input, and the list starts closed
    assert!(cx.debug_bounds("flow-step-harness").is_some());
    assert!(
        cx.debug_bounds("flow-step-harness-panel").is_none(),
        "the list starts closed"
    );
    assert!(
        cx.debug_bounds("flow-field-harness").is_none(),
        "a harness is picked, never typed: there is no text field"
    );

    // the trigger opens the catalog under itself
    click(cx, "flow-step-harness");
    let open = handle
        .read_with(cx, |host, cx| host.0.read(cx).open_select_for_probe())
        .expect("the window is open");
    assert_eq!(
        open,
        Some("flow-step-harness"),
        "the harness list is the one open"
    );
    let trigger = cx.debug_bounds("flow-step-harness").expect("the trigger");
    let panel = cx
        .debug_bounds("flow-step-harness-panel")
        .expect("the list is open");
    assert!(
        panel.origin.y >= trigger.origin.y + trigger.size.height,
        "the list opens under its trigger"
    );
    assert_eq!(
        panel.origin.x, trigger.origin.x,
        "the list starts at the trigger's edge"
    );
    assert!(cx.debug_bounds("flow-step-harness-dsh").is_some());
    assert!(cx.debug_bounds("flow-step-harness-oc").is_some());

    // a pick writes the graph and closes the list
    click(cx, "flow-step-harness-oc");
    assert!(
        cx.debug_bounds("flow-step-harness-panel").is_none(),
        "a pick closes the list"
    );
    assert_eq!(
        graph_of(&handle, cx).steps[0].harness.as_deref(),
        Some("oc")
    );

    // the model list is what that harness publishes, and nothing else
    click(cx, "flow-step-model");
    assert!(cx.debug_bounds("flow-step-model-anthropic/x").is_some());
    assert!(
        cx.debug_bounds("flow-step-model-deepseek/v4").is_none(),
        "oc does not publish deepseek/v4"
    );
    click(cx, "flow-step-model-anthropic/x");
    assert_eq!(
        graph_of(&handle, cx).steps[0].model.as_deref(),
        Some("anthropic/x")
    );

    // a model without efforts says so instead of offering an empty list
    click(cx, "flow-step-effort");
    assert!(
        cx.debug_bounds("flow-step-effort-note").is_some(),
        "the effort list explains why it is empty"
    );
    assert!(cx.debug_bounds("flow-step-effort-high").is_none());
    click(cx, "flow-step-effort-clear");

    // what the form shows is what the file keeps
    click(cx, "flow-workflow-save");
    let saved = Workflow::read(warp_flow_core::layout::workflow_file(&repo))
        .expect("the template was written");
    assert_eq!(saved.steps[0].harness.as_deref(), Some("oc"));
    assert_eq!(saved.steps[0].model.as_deref(), Some("anthropic/x"));

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn a_harness_step_picks_its_agent_from_the_harness_catalog(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("agent");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(WORKFLOW));
    let handle = open_template(cx, &repo, WORKFLOW);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    let agent = |name: &str, mode: &str, hidden: bool| store::CatalogAgentEntry {
        name: name.to_owned(),
        mode: mode.to_owned(),
        hidden,
    };
    let catalog = vec![
        store::CatalogEntry {
            id: "dsh".to_owned(),
            label: "DeepSeek Harness".to_owned(),
            models: vec![store::CatalogModelEntry {
                key: "deepseek/v4".to_owned(),
                variants: Vec::new(),
            }],
            agents: vec![
                agent("standard", "primary", false),
                agent("chat", "all", false),
                agent("secret", "primary", true),
                agent("sub", "subagent", false),
            ],
        },
        store::CatalogEntry {
            id: "oc".to_owned(),
            label: "OpenCode".to_owned(),
            models: vec![store::CatalogModelEntry {
                key: "anthropic/x".to_owned(),
                variants: Vec::new(),
            }],
            agents: vec![
                agent("build", "primary", false),
                agent("plan", "primary", false),
            ],
        },
    ];
    handle
        .update(cx, |host, _window, cx| {
            host.0
                .update(cx, |screen, cx| screen.set_catalog_for_probe(catalog, cx));
        })
        .expect("the window is open");
    select(&handle, cx, 0);

    assert!(cx.debug_bounds("flow-step-agent").is_some());
    // No harness named yet: the agent list explains it and offers nothing.
    click(cx, "flow-step-agent");
    assert!(cx.debug_bounds("flow-step-agent-note").is_some());
    assert!(cx.debug_bounds("flow-step-agent-standard").is_none());
    click(cx, "flow-step-agent");

    // The agent list is the chosen harness's selectable agents.
    click(cx, "flow-step-harness");
    click(cx, "flow-step-harness-dsh");
    click(cx, "flow-step-agent");
    assert!(cx.debug_bounds("flow-step-agent-standard").is_some());
    assert!(cx.debug_bounds("flow-step-agent-chat").is_some());
    assert!(
        cx.debug_bounds("flow-step-agent-secret").is_none(),
        "hidden agents are not offered"
    );
    assert!(
        cx.debug_bounds("flow-step-agent-sub").is_none(),
        "subagent-only agents are not offered"
    );
    click(cx, "flow-step-agent-standard");
    assert_eq!(
        graph_of(&handle, cx).steps[0].agent.as_deref(),
        Some("standard")
    );

    // What the form shows is what the file keeps.
    click(cx, "flow-workflow-save");
    let saved = Workflow::read(warp_flow_core::layout::workflow_file(&repo)).expect("saved");
    assert_eq!(saved.steps[0].agent.as_deref(), Some("standard"));

    // A harness change drops an agent the new harness does not publish.
    click(cx, "flow-step-harness");
    click(cx, "flow-step-harness-oc");
    let graph = graph_of(&handle, cx);
    assert_eq!(graph.steps[0].harness.as_deref(), Some("oc"));
    assert_eq!(
        graph.steps[0].agent, None,
        "the new harness does not publish `standard`"
    );

    // Pick its agent, then clear it back to the harness default.
    click(cx, "flow-step-agent");
    click(cx, "flow-step-agent-plan");
    assert_eq!(
        graph_of(&handle, cx).steps[0].agent.as_deref(),
        Some("plan")
    );
    click(cx, "flow-step-agent");
    click(cx, "flow-step-agent-clear");
    assert_eq!(graph_of(&handle, cx).steps[0].agent, None);

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn an_effort_belongs_to_a_model_and_goes_with_it(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("effort");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    seed_catalog();
    let (repo, _issue) = seed_repo(&home, Some(WORKFLOW));
    let handle = open_template(cx, &repo, WORKFLOW);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    select(&handle, cx, 0);

    click(cx, "flow-step-harness");
    click(cx, "flow-step-harness-dsh");

    // a model is needed before an effort means anything
    click(cx, "flow-step-effort");
    assert!(cx.debug_bounds("flow-step-effort-note").is_some());
    click(cx, "flow-step-effort-clear");
    click(cx, "flow-step-model");
    click(cx, "flow-step-model-deepseek/v4");
    click(cx, "flow-step-effort");
    assert!(cx.debug_bounds("flow-step-effort-low").is_some());
    assert!(cx.debug_bounds("flow-step-effort-high").is_some());
    click(cx, "flow-step-effort-high");
    assert_eq!(
        graph_of(&handle, cx).steps[0].effort.as_deref(),
        Some("high")
    );

    // a model that offers no efforts drops the effort that belonged to the old
    // one: the form never shows a pair the engine would refuse at dispatch
    click(cx, "flow-step-model");
    click(cx, "flow-step-model-deepseek/v4-mini");
    let graph = graph_of(&handle, cx);
    assert_eq!(graph.steps[0].model.as_deref(), Some("deepseek/v4-mini"));
    assert_eq!(graph.steps[0].effort, None);

    // and a harness that does not publish the model drops the model with it
    click(cx, "flow-step-harness");
    click(cx, "flow-step-harness-oc");
    let graph = graph_of(&handle, cx);
    assert_eq!(graph.steps[0].harness.as_deref(), Some("oc"));
    assert_eq!(graph.steps[0].model, None);

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn picking_a_model_names_the_harness_that_publishes_it(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("cascade");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    seed_catalog();
    let (repo, _issue) = seed_repo(&home, Some(WORKFLOW));
    let handle = open_template(cx, &repo, WORKFLOW);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    select(&handle, cx, 0);

    // with no harness named, every harness's models are offered
    click(cx, "flow-step-model");
    assert!(cx.debug_bounds("flow-step-model-deepseek/v4").is_some());
    assert!(cx.debug_bounds("flow-step-model-anthropic/x").is_some());
    click(cx, "flow-step-model-deepseek/v4");

    // and the pick names the harness, so what the run uses is what the form
    // shows
    let graph = graph_of(&handle, cx);
    assert_eq!(graph.steps[0].harness.as_deref(), Some("dsh"));
    assert_eq!(graph.steps[0].model.as_deref(), Some("deepseek/v4"));

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn the_clear_row_unsets_a_field(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("clear");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    seed_catalog();
    let (repo, _issue) = seed_repo(&home, Some(GHOST));
    let handle = open_template(cx, &repo, GHOST);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    select(&handle, cx, 0);

    // a name the catalog does not publish is still shown: a file written by
    // hand must not read as an empty field
    assert!(cx.debug_bounds("flow-step-harness").is_some());
    click(cx, "flow-step-harness");
    assert!(
        cx.debug_bounds("flow-step-harness-ghost").is_some(),
        "the step's own value is a row, so it can be seen and cleared"
    );
    click(cx, "flow-step-harness-clear");
    assert_eq!(graph_of(&handle, cx).steps[0].harness, None);

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn a_field_with_no_catalog_says_so(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("no-catalog");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    // no catalog seeded: the door has never answered
    let (repo, _issue) = seed_repo(&home, Some(WORKFLOW));
    let handle = open_template(cx, &repo, WORKFLOW);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    select(&handle, cx, 0);

    click(cx, "flow-step-harness");
    assert!(
        cx.debug_bounds("flow-step-harness-note").is_some(),
        "an empty catalog is a sentence, not a blank list"
    );
    assert!(
        cx.update(|window, _| window
            .try_find_by_label(
                "The headless Warp Agent runtime has published no catalog yet. Run \
                 `warp-agent-cli start`, or update/reinstall Warp Agent if the companion is \
                 missing, then reopen this tab."
            )
            .is_some()),
        "the no-catalog copy names the headless runtime, the CLI start and the repair path"
    );
    assert!(
        cx.debug_bounds("flow-step-harness-clear").is_some(),
        "the field can still be cleared"
    );
    click(cx, "flow-step-harness-clear");
    assert!(cx.debug_bounds("flow-step-harness-panel").is_none());

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn a_step_with_no_dependency_says_it_starts_with_the_run(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("starts-first");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(WORKFLOW));
    let handle = open_template(cx, &repo, WORKFLOW);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    select(&handle, cx, 0);

    // the first step names nothing, so it waits for every step above it — and
    // there are none, which is the same as being a root. The row says which of
    // the three states it is in, and the meta line agrees.
    assert!(
        meta_of(&handle, cx, 0).contains("after all above"),
        "the row meta says what an omitted set means: {}",
        meta_of(&handle, cx, 0)
    );
    assert!(cx.debug_bounds("flow-step-depends-all").is_some());
    assert!(cx.debug_bounds("flow-step-depends-none").is_some());

    // "Nothing" is the state that says it starts with the run, whatever the
    // file's order is
    click(cx, "flow-step-depends-none");
    assert_eq!(
        graph_of(&handle, cx).steps[0].depends_on,
        Some(Vec::new()),
        "the root state is written down, not implied"
    );
    assert!(
        meta_of(&handle, cx, 0).contains("first"),
        "and the meta says it runs first: {}",
        meta_of(&handle, cx, 0)
    );

    // naming a step replaces the default with exactly that step
    click(cx, "flow-step-depends-check");
    assert_eq!(
        graph_of(&handle, cx).steps[0].depends_on,
        Some(vec!["check".to_owned()])
    );
    assert!(
        meta_of(&handle, cx, 0).contains("after check"),
        "the meta names the step it waits for: {}",
        meta_of(&handle, cx, 0)
    );

    // and "All above" puts the file's order back
    click(cx, "flow-step-depends-all");
    assert_eq!(graph_of(&handle, cx).steps[0].depends_on, None);

    let _ = std::fs::remove_dir_all(&home);
}

// ---- the diagram -----------------------------------------------------------

/// The shipped pipeline's shape: a three-wide tail and two loops, which is the
/// picture the column has to hold without clipping.
const PIPELINE: &str = r#"
schema = 3
name = "implement"
revision = 1
max_parallel = 2

[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"
produces = "spec.md"

[[step]]
id = "approve-plan"
kind = "question"

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true

[[step]]
id = "review"
kind = "harness"
skill = "review"
per_task = true
produces = "review.md"
edges = [{ to = "code", when = "verdict_changes", max = 3 }]

[[step]]
id = "fmt"
kind = "gate"
command = "true"
per_task = true
depends_on = ["review"]

[[step]]
id = "clippy"
kind = "gate"
command = "true"
per_task = true
depends_on = ["review"]

[[step]]
id = "test"
kind = "gate"
command = "true"
per_task = true
depends_on = ["clippy"]
edges = [{ to = "code", when = "gate_failed", max = 2 }]

[[step]]
id = "bump"
kind = "gate"
command = "true"
per_task = false

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"

[[step]]
id = "resolve-conflict"
kind = "harness"
skill = "merge-conflict"
per_task = true
depends_on = ["merge"]

[[step]]
id = "summary"
kind = "harness"
skill = "summary"
produces = "summary.md"
depends_on = ["merge"]

[[step]]
id = "cleanup"
kind = "cleanup"
per_task = false
depends_on = ["merge"]
"#;

/// At a window wide enough for the picture, the column grows to it: the whole
/// graph sits inside the pane, with nothing clipped at its right edge and the
/// selected node's mark drawn on the node.
#[gpui_kit::gpui::test]
fn the_diagram_column_grows_to_the_picture(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("diagram-wide");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(PIPELINE));

    let handle = open_template_sized(cx, &repo, PIPELINE, 2600., 1000.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let graph = graph_of(&handle, cx);
    let layout = warp_flow::ui::graph::layout(&graph);
    assert!(
        layout.column_width() > 520.,
        "the shipped shape is wider than the fixed column it used to get: {}",
        layout.column_width()
    );

    let column = cx
        .debug_bounds("flow-workflow-column")
        .expect("the diagram column is drawn");
    assert!(
        (f32::from(column.size.width) - layout.column_width()).abs() < 1.5,
        "the column is the picture's width: {} vs {}",
        f32::from(column.size.width),
        layout.column_width()
    );

    let steps = cx
        .debug_bounds("flow-workflow-steps")
        .expect("the scroller is drawn");
    let diagram = cx
        .debug_bounds("flow-workflow-diagram")
        .expect("the picture is drawn");
    assert!(
        f32::from(diagram.right()) <= f32::from(steps.right()) + 0.5
            && f32::from(diagram.left()) >= f32::from(steps.left()) - 0.5,
        "the whole picture fits the column"
    );

    // every node is inside the viewport: the cleanup at the tail and the
    // loops beside it are not cut off
    for index in 0..graph.steps.len() {
        let node = cx
            .debug_bounds(selector(&format!("flow-workflow-step-{index}")))
            .unwrap_or_else(|| panic!("step {index} is a node in the diagram"));
        assert!(
            f32::from(node.left()) >= f32::from(steps.left()) - 0.5
                && f32::from(node.right()) <= f32::from(steps.right()) + 0.5,
            "step {index} is reachable across the column"
        );
        assert!(
            f32::from(node.top()) >= f32::from(steps.top()) - 0.5
                && f32::from(node.bottom()) <= f32::from(steps.bottom()) + 0.5,
            "step {index} is not cut off at the bottom"
        );
    }

    // the selected node carries its accent mark, drawn inside the node and
    // after the canvas, so the picture cannot cover it
    let first = cx
        .debug_bounds("flow-workflow-step-0")
        .expect("the first node");
    let mark = cx
        .debug_bounds("flow-workflow-selected-0")
        .expect("the selected node carries its mark");
    assert!(
        f32::from(mark.left()) >= f32::from(first.left())
            && f32::from(mark.right()) <= f32::from(first.right())
            && f32::from(mark.top()) >= f32::from(first.top())
            && f32::from(mark.bottom()) <= f32::from(first.bottom()),
        "the mark is drawn on the node, not beside or under it"
    );
    assert!(
        f32::from(mark.size.height) >= f32::from(first.size.height) - 2.5,
        "the mark runs the node's height"
    );

    // and at the detail width of the app's default window (1500 wide, less the
    // 76 rail and the ~326 list the app remembers) the picture still fits
    // whole: this is the scene a person opens, not only the wide one
    cx.simulate_resize(size(px(1100.), px(960.)));
    settle(cx);
    let column = cx
        .debug_bounds("flow-workflow-column")
        .expect("the diagram column is drawn after the resize");
    assert!(
        (f32::from(column.size.width) - layout.column_width()).abs() < 1.5,
        "the default window shows the whole picture: {} vs {}",
        f32::from(column.size.width),
        layout.column_width()
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// A graph wider than the window is still reachable: the column is clamped so
/// the inspector keeps its form, and the scroller moves sideways to the rest.
#[gpui_kit::gpui::test]
fn a_graph_wider_than_the_window_scrolls_sideways(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("diagram-narrow");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(PIPELINE));

    let handle = open_template_sized(cx, &repo, PIPELINE, 900., 800.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let graph = graph_of(&handle, cx);
    let layout = warp_flow::ui::graph::layout(&graph);
    let column = cx
        .debug_bounds("flow-workflow-column")
        .expect("the diagram column is drawn");
    assert!(
        // the screen keeps the inspector a third of the pane at this width
        f32::from(column.size.width) <= 900. * 0.68 + 1.5,
        "the column gives the inspector its share of the pane"
    );
    assert!(
        f32::from(column.size.width) < layout.column_width(),
        "and the picture is wider than the column it gets"
    );

    let steps = cx
        .debug_bounds("flow-workflow-steps")
        .expect("the scroller is drawn");
    let diagram = cx
        .debug_bounds("flow-workflow-diagram")
        .expect("the picture is drawn");
    assert!(
        f32::from(diagram.size.width) > f32::from(steps.size.width),
        "the picture overflows the column sideways"
    );

    // the tail starts beyond the right edge...
    let tail = selector(&format!("flow-workflow-step-{}", graph.steps.len() - 1));
    let tail = cx.debug_bounds(tail).expect("the tail is a node");
    let before = f32::from(tail.left());
    assert!(
        f32::from(tail.right()) > f32::from(steps.right()) + 1.,
        "the picture's tail is off the edge before a scroll"
    );

    // ...and one sideways scroll brings it into reach
    cx.simulate_event(gpui::ScrollEvent {
        position: steps.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(-150.), px(0.))),
        modifiers: Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    settle(cx);
    let tail = cx
        .debug_bounds(selector(&format!(
            "flow-workflow-step-{}",
            graph.steps.len() - 1
        )))
        .expect("the tail is a node");
    assert!(
        f32::from(tail.left()) < before - 1.,
        "the scroll moved the picture sideways"
    );
    assert!(
        f32::from(tail.right()) <= f32::from(steps.right()) + 0.5,
        "and the tail is now reachable inside the column"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// The shell sizes every length through `theme::scaled`, so a larger text-size
/// setting makes a node's label grow. The box must grow with it, and the gaps,
/// the lane room and the picture's own size too, or the picture is a fixed
/// drawing with bigger words clipped inside it.
#[gpui_kit::gpui::test]
fn the_picture_grows_with_the_text_size(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("diagram-scaled");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(PIPELINE));

    // The family's Larger step, set before the window so the first frame is
    // drawn at it. The factor is read while it is live, then the scale goes
    // back before an assertion can fail and leave another probe drawing at the
    // wrong size: the factor is process-wide.
    let before = theme::font_scale();
    theme::set_font_scale(Some(theme::FONT_LARGER));
    let factor = theme::scaled(1.);
    let handle = open_template_sized(cx, &repo, PIPELINE, 2600., 1000.);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    theme::set_font_scale(Some(before));

    let graph = graph_of(&handle, cx);
    let base = warp_flow::ui::graph::layout(&graph);
    let design = |v: f32| v * factor;

    // a node is the design's box at the live factor: the label inside it is
    // already drawn that much bigger
    let first = cx
        .debug_bounds("flow-workflow-step-0")
        .expect("the first node is drawn");
    for (axis, drawn, sized) in [
        (
            "width",
            f32::from(first.size.width),
            warp_flow::ui::graph::NODE_W,
        ),
        (
            "height",
            f32::from(first.size.height),
            warp_flow::ui::graph::NODE_H,
        ),
    ] {
        assert!(
            (drawn - design(sized)).abs() < 0.5,
            "the box's {axis} grows with the label it holds: {drawn} vs {}",
            design(sized)
        );
    }

    // the rank gap grows with it: the second rank sits one scaled row down
    let second = cx
        .debug_bounds("flow-workflow-step-1")
        .expect("the second node is drawn");
    let row = f32::from(second.origin.y) - f32::from(first.origin.y);
    let design_row = design(warp_flow::ui::graph::NODE_H + warp_flow::ui::graph::GAP_Y);
    assert!(
        (row - design_row).abs() < 0.5,
        "a rank is the design's row at the live factor: {row} vs {design_row}"
    );

    // and the picture, the lane room beside it included, is the design's
    // picture that much bigger
    let diagram = cx
        .debug_bounds("flow-workflow-diagram")
        .expect("the picture is drawn");
    for (axis, drawn, sized) in [
        ("width", f32::from(diagram.size.width), base.width),
        ("height", f32::from(diagram.size.height), base.height),
    ] {
        assert!(
            (drawn - design(sized)).abs() < 1.5,
            "the picture's {axis} is the design's, scaled: {drawn} vs {}",
            design(sized)
        );
    }

    let _ = std::fs::remove_dir_all(&home);
}

// ---- the flow-scoped editor ------------------------------------------------

/// A named flow opens its own `.flow/<id>.toml`, names it in the header, and
/// saves only that file: the legacy flow, a run's pin and the issue folder stay
/// byte-for-byte untouched.
#[gpui_kit::gpui::test]
fn a_named_flow_loads_and_saves_to_its_own_file(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("named-save");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, issue) = seed_repo(&home, Some(WORKFLOW));
    let legacy_path = warp_flow_core::layout::workflow_file(&repo);
    std::fs::write(&legacy_path, WORKFLOW).expect("the legacy flow");
    let legacy_before = std::fs::read(&legacy_path).expect("legacy bytes");
    let pin_path = warp_flow_core::layout::pinned_workflow(&issue);
    let pin_before = std::fs::read(&pin_path).expect("pin bytes");
    let named_path = seed_named(&repo, "review", NAMED_REVIEW);

    let handle = open_flow_at(cx, &repo, FlowRef::Named("review".to_owned()));
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let graph = graph_of(&handle, cx);
    assert_eq!(graph.name, "review");
    assert_eq!(graph.revision, 2);
    assert_eq!(graph.steps.len(), 1);
    assert_eq!(
        flow_of(&handle, cx),
        Some(FlowRef::Named("review".to_owned())),
        "the screen carries the exact flow identity"
    );
    assert_eq!(
        flow_path_of(&handle, cx),
        Some(named_path.clone()),
        "the engine resolves the named flow's own path"
    );
    assert!(
        cx.debug_bounds("flow-workflow-flow").is_some(),
        "the header names the flow being edited"
    );
    assert!(
        cx.debug_bounds("flow-workflow-path").is_some(),
        "the header names the file being edited"
    );

    click(cx, "flow-workflow-add");
    assert!(cx.debug_bounds("flow-workflow-dirty").is_some());
    click(cx, "flow-workflow-save");

    let saved = Workflow::read(&named_path).expect("the named flow was written");
    assert_eq!(saved.revision, 3, "a save appends to the named flow");
    assert_eq!(saved.steps.len(), 2);
    assert_eq!(saved.name, "review");
    assert_eq!(
        std::fs::read(&legacy_path).expect("legacy bytes"),
        legacy_before,
        "saving a named flow leaves the legacy flow byte-for-byte unchanged"
    );
    assert_eq!(
        Workflow::read(&legacy_path).expect("legacy").revision,
        4,
        "the legacy flow keeps its own revision"
    );
    assert_eq!(
        std::fs::read(&pin_path).expect("pin bytes"),
        pin_before,
        "saving a repository flow never touches a run's pinned copy"
    );
    let revisions = handle
        .read_with(cx, |host, cx| host.0.read(cx).revisions_for_probe())
        .expect("the window is open");
    assert_eq!(
        revisions,
        vec![(2, 1, "the file"), (3, 2, "you")],
        "the Revisions card follows the named file's own revisions"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// The same-open guard is keyed by the flow identity: a poll of the same flow
/// keeps the unsaved edit, while a poll or hand-off for another flow loads that
/// flow's file rather than leaving the previous flow on screen.
#[gpui_kit::gpui::test]
fn switching_flows_reloads_the_requested_flow_and_preserves_same_flow_state(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("flow-switch");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, None);
    std::fs::write(warp_flow_core::layout::workflow_file(&repo), WORKFLOW)
        .expect("the legacy flow");
    seed_named(&repo, "review", NAMED_REVIEW);
    let build_path = seed_named(&repo, "build", NAMED_BUILD);

    let handle = open_flow_at(cx, &repo, FlowRef::Named("review".to_owned()));
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    assert_eq!(graph_of(&handle, cx).name, "review");

    // An unsaved edit on review survives a poll of the same flow.
    click(cx, "flow-workflow-add");
    assert!(cx.debug_bounds("flow-workflow-dirty").is_some());
    show_flow_on(&handle, cx, &repo, FlowRef::Named("review".to_owned()));
    assert!(
        cx.debug_bounds("flow-workflow-dirty").is_some(),
        "a poll of the same flow never discards the unsaved edit"
    );
    assert_eq!(
        graph_of(&handle, cx).steps.len(),
        2,
        "the working graph is still the edited one"
    );

    // A poll of a different flow must not be mistaken for the same flow.
    show_flow_on(&handle, cx, &repo, FlowRef::Named("build".to_owned()));
    let graph = graph_of(&handle, cx);
    assert_eq!(graph.name, "build");
    assert_eq!(graph.revision, 6);
    assert_eq!(graph.steps.len(), 1);
    assert_eq!(
        flow_of(&handle, cx),
        Some(FlowRef::Named("build".to_owned()))
    );
    assert!(
        cx.debug_bounds("flow-workflow-dirty").is_none(),
        "the newly opened flow starts clean from its own file"
    );

    // The same flow still reloads when its file changed on disk.
    std::fs::write(
        &build_path,
        NAMED_BUILD.replace("revision = 6", "revision = 7"),
    )
    .expect("external edit of build");
    show_flow_on(&handle, cx, &repo, FlowRef::Named("build".to_owned()));
    let graph = graph_of(&handle, cx);
    assert_eq!(
        graph.revision, 7,
        "a poll reloads a changed file for the same flow"
    );
    assert_eq!(graph.name, "build");

    // Returning to review reads its file again: the unsaved edit was only in
    // memory and was never written to the named file.
    show_flow_on(&handle, cx, &repo, FlowRef::Named("review".to_owned()));
    let graph = graph_of(&handle, cx);
    assert_eq!(graph.name, "review");
    assert_eq!(graph.revision, 2);
    assert_eq!(graph.steps.len(), 1);
    assert!(cx.debug_bounds("flow-workflow-dirty").is_none());

    // The legacy slot is a flow too: it opens through the same entry point.
    show_flow_on(&handle, cx, &repo, FlowRef::Legacy);
    assert_eq!(flow_of(&handle, cx), Some(FlowRef::Legacy));
    assert_eq!(
        flow_path_of(&handle, cx),
        Some(warp_flow_core::layout::workflow_file(&repo))
    );
    assert_eq!(graph_of(&handle, cx).name, "implement");

    let _ = std::fs::remove_dir_all(&home);
}

/// `show_repository` resolves a legacy default through the flow set even when
/// named flows also exist.
#[gpui_kit::gpui::test]
fn the_repository_default_prefers_the_legacy_flow_when_named_flows_exist(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("default-legacy");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, None);
    let legacy_path = warp_flow_core::layout::workflow_file(&repo);
    std::fs::write(&legacy_path, WORKFLOW).expect("the legacy flow");
    seed_named(&repo, "review", NAMED_REVIEW);

    let handle = open_repository(cx, &repo);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let graph = graph_of(&handle, cx);
    assert_eq!(graph.name, "implement");
    assert_eq!(graph.revision, 4);
    assert_eq!(graph.steps.len(), 3);
    assert_eq!(flow_of(&handle, cx), Some(FlowRef::Legacy));
    assert_eq!(flow_path_of(&handle, cx), Some(legacy_path));
    assert!(
        cx.debug_bounds("flow-workflow-flow").is_some(),
        "the header names the legacy flow"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// Without a legacy slot, a sole named flow is the repository's default: it
/// opens and saves at `.flow/<id>.toml`, never the legacy path.
#[gpui_kit::gpui::test]
fn a_sole_named_flow_is_the_repository_default_and_saves_there(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("default-sole-named");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, None);
    let named_path = seed_named(&repo, "review", NAMED_REVIEW);

    let handle = open_repository(cx, &repo);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let graph = graph_of(&handle, cx);
    assert_eq!(graph.name, "review");
    assert_eq!(graph.revision, 2);
    assert_eq!(
        flow_of(&handle, cx),
        Some(FlowRef::Named("review".to_owned()))
    );
    assert_eq!(flow_path_of(&handle, cx), Some(named_path.clone()));
    assert!(
        !warp_flow_core::layout::workflow_file(&repo).exists(),
        "a sole named default is not a legacy template"
    );

    click(cx, "flow-workflow-add");
    click(cx, "flow-workflow-save");
    let saved = Workflow::read(&named_path).expect("the sole named flow was written");
    assert_eq!(saved.revision, 3);
    assert_eq!(saved.steps.len(), 2);
    assert!(
        !warp_flow_core::layout::workflow_file(&repo).exists(),
        "saving the sole named default never starts using the legacy slot"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// Multiple named flows with no legacy default are never chosen arbitrarily:
/// the screen shows the engine's choice error and no writable graph, and only
/// an explicit hand-off opens one. A legacy flow added later becomes the
/// default again.
#[gpui_kit::gpui::test]
fn multiple_named_flows_without_legacy_are_not_chosen_arbitrarily(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("default-ambiguous");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, None);
    let review_path = seed_named(&repo, "review", NAMED_REVIEW);
    let build_path = seed_named(&repo, "build", NAMED_BUILD);
    let review_before = std::fs::read(&review_path).expect("review bytes");
    let build_before = std::fs::read(&build_path).expect("build bytes");
    let legacy_path = warp_flow_core::layout::workflow_file(&repo);

    let handle = open_repository(cx, &repo);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let graph = handle
        .read_with(cx, |host, cx| host.0.read(cx).graph_for_probe().cloned())
        .expect("the window is open");
    assert!(graph.is_none(), "no flow is invented for an ambiguous set");
    assert_eq!(flow_of(&handle, cx), None);
    assert_eq!(
        flow_path_of(&handle, cx),
        None,
        "there is no path to write when no flow was chosen"
    );
    let error = handle
        .read_with(cx, |host, cx| {
            host.0.read(cx).error_for_probe().map(str::to_owned)
        })
        .expect("the window is open")
        .expect("the screen states the ambiguity");
    assert!(
        error.contains("review") && error.contains("build") && error.contains("explicitly"),
        "the choice error names the flows and what to do: {error}"
    );
    assert!(
        cx.debug_bounds("flow-workflow-unavailable").is_some(),
        "the honest unavailable state is drawn"
    );
    for control in [
        "flow-workflow-save",
        "flow-workflow-add-front",
        "flow-workflow-add",
        "flow-workflow-add-end",
        "flow-workflow-step-0",
    ] {
        assert!(
            cx.debug_bounds(control).is_none(),
            "an ambiguous set offers no `{control}`"
        );
    }
    assert!(
        !legacy_path.exists(),
        "no arbitrary flow was copied into the legacy slot"
    );
    assert_eq!(
        std::fs::read(&review_path).expect("review bytes"),
        review_before
    );
    assert_eq!(
        std::fs::read(&build_path).expect("build bytes"),
        build_before
    );

    // Only an explicit hand-off opens one of the named flows.
    show_flow_on(&handle, cx, &repo, FlowRef::Named("review".to_owned()));
    assert_eq!(graph_of(&handle, cx).name, "review");
    assert_eq!(graph_of(&handle, cx).revision, 2);
    assert_eq!(
        flow_of(&handle, cx),
        Some(FlowRef::Named("review".to_owned()))
    );
    assert!(cx.debug_bounds("flow-workflow-flow").is_some());

    // Once a legacy flow exists, the repository default resolves to it and a
    // repository poll switches from the named flow rather than keeping it.
    std::fs::write(&legacy_path, WORKFLOW).expect("the legacy default");
    show_repository_on(&handle, cx, &repo);
    assert_eq!(graph_of(&handle, cx).name, "implement");
    assert_eq!(graph_of(&handle, cx).revision, 4);
    assert_eq!(flow_of(&handle, cx), Some(FlowRef::Legacy));

    let _ = std::fs::remove_dir_all(&home);
}

/// A broken or missing named flow is reported and never overwritten with a
/// shipped shape; an invalid id is refused before any path is built.
#[gpui_kit::gpui::test]
fn a_broken_or_missing_named_flow_is_reported_and_never_overwritten(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("named-broken");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, None);
    let legacy_path = warp_flow_core::layout::workflow_file(&repo);
    std::fs::write(&legacy_path, WORKFLOW).expect("the legacy flow");
    let legacy_before = std::fs::read(&legacy_path).expect("legacy bytes");
    let broken = "schema = 3\nname = \"review\"\nrevision = 2\n\n[[step]]\nid = \"bad\"\n\
                  kind = \"nonsense\"\n";
    let named_path = seed_named(&repo, "review", broken);
    let broken_before = std::fs::read(&named_path).expect("broken bytes");

    let handle = open_flow_at(cx, &repo, FlowRef::Named("review".to_owned()));
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let graph = handle
        .read_with(cx, |host, cx| host.0.read(cx).graph_for_probe().cloned())
        .expect("the window is open");
    assert!(graph.is_none(), "a broken named file has no working copy");
    assert_eq!(
        flow_of(&handle, cx),
        Some(FlowRef::Named("review".to_owned()))
    );
    assert_eq!(flow_path_of(&handle, cx), Some(named_path.clone()));
    assert!(
        cx.debug_bounds("flow-workflow-unreadable").is_some(),
        "the editor says the named file could not be opened"
    );
    for link in [
        "flow-workflow-add-front",
        "flow-workflow-add",
        "flow-workflow-add-end",
    ] {
        assert!(
            cx.debug_bounds(link).is_none(),
            "a broken named file offers no `{link}` to overwrite it"
        );
    }
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| screen.save_for_probe(cx));
        })
        .expect("the window is open");
    settle(cx);
    assert_eq!(
        std::fs::read(&named_path).expect("broken bytes"),
        broken_before,
        "the broken named file is byte-for-byte what it was"
    );
    assert_eq!(
        std::fs::read(&legacy_path).expect("legacy bytes"),
        legacy_before
    );

    // A named flow that does not exist is an error, not a new document.
    show_flow_on(&handle, cx, &repo, FlowRef::Named("absent".to_owned()));
    let graph = handle
        .read_with(cx, |host, cx| host.0.read(cx).graph_for_probe().cloned())
        .expect("the window is open");
    assert!(
        graph.is_none(),
        "a missing named flow is not created by opening it"
    );
    let absent_path = warp_flow_core::layout::named_flow_file(&repo, "absent");
    assert_eq!(flow_path_of(&handle, cx), Some(absent_path.clone()));
    assert!(
        !absent_path.exists(),
        "opening a missing named flow writes nothing"
    );
    let error = handle
        .read_with(cx, |host, cx| {
            host.0.read(cx).error_for_probe().map(str::to_owned)
        })
        .expect("the window is open")
        .expect("the missing named flow is reported");
    assert!(error.contains("does not exist"), "{error}");
    assert!(cx.debug_bounds("flow-workflow-unreadable").is_some());
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| screen.save_for_probe(cx));
        })
        .expect("the window is open");
    settle(cx);
    assert!(
        !absent_path.exists(),
        "Save could not create a missing named flow"
    );
    assert_eq!(
        std::fs::read(&legacy_path).expect("legacy bytes"),
        legacy_before
    );

    // An invalid id is refused before any path is built.
    show_flow_on(&handle, cx, &repo, FlowRef::Named("../escape".to_owned()));
    assert_eq!(flow_of(&handle, cx), None);
    assert_eq!(
        flow_path_of(&handle, cx),
        None,
        "no path is built from a bad id"
    );
    let error = handle
        .read_with(cx, |host, cx| {
            host.0.read(cx).error_for_probe().map(str::to_owned)
        })
        .expect("the window is open")
        .expect("the invalid id is reported");
    assert!(error.contains("flow id"), "{error}");
    assert!(cx.debug_bounds("flow-workflow-unavailable").is_some());
    assert!(
        !repo.parent().expect("home").join("escape.toml").exists(),
        "an invalid id never escapes the .flow folder"
    );

    let _ = std::fs::remove_dir_all(&home);
}

const ISOLATION_AGENT: &str = "warp-flow-demo-probe-7f3a01";

const ISOLATED_FLOW: &str = r#"
schema = 3
name = "isolated"
revision = 3

[[step]]
id = "code"
kind = "harness"
skill = "code"
agent = "warp-flow-demo-probe-7f3a01"
"#;

const ISOLATED_TWO_STEP_FLOW: &str = r#"
schema = 3
name = "isolated"
revision = 3

[[step]]
id = "code"
kind = "harness"
skill = "code"
agent = "warp-flow-demo-probe-7f3a01"

[[step]]
id = "review"
kind = "harness"
skill = "review"
agent = "warp-flow-demo-probe-7f3a01"
"#;

/// Commit an isolated flow's policy at revision 3 beside its flow file.
fn seed_isolated_policy(
    repo: &Path,
    steps: &[&str],
    skills: &[&str],
    web: bool,
) -> warp_flow_core::isolation::Policy {
    let mut policy = warp_flow_core::isolation::Policy::base(
        "isolated",
        ISOLATION_AGENT,
        steps.iter().map(|step| (*step).to_owned()).collect(),
    );
    policy.revision = 3;
    policy.skills = skills.iter().map(|skill| (*skill).to_owned()).collect();
    policy.capabilities.web = web;
    let path = warp_flow_core::layout::agent_policy_file(repo, ISOLATION_AGENT);
    std::fs::create_dir_all(path.parent().expect("agents folder")).expect("agents folder");
    std::fs::write(&path, policy.to_toml().expect("policy toml")).expect("policy file");
    policy
}

#[gpui_kit::gpui::test]
fn a_new_repository_flow_save_adds_its_agent_and_policy(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("first-save-isolation");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, None);
    let handle = open_repository(cx, &repo);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    assert!(cx.debug_bounds("flow-isolation-section").is_some());
    assert!(
        cx.debug_bounds("flow-isolation-proposal").is_some(),
        "a fresh flow shows the proposal before Save"
    );
    assert!(
        cx.debug_bounds("flow-isolation-add").is_none(),
        "a fresh flow is provisioned by Save, not by a separate Add"
    );

    click(cx, "flow-workflow-save");
    pump_until(cx, "the first save to land its policy", |_cx| {
        Workflow::read(warp_flow_core::layout::workflow_file(&repo)).is_ok_and(|flow| {
            flow.revision == 2 && flow.steps.iter().any(|step| step.agent.is_some())
        })
    });
    let written =
        Workflow::read(warp_flow_core::layout::workflow_file(&repo)).expect("the saved flow");
    assert_eq!(written.revision, 2);
    let agent = written
        .steps
        .iter()
        .find_map(|step| step.agent.clone())
        .expect("the harness steps name the flow agent");
    let mut harness: Vec<&str> = written
        .steps
        .iter()
        .filter(|step| step.kind == warp_flow_core::graph::StepKind::Harness)
        .map(|step| step.id.as_str())
        .collect();
    for step in &written.steps {
        if step.kind == warp_flow_core::graph::StepKind::Harness {
            assert_eq!(
                step.agent.as_deref(),
                Some(agent.as_str()),
                "harness step `{}` runs as the flow agent",
                step.id
            );
        } else {
            assert_eq!(step.agent, None, "step `{}` is not a harness step", step.id);
        }
    }
    assert!(!harness.is_empty());
    let policy_path = warp_flow_core::layout::agent_policy_file(&repo, &agent);
    let policy = warp_flow_core::isolation::Policy::read(&policy_path).expect("the policy file");
    assert_eq!(policy.flow, written.name);
    assert_eq!(policy.revision, 2);
    assert_eq!(policy.skills, vec!["*".to_owned()]);
    let mut claimed: Vec<&str> = policy.steps.iter().map(String::as_str).collect();
    claimed.sort_unstable();
    harness.sort_unstable();
    assert_eq!(claimed, harness);

    pump_until(cx, "the isolation section to show the policy", |cx| {
        handle
            .read_with(cx, |host, cx| host.0.read(cx).isolation_for_probe())
            .ok()
            .flatten()
            .is_some()
    });
    let (shown, approved, declined, current) = handle
        .read_with(cx, |host, cx| host.0.read(cx).isolation_for_probe())
        .expect("the window is open")
        .expect("the policy is shown");
    assert_eq!(shown, agent);
    assert!(approved, "the first save approved the install");
    assert!(!declined);
    assert!(current, "the install finished against the saved policy");
    assert!(cx.debug_bounds("flow-isolation-install").is_some());
    assert!(cx.debug_bounds("flow-isolation-skills").is_some());
    assert!(cx.debug_bounds("flow-isolation-remove").is_some());

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn an_existing_flow_adds_and_removes_isolation_from_the_editor(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("add-isolation");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(WORKFLOW));
    let handle = open_template(cx, &repo, WORKFLOW);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    select(&handle, cx, 0);
    assert!(
        cx.debug_bounds("flow-isolation-add").is_some(),
        "an existing flow without a policy offers Add isolation"
    );
    assert!(cx.debug_bounds("flow-isolation-remove").is_none());

    click(cx, "flow-isolation-add");
    pump_until(cx, "the flow and its policy to be saved", |_cx| {
        Workflow::read(warp_flow_core::layout::workflow_file(&repo)).is_ok_and(|flow| {
            flow.revision == 5 && flow.steps.iter().any(|step| step.agent.is_some())
        })
    });
    let with_agent =
        Workflow::read(warp_flow_core::layout::workflow_file(&repo)).expect("the saved flow");
    assert_eq!(with_agent.revision, 5);
    let agent = with_agent
        .steps
        .iter()
        .find_map(|step| step.agent.clone())
        .expect("the harness steps name the flow agent");
    assert_eq!(with_agent.steps[0].agent.as_deref(), Some(agent.as_str()));
    assert_eq!(with_agent.steps[1].agent.as_deref(), Some(agent.as_str()));
    assert_eq!(with_agent.steps[2].agent, None, "the gate carries no agent");
    let policy_path = warp_flow_core::layout::agent_policy_file(&repo, &agent);
    let policy = warp_flow_core::isolation::Policy::read(&policy_path).expect("the policy file");
    assert_eq!(policy.flow, "implement");
    assert_eq!(policy.revision, 5);
    assert_eq!(policy.skills, vec!["*".to_owned()]);
    assert_eq!(policy.steps, vec!["analyze".to_owned(), "code".to_owned()]);

    pump_until(cx, "the isolation section to show the policy", |cx| {
        cx.debug_bounds("flow-isolation-remove").is_some()
    });
    assert!(cx.debug_bounds("flow-isolation-add").is_none());

    click(cx, "flow-isolation-remove");
    pump_until(cx, "the policy to be removed", |_cx| {
        !warp_flow_core::layout::agent_policy_file(&repo, &agent).exists()
            && Workflow::read(warp_flow_core::layout::workflow_file(&repo)).is_ok_and(|flow| {
                flow.revision == 6 && flow.steps.iter().all(|step| step.agent.is_none())
            })
    });
    let removed =
        Workflow::read(warp_flow_core::layout::workflow_file(&repo)).expect("the saved flow");
    assert_eq!(removed.revision, 6);
    assert!(removed.steps.iter().all(|step| step.agent.is_none()));
    pump_until(cx, "the isolation section to show no policy", |cx| {
        cx.debug_bounds("flow-isolation-add").is_some()
            && cx.debug_bounds("flow-isolation-remove").is_none()
    });

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn a_policy_without_local_approval_can_be_declined_or_installed(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("isolation-approval");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, None);
    let mut policy = warp_flow_core::isolation::Policy::base(
        "isolated",
        ISOLATION_AGENT,
        vec!["code".to_owned()],
    );
    policy.revision = 3;
    let policy_path = warp_flow_core::layout::agent_policy_file(&repo, ISOLATION_AGENT);
    std::fs::create_dir_all(policy_path.parent().expect("agents folder")).expect("agents folder");
    std::fs::write(&policy_path, policy.to_toml().expect("policy toml")).expect("policy file");
    let handle = open_template(cx, &repo, ISOLATED_FLOW);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    select(&handle, cx, 0);

    assert!(cx.debug_bounds("flow-isolation-install").is_some());
    assert!(
        cx.debug_bounds("flow-isolation-decline").is_some(),
        "an unapproved policy from another machine offers one approval"
    );
    let (agent, approved, declined, current) = handle
        .read_with(cx, |host, cx| host.0.read(cx).isolation_for_probe())
        .expect("the window is open")
        .expect("the policy is shown");
    assert_eq!(agent, ISOLATION_AGENT);
    assert!(!approved && !declined && !current);

    click(cx, "flow-isolation-decline");
    pump_until(cx, "the decline to be recorded", |cx| {
        handle
            .read_with(cx, |host, cx| host.0.read(cx).isolation_for_probe())
            .ok()
            .flatten()
            .is_some_and(|(_, approved, declined, _)| declined && !approved)
    });
    assert!(
        cx.debug_bounds("flow-isolation-decline").is_none(),
        "a remembered decline is not asked again"
    );
    assert!(cx.debug_bounds("flow-isolation-install").is_some());

    click(cx, "flow-isolation-install");
    pump_until(cx, "the install to be recorded", |cx| {
        handle
            .read_with(cx, |host, cx| host.0.read(cx).isolation_for_probe())
            .ok()
            .flatten()
            .is_some_and(|(_, approved, declined, current)| approved && !declined && current)
    });
    assert!(
        cx.debug_bounds("flow-isolation-install").is_some(),
        "an explicit Install works after a decline"
    );

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn the_isolation_chat_proposes_and_applies_a_policy_change(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("isolation-chat");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, None);
    let mut policy = warp_flow_core::isolation::Policy::base(
        "isolated",
        ISOLATION_AGENT,
        vec!["code".to_owned()],
    );
    policy.revision = 3;
    let policy_path = warp_flow_core::layout::agent_policy_file(&repo, ISOLATION_AGENT);
    std::fs::create_dir_all(policy_path.parent().expect("agents folder")).expect("agents folder");
    std::fs::write(&policy_path, policy.to_toml().expect("policy toml")).expect("policy file");

    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let fake_seen = Arc::clone(&seen);
    let fake: warp_flow::isolation_chat_host::IsolationChat = Arc::new(move |request, _cancel| {
        fake_seen
            .lock()
            .expect("the probe's seen list")
            .push(request.message.clone());
        let mut proposed = request.policy.clone();
        proposed.capabilities.web = true;
        Ok(warp_flow_core::isolation::chat::ChatReply {
            policy: proposed,
            session: "fake-isolation-session".to_owned(),
            cleanup_warnings: Vec::new(),
        })
    });

    let handle = open_template(cx, &repo, ISOLATED_FLOW);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    select(&handle, cx, 0);
    handle
        .update(cx, |host, _window, cx| {
            host.0
                .update(cx, |screen, _| screen.set_isolation_chat_for_probe(fake));
        })
        .expect("the window is open");
    click(cx, "flow-isolation-chat-open");
    pump_until(cx, "the isolation chat panel", |cx| {
        cx.debug_bounds("flow-isolation-chat").is_some()
    });
    handle
        .update(cx, |host, window, cx| {
            host.0.update(cx, |screen, cx| {
                screen.set_isolation_chat_input_for_probe("Allow web access", window, cx)
            });
        })
        .expect("the window is open");
    click(cx, "flow-isolation-chat-send");
    pump_until(cx, "the isolation chat proposal", |cx| {
        handle
            .read_with(cx, |host, cx| host.0.read(cx).isolation_chat_for_probe())
            .ok()
            .flatten()
            .is_some_and(|state| !state.busy && state.pending.is_some())
    });
    assert_eq!(
        seen.lock().expect("the probe's seen list").as_slice(),
        ["Allow web access"]
    );
    let state = handle
        .read_with(cx, |host, cx| host.0.read(cx).isolation_chat_for_probe())
        .expect("the window is open")
        .expect("the panel is open");
    assert!(!state.busy);
    assert!(state.error.is_none(), "{:?}", state.error);
    let pending = state.pending.expect("a proposed policy");
    assert!(pending.capabilities.web);
    let summary = state.summary.expect("a proposal summary");
    assert!(summary.contains("web → on"), "{summary}");
    assert!(cx.debug_bounds("flow-isolation-summary").is_some());
    assert!(cx.debug_bounds("flow-isolation-chat-apply").is_some());

    click(cx, "flow-isolation-chat-apply");
    pump_until(cx, "the proposal to be applied", |_cx| {
        warp_flow_core::isolation::Policy::read(&policy_path)
            .is_ok_and(|policy| policy.capabilities.web && policy.revision == 4)
    });
    let saved =
        Workflow::read(warp_flow_core::layout::workflow_file(&repo)).expect("the saved flow");
    assert_eq!(saved.revision, 4);
    assert_eq!(saved.steps[0].agent.as_deref(), Some(ISOLATION_AGENT));
    pump_until(cx, "the applied proposal to show", |cx| {
        cx.debug_bounds("flow-isolation-chat-applied").is_some()
    });
    let (_, approved, declined, current) = handle
        .read_with(cx, |host, cx| host.0.read(cx).isolation_for_probe())
        .expect("the window is open")
        .expect("the policy is shown");
    assert!(approved && !declined && current);

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn an_added_harness_step_shows_the_policy_delta_and_saves_after_explicit_sync(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("isolation-delta-add");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, None);
    seed_isolated_policy(&repo, &["code", "review"], &["*"], true);
    let handle = open_template(cx, &repo, ISOLATED_TWO_STEP_FLOW);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    select(&handle, cx, 0);

    assert!(
        cx.debug_bounds("flow-isolation-capabilities").is_some(),
        "the inspector shows the six capabilities"
    );
    let policy = handle
        .read_with(cx, |host, cx| host.0.read(cx).isolation_policy_for_probe())
        .expect("the window is open")
        .expect("the committed policy is shown");
    assert_eq!(policy.skills, vec!["*".to_owned()]);
    assert!(policy.capabilities.web);
    assert_eq!(policy.steps, vec!["code".to_owned(), "review".to_owned()]);

    // Edit an unrelated graph-level setting and add a harness step: the delta
    // must show the new step joining the flow agent and running outside it
    // until the person chooses the explicit resolution.
    let mut graph = graph_of(&handle, cx);
    graph.env.insert("PROBE_ENV".to_owned(), "kept".to_owned());
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.set_graph_for_probe(graph.clone(), cx)
            });
        })
        .expect("the window is open");
    settle(cx);
    handle
        .update(cx, |host, _, cx| {
            host.0
                .update(cx, |screen, cx| screen.add_step_for_probe("end", cx));
        })
        .expect("the window is open");
    settle(cx);

    let delta = handle
        .read_with(cx, |host, cx| host.0.read(cx).isolation_delta_for_probe())
        .expect("the window is open")
        .expect("a policy delta");
    assert_eq!(delta.add, vec!["step-3".to_owned()]);
    assert!(
        delta.outside.iter().any(|entry| {
            entry.step == "step-3"
                && matches!(
                    entry.reason,
                    warp_flow_core::isolation::OutsideReason::Unassigned
                )
        }),
        "{delta:?}"
    );
    assert!(cx.debug_bounds("flow-isolation-delta").is_some());
    assert!(cx.debug_bounds("flow-isolation-sync").is_some());
    let issues = validation_of(&handle, cx);
    assert!(
        issues.iter().any(|(step, _, blocking, message, _)| {
            step.as_deref() == Some("step-3") && *blocking && message.contains("default agent")
        }),
        "the new step is a blocking finding before Save: {issues:?}"
    );

    // Save without the explicit resolution refuses, names the step and the
    // fix, and writes neither file.
    click(cx, "flow-workflow-page-save");
    let error = handle
        .read_with(cx, |host, cx| {
            host.0.read(cx).error_for_probe().map(str::to_owned)
        })
        .expect("the window is open")
        .expect("the save is refused");
    assert!(
        error.contains("step-3") && error.contains("Update policy to match flow"),
        "{error}"
    );
    assert_eq!(template_of(&repo).revision, 3);
    let policy_path = warp_flow_core::layout::agent_policy_file(&repo, ISOLATION_AGENT);
    assert_eq!(
        warp_flow_core::isolation::Policy::read(&policy_path)
            .expect("policy file")
            .revision,
        3
    );

    // The explicit choice previews the synced step and arms the save.
    click(cx, "flow-isolation-sync");
    assert!(
        handle
            .read_with(cx, |host, cx| host
                .0
                .read(cx)
                .isolation_sync_active_for_probe())
            .expect("the window is open")
    );
    assert!(cx.debug_bounds("flow-isolation-sync-confirmed").is_some());
    let synced = graph_of(&handle, cx);
    assert_eq!(
        synced.step("step-3").and_then(|step| step.agent.as_deref()),
        Some(ISOLATION_AGENT)
    );
    assert!(
        validation_of(&handle, cx)
            .iter()
            .all(|(_, _, blocking, ..)| !*blocking),
        "the chosen resolution clears the blocking policy findings"
    );

    click(cx, "flow-workflow-page-save");
    pump_until(cx, "the synced flow and policy to save", |_cx| {
        Workflow::read(warp_flow_core::layout::workflow_file(&repo))
            .is_ok_and(|flow| flow.revision == 4)
            && warp_flow_core::isolation::Policy::read(&policy_path)
                .is_ok_and(|policy| policy.revision == 4)
    });
    let saved = template_of(&repo);
    assert_eq!(saved.revision, 4);
    assert_eq!(
        saved.env.get("PROBE_ENV").map(String::as_str),
        Some("kept"),
        "the env edit travelled with the synced save"
    );
    assert_eq!(
        saved.step("step-3").and_then(|step| step.agent.as_deref()),
        Some(ISOLATION_AGENT)
    );
    let saved_policy = warp_flow_core::isolation::Policy::read(&policy_path).expect("saved policy");
    assert_eq!(saved_policy.revision, 4);
    assert_eq!(
        saved_policy.steps,
        vec!["code".to_owned(), "review".to_owned(), "step-3".to_owned()]
    );
    assert_eq!(saved_policy.skills, vec!["*".to_owned()]);
    assert!(saved_policy.capabilities.web);
    saved_policy
        .validate(&saved, "isolated")
        .expect("the saved pair agrees");

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn a_removed_policy_step_is_resolved_by_an_explicit_policy_sync(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("isolation-delta-remove");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, None);
    seed_isolated_policy(&repo, &["code", "review"], &["*"], false);
    let policy_path = warp_flow_core::layout::agent_policy_file(&repo, ISOLATION_AGENT);
    let handle = open_template(cx, &repo, ISOLATED_TWO_STEP_FLOW);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    select(&handle, cx, 1);
    click(cx, "flow-workflow-remove");
    let delta = handle
        .read_with(cx, |host, cx| host.0.read(cx).isolation_delta_for_probe())
        .expect("the window is open")
        .expect("a policy delta");
    assert_eq!(delta.remove, vec!["review".to_owned()]);
    assert_eq!(delta.add, Vec::<String>::new());
    assert!(cx.debug_bounds("flow-isolation-delta").is_some());
    assert!(cx.debug_bounds("flow-isolation-sync").is_some());

    click(cx, "flow-workflow-page-save");
    let error = handle
        .read_with(cx, |host, cx| {
            host.0.read(cx).error_for_probe().map(str::to_owned)
        })
        .expect("the window is open")
        .expect("the save is refused");
    assert!(
        error.contains("review") && error.contains("Update policy to match flow"),
        "{error}"
    );
    assert_eq!(template_of(&repo).revision, 3);

    click(cx, "flow-isolation-sync");
    click(cx, "flow-workflow-page-save");
    pump_until(cx, "the shrunk policy to save", |_cx| {
        Workflow::read(warp_flow_core::layout::workflow_file(&repo))
            .is_ok_and(|flow| flow.revision == 4)
            && warp_flow_core::isolation::Policy::read(&policy_path)
                .is_ok_and(|policy| policy.revision == 4)
    });
    let saved = template_of(&repo);
    assert_eq!(
        saved
            .steps
            .iter()
            .map(|step| step.id.as_str())
            .collect::<Vec<_>>(),
        vec!["code"]
    );
    let saved_policy = warp_flow_core::isolation::Policy::read(&policy_path).expect("saved policy");
    assert_eq!(saved_policy.steps, vec!["code".to_owned()]);
    saved_policy
        .validate(&saved, "isolated")
        .expect("the saved pair agrees");

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn a_rekinded_policy_step_is_resolved_by_an_explicit_policy_sync(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("isolation-delta-rekind");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, None);
    seed_isolated_policy(&repo, &["code", "review"], &["*"], false);
    let policy_path = warp_flow_core::layout::agent_policy_file(&repo, ISOLATION_AGENT);
    let handle = open_template(cx, &repo, ISOLATED_TWO_STEP_FLOW);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    select(&handle, cx, 1);
    click(cx, "flow-step-kind-gate");
    type_field(cx, "flow-field-command", "true");
    let delta = handle
        .read_with(cx, |host, cx| host.0.read(cx).isolation_delta_for_probe())
        .expect("the window is open")
        .expect("a policy delta");
    assert_eq!(delta.remove, vec!["review".to_owned()]);
    assert!(
        delta.outside.is_empty(),
        "a re-kinded step is not a harness step: {delta:?}"
    );

    click(cx, "flow-workflow-page-save");
    let error = handle
        .read_with(cx, |host, cx| {
            host.0.read(cx).error_for_probe().map(str::to_owned)
        })
        .expect("the window is open")
        .expect("the save is refused");
    assert!(
        error.contains("review") && error.contains("Update policy to match flow"),
        "{error}"
    );
    click(cx, "flow-isolation-sync");
    click(cx, "flow-workflow-page-save");
    pump_until(cx, "the re-kinded flow and policy to save", |_cx| {
        Workflow::read(warp_flow_core::layout::workflow_file(&repo))
            .is_ok_and(|flow| flow.revision == 4)
            && warp_flow_core::isolation::Policy::read(&policy_path)
                .is_ok_and(|policy| policy.revision == 4)
    });
    let saved = template_of(&repo);
    assert_eq!(
        saved.step("review").map(|step| step.kind),
        Some(StepKind::Gate)
    );
    assert_eq!(
        saved
            .step("review")
            .and_then(|step| step.command.as_deref()),
        Some("true")
    );
    let saved_policy = warp_flow_core::isolation::Policy::read(&policy_path).expect("saved policy");
    assert_eq!(saved_policy.steps, vec!["code".to_owned()]);
    saved_policy
        .validate(&saved, "isolated")
        .expect("the saved pair agrees");

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn a_manually_named_other_agent_is_explained_before_save_and_can_be_kept_outside(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("isolation-delta-manual");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, None);
    seed_isolated_policy(&repo, &["code", "review"], &["*"], false);
    let policy_path = warp_flow_core::layout::agent_policy_file(&repo, ISOLATION_AGENT);
    let handle = open_template(cx, &repo, ISOLATED_TWO_STEP_FLOW);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    let mut graph = graph_of(&handle, cx);
    graph.steps[0].agent = Some("other-agent".to_owned());
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.set_graph_for_probe(graph.clone(), cx)
            });
        })
        .expect("the window is open");
    settle(cx);

    let delta = handle
        .read_with(cx, |host, cx| host.0.read(cx).isolation_delta_for_probe())
        .expect("the window is open")
        .expect("a policy delta");
    assert_eq!(delta.remove, vec!["code".to_owned()]);
    assert!(delta.outside.iter().any(|entry| {
        entry.step == "code"
            && matches!(
                &entry.reason,
                warp_flow_core::isolation::OutsideReason::ManualAgent(other) if other == "other-agent"
            )
    }));
    assert!(cx.debug_bounds("flow-isolation-delta").is_some());
    let issues = validation_of(&handle, cx);
    assert!(
        issues.iter().any(|(step, field, blocking, message, hint)| {
            step.as_deref() == Some("code")
                && *field == Some("agent")
                && *blocking
                && message.contains("other-agent")
                && message.contains(ISOLATION_AGENT)
                && hint.contains("Remove isolation")
        }),
        "the manual other agent is explained before Save: {issues:?}"
    );
    click(cx, "flow-workflow-page-save");
    let error = handle
        .read_with(cx, |host, cx| {
            host.0.read(cx).error_for_probe().map(str::to_owned)
        })
        .expect("the window is open")
        .expect("the save is refused");
    assert!(error.contains("other-agent"), "{error}");
    assert_eq!(template_of(&repo).revision, 3);

    // The explicit resolution keeps the manual agent outside the flow agent
    // and removes the step from the policy.
    click(cx, "flow-isolation-sync");
    let synced = graph_of(&handle, cx);
    assert_eq!(
        synced.steps[0].agent.as_deref(),
        Some("other-agent"),
        "the manual agent choice is not overwritten"
    );
    click(cx, "flow-workflow-page-save");
    pump_until(cx, "the manual-agent flow and policy to save", |_cx| {
        Workflow::read(warp_flow_core::layout::workflow_file(&repo))
            .is_ok_and(|flow| flow.revision == 4)
            && warp_flow_core::isolation::Policy::read(&policy_path)
                .is_ok_and(|policy| policy.revision == 4)
    });
    let saved = template_of(&repo);
    assert_eq!(saved.steps[0].agent.as_deref(), Some("other-agent"));
    assert_eq!(saved.steps[1].agent.as_deref(), Some(ISOLATION_AGENT));
    let saved_policy = warp_flow_core::isolation::Policy::read(&policy_path).expect("saved policy");
    assert_eq!(saved_policy.steps, vec!["review".to_owned()]);
    saved_policy
        .validate(&saved, "isolated")
        .expect("a manual other agent outside the policy is allowed");

    let _ = std::fs::remove_dir_all(&home);
}

#[gpui_kit::gpui::test]
fn concurrent_app_installs_for_one_agent_leave_a_consistent_machine_state(cx: &mut TestAppContext) {
    use std::sync::{Arc, Barrier};

    let _guard = hold_home();
    let home = scratch_home("app-install-race");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, None);
    std::fs::create_dir_all(home.join(".config/opencode")).expect("OpenCode config folder");
    for skill in ["alpha", "beta"] {
        let folder = repo.join(".agents/skills").join(skill);
        std::fs::create_dir_all(&folder).expect("skill folder");
        std::fs::write(
            folder.join("SKILL.md"),
            format!("---\nname: {skill}\ndescription: test\n---\n# {skill}\n"),
        )
        .expect("skill file");
    }
    let mut first = warp_flow_core::isolation::Policy::base(
        "isolated",
        ISOLATION_AGENT,
        vec!["code".to_owned()],
    );
    first.revision = 3;
    first.skills = vec!["alpha".to_owned()];
    first.capabilities.web = true;
    let mut second = first.clone();
    second.skills = vec!["beta".to_owned()];
    second.capabilities.web = false;

    let barrier = Arc::new(Barrier::new(2));
    let mut threads = Vec::new();
    for policy in [first.clone(), second.clone()] {
        let barrier = Arc::clone(&barrier);
        let repo = repo.clone();
        threads.push(std::thread::spawn(move || {
            barrier.wait();
            warp_flow::isolation_install::install(&policy, &repo)
        }));
    }
    for thread in threads {
        let outcome = thread.join().expect("the install thread finishes");
        assert!(
            outcome.installed,
            "the concurrent install succeeded: {:?}",
            outcome.warning
        );
    }

    let state = warp_flow::isolation_install::state(&first).expect("the machine state");
    let materialized = state.materialized.expect("a materialized record");
    let winner = if materialized.policy_hash == first.content_hash() {
        &first
    } else {
        assert_eq!(materialized.policy_hash, second.content_hash());
        &second
    };
    assert_eq!(
        state.policy.as_ref().map(|stamp| stamp.hash.as_str()),
        Some(materialized.policy_hash.as_str())
    );
    let env = warp_flow_core::isolation::materialize::MachineEnv::local();
    let expected = warp_flow_core::isolation::materialize::plan(winner, &repo, &env)
        .expect("the winning plan");
    let opencode_path =
        warp_flow_core::isolation::materialize::opencode_agent_path(&env, ISOLATION_AGENT);
    assert_eq!(
        std::fs::read_to_string(&opencode_path).expect("the OpenCode agent file"),
        expected.opencode.expect("an OpenCode plan").contents,
        "the installed definition matches the state's last policy"
    );
    let mut linked: Vec<String> = std::fs::read_dir(
        warp_flow_core::isolation::materialize::skill_root(&env, ISOLATION_AGENT),
    )
    .expect("the skill root")
    .flatten()
    .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
    .collect();
    linked.sort();
    assert_eq!(linked, winner.skills, "no skill link is lost");
    let leftovers: Vec<String> = std::fs::read_dir(
        warp_flow_core::isolation::materialize::agent_dir(&env, ISOLATION_AGENT),
    )
    .expect("the agent folder")
    .flatten()
    .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
    .filter(|name| name.starts_with('.'))
    .collect();
    assert!(
        leftovers.is_empty(),
        "no temporary skill root is left: {leftovers:?}"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// Scroll a field into view and type into it.
fn type_field(cx: &mut VisualTestContext, name: &str, value: &str) {
    reveal(cx, name);
    set_field(cx, name, value);
}

type ValidationRow = (Option<String>, Option<&'static str>, bool, String, String);

fn validation_of(
    handle: &gpui::WindowHandle<ScreenHost>,
    cx: &mut VisualTestContext,
) -> Vec<ValidationRow> {
    handle
        .read_with(cx, |host, cx| host.0.read(cx).validation_for_probe())
        .expect("the window is open")
}

/// The current file's template and revision for an editor opened on `repo`.
fn template_of(repo: &Path) -> Workflow {
    Workflow::read(warp_flow_core::layout::workflow_file(repo)).expect("the repository template")
}

/// Live validation: every offending step and field is named with a fix hint,
/// blocking findings are drawn before Save, the Save band lists all of them
/// rather than the first generic refusal, and disabled steps keep their
/// content unasked-for while read-down and disabled inheritance stay intact.
#[gpui_kit::gpui::test]
fn live_validation_names_every_step_field_and_save_lists_all_findings(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("live-validation");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(WORKFLOW));
    let handle = open_template(cx, &repo, WORKFLOW);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let mut graph = graph_of(&handle, cx);
    graph.steps[0].produces = Some("../outside.md".to_owned());
    graph.steps[1].depends_on = Some(vec!["ghost".to_owned()]);
    graph.steps[2].command = Some("REPLACE: the test command".to_owned());
    // A disabled gate without a command is parked, not broken: content checks
    // apply to enabled steps only.
    let mut parked = graph.steps[2].clone();
    parked.id = "parked".to_owned();
    parked.enabled = false;
    parked.command = None;
    parked.depends_on = Some(vec!["check".to_owned()]);
    graph.steps.push(parked);
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.set_graph_for_probe(graph.clone(), cx)
            });
        })
        .expect("the window is open");
    settle(cx);

    let issues = validation_of(&handle, cx);
    let find = |step: &str, field: &str| {
        issues
            .iter()
            .find(|(issue_step, issue_field, ..)| {
                issue_step.as_deref() == Some(step) && *issue_field == Some(field)
            })
            .unwrap_or_else(|| panic!("no issue for step `{step}` field `{field}`: {issues:?}"))
    };
    let produces = find("analyze", "produces");
    assert!(produces.2, "a bad produces path blocks Save");
    assert!(produces.3.contains("outside.md"), "{}", produces.3);
    assert!(
        produces.4.contains("relative") || produces.4.contains("inside"),
        "the fix hint says what to do: {}",
        produces.4
    );
    let dependency = find("code", "depends_on");
    assert!(dependency.2);
    assert!(dependency.3.contains("ghost"), "{}", dependency.3);
    assert!(!dependency.4.is_empty());
    let placeholder = find("check", "command");
    assert!(placeholder.2);
    assert!(placeholder.3.contains("REPLACE:"), "{}", placeholder.3);
    assert!(
        placeholder.4.contains("command") || placeholder.4.contains("enabled = false"),
        "the fix hint says to replace or disable: {}",
        placeholder.4
    );
    assert!(
        issues
            .iter()
            .all(|(step, ..)| step.as_deref() != Some("parked")),
        "a disabled gate without a command is not a finding: {issues:?}"
    );
    assert!(
        cx.debug_bounds("flow-workflow-validation").is_some(),
        "the live validation panel is drawn before any Save"
    );
    assert!(cx.debug_bounds("flow-workflow-issue-0").is_some());

    // The selected step's own findings sit at the step level as well.
    select(&handle, cx, 0);
    assert!(
        cx.debug_bounds("flow-workflow-step-issues").is_some(),
        "the selected offending step carries its own callout"
    );
    assert!(cx.debug_bounds("flow-workflow-step-issue-0").is_some());

    // Save refuses and lists every finding with location and fix hint, not
    // only the first generic refusal.
    click(cx, "flow-workflow-page-save");
    let error = handle
        .read_with(cx, |host, cx| {
            host.0.read(cx).error_for_probe().map(str::to_owned)
        })
        .expect("the window is open")
        .expect("the Save is refused");
    assert!(error.contains("produces"), "{error}");
    assert!(error.contains("ghost"), "{error}");
    assert!(error.contains("REPLACE:"), "{error}");
    assert!(error.contains("fix:"), "{error}");
    assert!(cx.debug_bounds("flow-workflow-error").is_some());
    let on_disk = template_of(&repo);
    assert_eq!(on_disk.revision, 4, "the refused Save wrote nothing");
    assert!(on_disk.steps[2].command.as_deref() == Some("cargo test"));

    // Fixing the graph clears the live findings and the drawn panel.
    let clean = Workflow::parse(WORKFLOW).expect("the clean fixture");
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.set_graph_for_probe(clean.clone(), cx)
            });
        })
        .expect("the window is open");
    settle(cx);
    assert!(
        validation_of(&handle, cx).is_empty(),
        "the clean graph has no findings"
    );
    assert!(cx.debug_bounds("flow-workflow-validation").is_none());
    assert!(cx.debug_bounds("flow-workflow-error").is_none());

    // Read-down semantics and disabled-step inheritance are the engine's own
    // resolver, unchanged by the editor's findings.
    let mut inherited = clean;
    inherited.steps[1].enabled = false;
    assert_eq!(
        inherited.dependencies(&inherited.steps[2]),
        vec!["code".to_owned()],
        "an explicit depends_on still names the step declared in the file"
    );
    assert_eq!(
        inherited.resolve(&inherited.steps[2]),
        vec!["analyze".to_owned()],
        "a disabled dependency is transparent and the dependent inherits its parent"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// Broken TOML: the editor opens a raw repair surface with the parse error and
/// its location, never the default menu; a parse that fails keeps the file
/// untouched, and only an explicit Parse & continue plus Save writes the
/// repaired graph as the next revision.
#[gpui_kit::gpui::test]
fn a_broken_template_is_repaired_in_place_without_silent_overwrite(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("repair-broken");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(WORKFLOW));
    let path = warp_flow_core::layout::workflow_file(&repo);
    let broken = "schema = 3\nname = \"implement\"\nrevision = 2\n\n[[step]]\nid = \"a\"\n\
                  kind = \"nonsense\"\n";
    std::fs::write(&path, broken).expect("a broken template");
    let broken_before = std::fs::read(&path).expect("broken bytes");

    let handle = open_repository(cx, &repo);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    let graph = handle
        .read_with(cx, |host, cx| host.0.read(cx).graph_for_probe().cloned())
        .expect("the window is open");
    assert!(graph.is_none(), "a broken file has no working graph");
    let (text, error, summary) = handle
        .read_with(cx, |host, cx| host.0.read(cx).repair_for_probe())
        .expect("the window is open")
        .expect("the repair editor is open");
    assert_eq!(text, broken, "the raw bytes are shown in the repair editor");
    let error = error.expect("the parse error is shown");
    assert!(
        error.contains("line") && error.contains("column"),
        "the parse error carries its line and column: {error}"
    );
    assert!(summary.is_none());
    assert!(cx.debug_bounds("flow-workflow-unreadable").is_some());
    assert!(cx.debug_bounds("flow-workflow-repair-input").is_some());
    assert!(cx.debug_bounds("flow-workflow-repair-parse").is_some());
    assert!(
        cx.debug_bounds("flow-workflow-repair-reload").is_some(),
        "reload from disk is offered beside parse"
    );
    for link in [
        "flow-workflow-add-front",
        "flow-workflow-add",
        "flow-workflow-add-end",
    ] {
        assert!(
            cx.debug_bounds(link).is_none(),
            "a broken file still offers no `{link}` over the all-off menu"
        );
    }

    // A still-broken edit keeps the file alone and shows the current error.
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.set_repair_text_for_probe("schema = 3\n[[step]\n", cx)
            });
        })
        .expect("the window is open");
    settle(cx);
    let (_, live_error, summary) = handle
        .read_with(cx, |host, cx| host.0.read(cx).repair_for_probe())
        .expect("the window is open")
        .expect("still repairing");
    let live_error = live_error.expect("the edited text still fails to parse");
    assert!(
        live_error.contains("line") || live_error.contains("TOML"),
        "{live_error}"
    );
    assert!(summary.is_none());
    click(cx, "flow-workflow-repair-parse");
    let graph = handle
        .read_with(cx, |host, cx| host.0.read(cx).graph_for_probe().cloned())
        .expect("the window is open");
    assert!(
        graph.is_none(),
        "a failed parse leaves the repair editor open"
    );
    let error = handle
        .read_with(cx, |host, cx| {
            host.0.read(cx).error_for_probe().map(str::to_owned)
        })
        .expect("the window is open")
        .expect("the failed parse is reported");
    assert!(error.contains("not changed"), "{error}");
    assert_eq!(std::fs::read(&path).expect("bytes"), broken_before);

    // Paste a valid repair: live parsing says so, but the file is still the
    // broken bytes until the person continues and saves.
    let repaired = WORKFLOW.replace("revision = 4", "revision = 2");
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.set_repair_text_for_probe(&repaired, cx)
            });
        })
        .expect("the window is open");
    settle(cx);
    let (_, live_error, summary) = handle
        .read_with(cx, |host, cx| host.0.read(cx).repair_for_probe())
        .expect("the window is open")
        .expect("still repairing");
    assert!(live_error.is_none());
    let summary = summary.expect("the live parse summary");
    assert!(
        summary.contains("parses") && summary.contains("3 steps"),
        "{summary}"
    );
    assert!(cx.debug_bounds("flow-workflow-repair-parses").is_some());
    assert_eq!(
        std::fs::read(&path).expect("bytes"),
        broken_before,
        "typing in the repair editor never writes the file"
    );

    click(cx, "flow-workflow-repair-parse");
    settle(cx);
    let graph = handle
        .read_with(cx, |host, cx| host.0.read(cx).graph_for_probe().cloned())
        .expect("the window is open")
        .expect("the repaired graph opened in the editor");
    assert_eq!(graph.steps.len(), 3);
    assert!(
        handle
            .read_with(cx, |host, cx| host.0.read(cx).broken_repair_for_probe())
            .expect("the window is open")
    );
    assert!(cx.debug_bounds("flow-workflow-missing").is_some());
    assert_eq!(
        std::fs::read(&path).expect("bytes"),
        broken_before,
        "Parse & continue only opens the graph; Save is still the one writer"
    );
    assert!(cx.debug_bounds("flow-workflow-page-save").is_some());

    click(cx, "flow-workflow-page-save");
    pump_until(cx, "the repaired graph to land", |_cx| {
        Workflow::read(&path).is_ok_and(|graph| graph.revision == 3)
    });
    let saved = Workflow::read(&path).expect("the repaired file parses");
    assert_eq!(saved.revision, 3, "a repair appends the next revision");
    assert_eq!(saved.steps.len(), 3);
    assert!(
        !handle
            .read_with(cx, |host, cx| host.0.read(cx).broken_repair_for_probe())
            .expect("the window is open")
    );
    let status = handle
        .read_with(cx, |host, cx| {
            host.0.read(cx).status_for_probe().map(str::to_owned)
        })
        .expect("the window is open")
        .expect("the save status");
    assert!(status.contains("repaired"), "{status}");

    let _ = std::fs::remove_dir_all(&home);
}

/// Revisions keep their graphs: a row can be diffed against the working copy
/// (execution-affecting fields separated from metadata) and an earlier saved
/// revision can be restored into the editor as unsaved work, with Save
/// appending the next revision rather than rewriting history. Undo returns to
/// the pre-edit graph and the last-saved state stays explicit.
#[gpui_kit::gpui::test]
fn revisions_diff_and_restore_return_to_an_earlier_saved_graph(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("revision-restore");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(WORKFLOW));
    let path = warp_flow_core::layout::workflow_file(&repo);
    let handle = open_template(cx, &repo, WORKFLOW);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // Undo an edit and return to the loaded graph.
    click(cx, "flow-workflow-add");
    assert_eq!(graph_of(&handle, cx).steps.len(), 4);
    assert!(cx.debug_bounds("flow-workflow-dirty").is_some());
    assert!(
        handle
            .read_with(cx, |host, cx| host.0.read(cx).undo_depth_for_probe())
            .expect("the window is open")
            >= 1
    );
    click(cx, "flow-workflow-page-undo");
    let undone = graph_of(&handle, cx);
    assert_eq!(undone.steps.len(), 3, "Undo returns to the pre-edit graph");
    assert!(cx.debug_bounds("flow-workflow-dirty").is_none());
    let notice = handle
        .read_with(cx, |host, cx| {
            host.0.read(cx).notice_for_probe().map(str::to_owned)
        })
        .expect("the window is open")
        .expect("the undo notice");
    assert!(notice.contains("Undid"), "{notice}");

    // First saved revision: 4 -> 5.
    let mut first = graph_of(&handle, cx);
    first.steps[0].produces = Some("plan.md".to_owned());
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.set_graph_for_probe(first.clone(), cx)
            });
        })
        .expect("the window is open");
    settle(cx);
    click(cx, "flow-workflow-page-save");
    pump_until(cx, "revision 5 to land", |_cx| {
        Workflow::read(&path).is_ok_and(|graph| graph.revision == 5)
    });
    let revisions = handle
        .read_with(cx, |host, cx| host.0.read(cx).revisions_for_probe())
        .expect("the window is open");
    assert_eq!(
        revisions,
        vec![(4, 3, "the file"), (5, 3, "you")],
        "the card lists the loaded revision and the appended one"
    );

    // Unsaved execution-affecting changes against the saved revision 5.
    let mut working = graph_of(&handle, cx);
    working.steps[0].harness = Some("dsh".to_owned());
    working.steps[0].model = Some("deepseek/v4".to_owned());
    working.steps[0].effort = Some("high".to_owned());
    working.steps[2].command = Some("cargo test --all".to_owned());
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.set_graph_for_probe(working.clone(), cx)
            });
        })
        .expect("the window is open");
    settle(cx);

    let (execution, metadata) = handle
        .read_with(cx, |host, cx| host.0.read(cx).revision_diff_for_probe(4))
        .expect("the window is open")
        .expect("revision 4 is in the card");
    for needle in ["produces", "harness", "model", "effort", "command"] {
        assert!(
            execution.iter().any(|line| line.contains(needle)),
            "the execution side names `{needle}`: {execution:?}"
        );
    }
    assert!(
        metadata.iter().any(|line| line.contains("revision: 4 → 5")),
        "the revision number is metadata only: {metadata:?}"
    );
    assert!(
        !execution.iter().any(|line| line.starts_with("revision:")),
        "a revision number never reads as execution-affecting: {execution:?}"
    );
    assert!(
        !metadata
            .iter()
            .any(|line| line.contains("harness") || line.contains("command")),
        "execution fields are not metadata: {metadata:?}"
    );

    // The diff panel draws both sides from the card row.
    click(cx, "flow-workflow-revision-diff-4");
    assert!(cx.debug_bounds("flow-workflow-revision-diff").is_some());
    assert!(
        cx.debug_bounds("flow-workflow-revision-diff-execution")
            .is_some()
    );
    assert!(
        cx.debug_bounds("flow-workflow-revision-diff-metadata")
            .is_some()
    );
    assert!(
        cx.debug_bounds("flow-workflow-revision-diff-exec-0")
            .is_some()
    );
    assert!(
        cx.debug_bounds("flow-workflow-revision-diff-meta-0")
            .is_some()
    );

    // Restore revision 4 into the editor: the graph comes back, Save is still
    // unsaved work and writes revision 6 over the file.
    click(cx, "flow-workflow-revision-restore-4");
    let restored = graph_of(&handle, cx);
    assert_eq!(restored.steps.len(), 3);
    assert_eq!(
        restored.steps[0].produces.as_deref(),
        Some("spec.md"),
        "revision 4 kept its own spec.md artifact"
    );
    assert_eq!(restored.steps[0].harness, None);
    assert_eq!(restored.steps[2].command.as_deref(), Some("cargo test"));
    assert_eq!(
        restored.revision, 5,
        "the working copy carries the file's current revision so the next Save appends"
    );
    assert!(cx.debug_bounds("flow-workflow-dirty").is_some());
    let notice = handle
        .read_with(cx, |host, cx| {
            host.0.read(cx).notice_for_probe().map(str::to_owned)
        })
        .expect("the window is open")
        .expect("the restore notice");
    assert!(notice.contains("Restored revision 4"), "{notice}");
    click(cx, "flow-workflow-page-save");
    pump_until(cx, "the restored revision to save as revision 6", |_cx| {
        Workflow::read(&path).is_ok_and(|graph| graph.revision == 6)
    });
    let saved = Workflow::read(&path).expect("the saved file");
    assert_eq!(saved.revision, 6);
    assert_eq!(saved.steps[0].produces.as_deref(), Some("spec.md"));
    assert_eq!(saved.steps[0].harness, None);
    assert_eq!(saved.steps[2].command.as_deref(), Some("cargo test"));
    let revisions = handle
        .read_with(cx, |host, cx| host.0.read(cx).revisions_for_probe())
        .expect("the window is open");
    assert_eq!(
        revisions,
        vec![(4, 3, "the file"), (5, 3, "you"), (6, 3, "you")],
        "restoring appends a new revision and keeps the earlier rows"
    );

    let _ = std::fs::remove_dir_all(&home);
}

/// The Template hand-off compares what a run pinned with the repository flow
/// now: the banner says both revisions, the diff separates execution-affecting
/// fields from metadata-only ones, a missing run flow names the default shown,
/// and no edit ever touches the pinned copy.
#[gpui_kit::gpui::test]
fn the_pin_banner_splits_execution_affecting_fields_from_metadata_and_keeps_the_pin(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("pin-banner");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, issue) = seed_repo(&home, None);
    let pin_path = warp_flow_core::layout::pinned_workflow(&issue);
    let pinned_text = r#"
schema = 3
name = "implement-prev"
revision = 2
max_parallel = 2

[env]
PATH = "/old/bin"

[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"
harness = "opencode"
model = "old-model"
effort = "low"
produces = "spec.md"

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true
depends_on = []

[[step]]
id = "check"
kind = "gate"
command = "cargo test"
depends_on = ["code"]
edges = [{ to = "code", when = "gate_failed", max = 1 }]

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
depends_on = ["check"]

[[step]]
id = "resolver"
kind = "harness"
skill = "merge-conflict"
per_task = true
depends_on = ["merge"]

[[step]]
id = "fix-gates"
kind = "harness"
skill = "fix-gates"
per_task = true
depends_on = ["merge"]
"#;
    let current_text = r#"
schema = 3
name = "implement"
revision = 6
max_parallel = 4

[env]
PATH = "/flow/bin"

[repo_map]
enabled = true
mode = "auto"
command = "ctags -R"

[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"
harness = "dsh"
model = "deepseek/v4"
effort = "high"
produces = "spec.md"

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true
depends_on = ["analyze"]

[[step]]
id = "check"
kind = "gate"
command = "cargo test --all"
depends_on = ["code"]
edges = [{ to = "code", when = "gate_failed", max = 3 }]

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
depends_on = ["check"]
on_conflict = "resolver"
on_gate_failed = "fix-gates"

[[step]]
id = "resolver"
kind = "harness"
skill = "merge-conflict"
per_task = true
depends_on = ["merge"]

[[step]]
id = "fix-gates"
kind = "harness"
skill = "fix-gates"
per_task = true
depends_on = ["merge"]
"#;
    std::fs::create_dir_all(pin_path.parent().expect("issue folder")).expect("issue folder");
    std::fs::write(&pin_path, pinned_text).expect("pinned workflow");
    let pin_before = std::fs::read(&pin_path).expect("pin bytes");
    let pinned = Workflow::parse(pinned_text).expect("the pinned graph parses");

    let handle = open_template(cx, &repo, current_text);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.set_template_pin_for_probe(
                    Some(warp_flow::ui::screens::workflow::TemplatePin {
                        run_workflow: "implement-prev@2".to_owned(),
                        run_flow_name: Some("implement-prev".to_owned()),
                        pinned_revision: Some(2),
                        pinned: Some(pinned.clone()),
                        pinned_note: None,
                        matched_flow: true,
                        shown_identity: Some("implement".to_owned()),
                    }),
                    cx,
                );
            });
        })
        .expect("the window is open");
    settle(cx);

    let (title, execution, metadata) = handle
        .read_with(cx, |host, cx| host.0.read(cx).pin_banner_for_probe())
        .expect("the window is open")
        .expect("the pin banner");
    assert!(
        title.contains("this run pinned rev 2") && title.contains("repository flow now rev 6"),
        "the banner names both revisions: {title}"
    );
    for needle in [
        "max_parallel",
        "env.PATH",
        "repo_map.",
        "step `analyze` · `harness`",
        "step `analyze` · `model`",
        "step `analyze` · `effort`",
        "step `code` · `depends_on`",
        "step `check` · `command`",
        "step `check` · `edges`",
        "step `merge` · `on_conflict`",
        "step `merge` · `on_gate_failed`",
    ] {
        assert!(
            execution.iter().any(|line| line.contains(needle)),
            "the execution side names `{needle}`: {execution:#?}"
        );
    }
    for needle in ["revision: 2 → 6", "name: `implement-prev` → `implement`"] {
        assert!(
            metadata.iter().any(|line| line.contains(needle)),
            "the metadata side names `{needle}`: {metadata:#?}"
        );
    }
    assert!(
        !execution
            .iter()
            .any(|line| line.starts_with("revision:") || line.starts_with("name:")),
        "metadata-only fields never read as execution-affecting: {execution:#?}"
    );
    assert!(
        !metadata.iter().any(|line| {
            line.contains("harness")
                || line.contains("model")
                || line.contains("command")
                || line.contains("depends_on")
                || line.contains("edges")
                || line.contains("on_conflict")
                || line.contains("env.")
                || line.contains("repo_map.")
        }),
        "execution fields never read as metadata-only: {metadata:#?}"
    );
    assert!(cx.debug_bounds("flow-workflow-pin-banner").is_some());
    assert!(cx.debug_bounds("flow-workflow-pin-title").is_some());
    assert!(
        cx.debug_bounds("flow-workflow-pin-diff-execution")
            .is_some()
    );
    assert!(cx.debug_bounds("flow-workflow-pin-diff-metadata").is_some());
    assert!(cx.debug_bounds("flow-workflow-pin-exec-0").is_some());
    assert!(cx.debug_bounds("flow-workflow-pin-meta-0").is_some());

    // Editing and saving the repository flow never writes the pinned copy.
    let mut edited = graph_of(&handle, cx);
    edited.steps[0].produces = Some("plan.md".to_owned());
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.set_graph_for_probe(edited.clone(), cx)
            });
        })
        .expect("the window is open");
    settle(cx);
    click(cx, "flow-workflow-page-save");
    pump_until(cx, "the repository flow save to land", |_cx| {
        template_of(&repo).revision == 7
    });
    assert_eq!(
        std::fs::read(&pin_path).expect("pin bytes"),
        pin_before,
        "the run's pinned copy stays byte-for-byte unchanged"
    );
    assert_eq!(
        template_of(&repo).steps[0].produces.as_deref(),
        Some("plan.md")
    );

    // When the run's flow is gone, the banner names the missing flow and the
    // repository default that is shown instead (FL-16).
    handle
        .update(cx, |host, _, cx| {
            host.0.update(cx, |screen, cx| {
                screen.set_template_pin_for_probe(
                    Some(warp_flow::ui::screens::workflow::TemplatePin {
                        run_workflow: "gone@1".to_owned(),
                        run_flow_name: Some("gone".to_owned()),
                        pinned_revision: Some(1),
                        pinned: Some(pinned),
                        pinned_note: None,
                        matched_flow: false,
                        shown_identity: Some("implement".to_owned()),
                    }),
                    cx,
                );
            });
        })
        .expect("the window is open");
    settle(cx);
    let (title, ..) = handle
        .read_with(cx, |host, cx| host.0.read(cx).pin_banner_for_probe())
        .expect("the window is open")
        .expect("the missing-flow banner");
    assert!(
        title.contains("gone")
            && title.contains("no longer in the repository")
            && title.contains("implement"),
        "the banner names the missing run flow and the default shown: {title}"
    );
    assert!(cx.debug_bounds("flow-workflow-pin-banner").is_some());

    let _ = std::fs::remove_dir_all(&home);
}

/// `[env]` rows and `[repo_map]` fields are structured graph-level rows using
/// only the schema's own fields; an empty env name and a command-mode map with
/// no command are live blocking findings, and the saved file carries the
/// values — including an env-only save, which must be a real revision.
#[gpui_kit::gpui::test]
fn env_rows_and_repo_map_fields_are_structured_and_persist(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("env-repo-map");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(WORKFLOW));
    let path = warp_flow_core::layout::workflow_file(&repo);
    let handle = open_template(cx, &repo, WORKFLOW);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // An added row starts empty, and an empty env key is a blocking finding
    // with its location and fix hint.
    click(cx, "flow-workflow-env-add");
    settle(cx);
    assert!(cx.debug_bounds("flow-env-row-0").is_some());
    let issues = validation_of(&handle, cx);
    let empty_env = issues
        .iter()
        .find(|(_, field, ..)| *field == Some("env"))
        .expect("an empty env key is a finding");
    assert!(empty_env.0.is_none(), "an env finding is graph-level");
    assert!(empty_env.2, "the empty key blocks Save");
    assert!(empty_env.3.contains("env key"), "{}", empty_env.3);
    assert!(!empty_env.4.is_empty());
    assert!(cx.debug_bounds("flow-workflow-validation").is_some());

    type_field(cx, "flow-env-key-0", "BAD=KEY");
    let issues = validation_of(&handle, cx);
    assert!(
        issues.iter().any(|(_, field, _, message, _)| {
            *field == Some("env") && message.contains("BAD=KEY")
        }),
        "the finding names the offending env key: {issues:?}"
    );
    click(cx, "flow-env-remove-0");
    settle(cx);
    assert!(graph_of(&handle, cx).env.is_empty());
    assert!(validation_of(&handle, cx).is_empty());

    click(cx, "flow-workflow-env-add");
    settle(cx);
    type_field(cx, "flow-env-key-0", "PATH");
    type_field(cx, "flow-env-value-0", "/flow/bin");
    let env = graph_of(&handle, cx).env;
    assert_eq!(env.get("PATH").map(String::as_str), Some("/flow/bin"));
    assert!(validation_of(&handle, cx).is_empty());

    // Repo map: command mode with no command is a live finding; the command
    // plus the numeric fields are structured rows.
    click(cx, "flow-repo-map-enabled-on");
    click(cx, "flow-repo-map-mode-command");
    settle(cx);
    let graph = graph_of(&handle, cx);
    assert_eq!(graph.repo_map.enabled, Some(true));
    assert_eq!(
        graph.repo_map.mode,
        Some(warp_flow_core::repo_map::RepoMapMode::Command)
    );
    let issues = validation_of(&handle, cx);
    let repo_map = issues
        .iter()
        .find(|(_, field, ..)| *field == Some("repo_map"))
        .expect("command mode without a command is a finding");
    assert!(repo_map.2);
    assert!(repo_map.3.contains("command"), "{}", repo_map.3);
    assert!(!repo_map.4.is_empty());
    assert!(cx.debug_bounds("flow-workflow-repo-map").is_some());

    type_field(cx, "flow-field-repo-map-command", "ctags -R");
    type_field(cx, "flow-field-repo-map-max-bytes", "2048");
    type_field(cx, "flow-field-repo-map-timeout", "30");
    settle(cx);
    let graph = graph_of(&handle, cx);
    assert_eq!(graph.repo_map.command.as_deref(), Some("ctags -R"));
    assert_eq!(graph.repo_map.max_bytes, Some(2048));
    assert_eq!(graph.repo_map.timeout_secs, Some(30));
    assert!(validation_of(&handle, cx).is_empty());

    // Save: the env-only and repo_map rows are real revisions the engine reads
    // back from the file.
    click(cx, "flow-workflow-page-save");
    pump_until(cx, "the env and repo_map rows to persist", |_cx| {
        Workflow::read(&path).is_ok_and(|graph| {
            graph.env.get("PATH").map(String::as_str) == Some("/flow/bin")
                && graph.repo_map.max_bytes == Some(2048)
        })
    });
    let saved = Workflow::read(&path).expect("the saved file");
    assert_eq!(saved.revision, 5, "a graph-level change appends a revision");
    assert_eq!(saved.env.get("PATH").map(String::as_str), Some("/flow/bin"));
    assert_eq!(saved.repo_map.enabled, Some(true));
    assert_eq!(
        saved.repo_map.mode,
        Some(warp_flow_core::repo_map::RepoMapMode::Command)
    );
    assert_eq!(saved.repo_map.command.as_deref(), Some("ctags -R"));
    assert_eq!(saved.repo_map.max_bytes, Some(2048));
    assert_eq!(saved.repo_map.timeout_secs, Some(30));
    saved.validate().expect("the saved graph validates");

    let _ = std::fs::remove_dir_all(&home);
}

/// The diagram keeps the read-down layout and draws declared loops
/// distinctively; the selected step's links are highlighted, and focusing an
/// edge marks exactly that loop.
#[gpui_kit::gpui::test]
fn the_diagram_highlights_the_selected_steps_links_and_the_focused_loop(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("diagram-focus");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, _issue) = seed_repo(&home, Some(WORKFLOW));
    let handle = open_template(cx, &repo, PIPELINE);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // Select `review`, the step that loops back to `code`.
    select(&handle, cx, 3);
    let links = handle
        .read_with(cx, |host, cx| host.0.read(cx).diagram_focus_for_probe())
        .expect("the window is open");
    let loop_link = links
        .iter()
        .find(|(from, to, trigger, back, ..)| {
            from == "review" && to == "code" && *trigger == Some("verdict_changes") && *back
        })
        .unwrap_or_else(|| panic!("the review loop is drawn: {links:?}"));
    assert!(loop_link.4, "the selected step's loop is highlighted");
    assert!(!loop_link.5, "no edge is focused until one is picked");
    assert!(
        links.iter().any(|(from, to, trigger, back, incident, _)| {
            trigger.is_none() && !back && *incident && (from == "review" || to == "review")
        }),
        "a dependency touching the selected step is highlighted: {links:?}"
    );
    assert!(
        links
            .iter()
            .any(|(_, _, trigger, back, incident, _)| { trigger.is_none() && !back && !*incident }),
        "links away from the selection stay unhighlighted: {links:?}"
    );
    assert!(cx.debug_bounds("flow-workflow-legend").is_some());
    assert!(cx.debug_bounds("flow-workflow-diagram").is_some());

    // The layout keeps reading downwards: every ordinary dependency link goes
    // from a shallower rank to a deeper one, while declared loops climb back.
    let graph = graph_of(&handle, cx);
    let layout = warp_flow::ui::graph::layout(&graph);
    for link in &layout.links {
        let from = layout
            .nodes
            .iter()
            .find(|node| node.index == link.from)
            .expect("link sender");
        let to = layout
            .nodes
            .iter()
            .find(|node| node.index == link.to)
            .expect("link target");
        if link.trigger.is_none() && !link.back {
            assert!(
                from.rank < to.rank,
                "a dependency draws downwards: {} (rank {}) -> {} (rank {})",
                from.id,
                from.rank,
                to.id,
                to.rank
            );
        }
        if link.trigger.is_some() {
            assert!(link.back, "a declared edge is a loop, not a downward line");
        }
    }

    // Focus the selected step's loop edge: exactly that link is focused.
    click(cx, "flow-step-edge-select-0");
    let links = handle
        .read_with(cx, |host, cx| host.0.read(cx).diagram_focus_for_probe())
        .expect("the window is open");
    let focused: Vec<_> = links.iter().filter(|link| link.5).collect();
    assert_eq!(focused.len(), 1, "one edge is focused: {links:?}");
    assert_eq!(focused[0].0, "review");
    assert_eq!(focused[0].1, "code");
    assert_eq!(focused[0].2, Some("verdict_changes"));
    assert!(focused[0].3, "the focused link is still drawn as a loop");

    let _ = std::fs::remove_dir_all(&home);
}
