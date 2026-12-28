//! Headless probe for the repository flow view (Task 15): its own page header
//! and Back to repositories route, the compact repository strip, real flow
//! cards with the shared chip chain, inline New flow composer placement,
//! auto-open on a no-flow repository, composer events, snapshot refresh
//! retention, repository switch reset, honest broken/empty states and no I/O
//! in render.
//!
//! The snapshot is built by `store::scan` from real engine files: the shipped
//! 15-step `.flow/workflow.toml`, a seeded 12-step named flow and an honest
//! broken file. Facts are read from real scratch repositories by the real
//! `repo_facts` provider off-thread; the headless probe advances the executor
//! clock by [`FACTS_SETTLE_DELAY`] and pumps until the strip settles.
//!
//! The authoring host is a fake that never returns a draft; Task 14's
//! `flow_compose_probe` owns draft generation. Here `FlowComposeEvent::Added`
//! is emitted directly from the embedded composer entity to prove the view's
//! subscription, closes the composer and exposes the event for the parent's
//! scan refresh; the new card then appears from the refreshed snapshot.
//!
//! The whole-app tests prove the Repos list summary and row facts count flows
//! from `RepoView::flow_count()`, not the legacy singular gate count, and that
//! the repository flow view's Back to repositories link lands on the Runs
//! board's All Repos scope with one history entry (with History Back restoring
//! the previous view). The Repositories list has no All Repos row of its own.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    App, Context, Entity, IntoElement, Modifiers, MouseButton, Point, Render, TestAppContext,
    VisualTestContext, Window, WindowHandle, div, px, size,
};
use gpui_kit::test::TestQueryExt as _;
use warp_flow::app::Launch;
use warp_flow::author_host::{
    AuthorPhase, AuthorRequest, AuthorSnapshot, AuthorStartError, Authoring,
};
use warp_flow::host::Host as AppHost;
use warp_flow::repo_facts::FactsState;
use warp_flow::store::{self, FlowSource, FlowView, Snapshot};
use warp_flow::theme;
use warp_flow::ui::flow_compose::{AUTHOR_POLL_INTERVAL, FlowComposeEvent};
use warp_flow::ui::flow_facts::relative_flow_path;
use warp_flow::ui::repo_flows::{FACTS_SETTLE_DELAY, RepoFlowsEvent, RepoFlowsView};
use warp_flow::ui::screens::Screen;
use warp_flow::ui::window::{FlowApp, Section};
use warp_flow_core::author::Draft;
use warp_flow_core::flows::{FlowRef, flow_path};
use warp_flow_core::graph::Workflow;

/// The shipped 15-step pipeline, carried by this repository's own `.flow/`.
const SHIPPED: &str = include_str!("../.flow/workflow.toml");

/// A seeded named 12-step flow covering every step kind and four gates.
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

/// A small valid flow the parent's scan sees after an Add.
const REVIEWCHECK: &str = r#"
schema = 3
name = "reviewcheck"
revision = 1

[[step]]
id = "plan"
kind = "harness"
skill = "analyze"
produces = "spec.md"

[[step]]
id = "check"
kind = "gate"
command = "cargo check --locked"
depends_on = ["plan"]

[[step]]
id = "report"
kind = "harness"
skill = "review"
depends_on = ["check"]
"#;

/// Not a workflow at all: the store keeps it as an honest broken flow entry.
const BROKEN: &str = "this is not a workflow [\n";

/// A real README in the scratch repository. The repository flow view never
/// paints it; this marker proves none of its text reaches that page.
const LONG_README: &str = "# Probe Repository\n\nFirst paragraph.\n\nSecond paragraph.\n\nThird paragraph.\n\nTAIL_MARKER\n";

static NEXT_SCRATCH: AtomicU64 = AtomicU64::new(1);

/// A throwaway folder removed on drop.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Self {
        let n = NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "warpflow-repos-flows-{name}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("scratch root");
        Self { root }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

// ---- scratch repositories --------------------------------------------------

fn git(dir: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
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

fn write_flow_file(repo: &Path, flow: &FlowRef, text: &str) -> PathBuf {
    let path = flow_path(repo, flow);
    fs::create_dir_all(path.parent().expect("the .flow folder")).expect(".flow folder");
    fs::write(&path, text).expect("flow file");
    path
}

fn write_flows(repo: &Path, flows: &[(FlowRef, &str)]) {
    for (flow, text) in flows {
        let _ = write_flow_file(repo, flow, text);
    }
}

/// A real git repository with a committed README and flows, on `main`.
fn git_repo(
    scratch: &Scratch,
    name: &str,
    flows: &[(FlowRef, &str)],
    readme: &str,
    remote: Option<&str>,
) -> PathBuf {
    let repo = scratch.root.join(name);
    fs::create_dir_all(&repo).expect("repository folder");
    write_flows(&repo, flows);
    fs::write(
        repo.join("Cargo.toml"),
        "[package]\nname = \"probe\"\nversion = \"0.1.0\"\n",
    )
    .expect("manifest");
    fs::write(repo.join("README.md"), readme).expect("readme");
    git(&repo, &["init", "--initial-branch=main", "--quiet"]);
    git(&repo, &["config", "user.email", "probe@example.com"]);
    git(&repo, &["config", "user.name", "Repos Flows Probe"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    if let Some(url) = remote {
        git(&repo, &["remote", "add", "origin", url]);
    }
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "--quiet", "-m", "probe"]);
    repo
}

/// A plain folder (not a git repository) with flows, a manifest and a README.
fn plain_repo(scratch: &Scratch, name: &str, flows: &[(FlowRef, &str)], readme: &str) -> PathBuf {
    let repo = scratch.root.join(name);
    fs::create_dir_all(&repo).expect("plain folder");
    write_flows(&repo, flows);
    fs::write(
        repo.join("Cargo.toml"),
        "[package]\nname = \"probe\"\nversion = \"0.1.0\"\n",
    )
    .expect("manifest");
    fs::write(repo.join("README.md"), readme).expect("readme");
    repo
}

// ---- fake authoring host ---------------------------------------------------

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A host that records attempts and never produces a draft or starts a live
/// agent: this probe covers the view's composition and events, while Task 14
/// covers draft generation.
struct FakeAuthor {
    attempts: Mutex<Vec<AuthorRequest>>,
}

impl FakeAuthor {
    fn new() -> Self {
        Self {
            attempts: Mutex::new(Vec::new()),
        }
    }

    fn attempts(&self) -> Vec<AuthorRequest> {
        lock(&self.attempts).clone()
    }
}

impl Authoring for FakeAuthor {
    fn start(&self, request: AuthorRequest) -> Result<(), AuthorStartError> {
        let repo = request.target.clone();
        lock(&self.attempts).push(request);
        Err(AuthorStartError::Worker {
            repo,
            reason: "this probe starts no live agent".to_owned(),
        })
    }

    fn cancel(&self, _repo: &Path) -> Result<(), String> {
        Ok(())
    }

    fn snapshot(&self, _repo: &Path) -> Option<AuthorSnapshot> {
        None
    }

    fn snapshots(&self) -> Vec<AuthorSnapshot> {
        Vec::new()
    }

    fn shutdown(&self) {}
}

/// A fake authoring host for the scan-refresh retention test: Generate is
/// accepted and the probe publishes a validated draft when it asks.
struct DraftAuthor {
    snapshot: Mutex<Option<AuthorSnapshot>>,
}

impl DraftAuthor {
    fn new() -> Self {
        Self {
            snapshot: Mutex::new(None),
        }
    }

    fn finish(&self, repo: &Path, draft: Draft) {
        let mut slot = lock(&self.snapshot);
        let snapshot = slot.get_or_insert_with(|| AuthorSnapshot {
            repo: repo.to_path_buf(),
            phase: AuthorPhase::Preparing,
            workspace: None,
            based_on: None,
            draft: None,
            error: None,
            cleanup_warnings: Vec::new(),
            started: "probe-started".to_owned(),
            finished: None,
        });
        snapshot.phase = AuthorPhase::Done;
        snapshot.draft = Some(draft);
        snapshot.error = None;
        snapshot.finished = Some("probe-finished".to_owned());
    }
}

impl Authoring for DraftAuthor {
    fn start(&self, request: AuthorRequest) -> Result<(), AuthorStartError> {
        *lock(&self.snapshot) = Some(AuthorSnapshot {
            repo: request.target,
            phase: AuthorPhase::Generating,
            workspace: Some(PathBuf::from("/tmp/warpflow-probe-draft-workspace")),
            based_on: request.example.as_ref().map(|example| example.label()),
            draft: None,
            error: None,
            cleanup_warnings: Vec::new(),
            started: "probe-started".to_owned(),
            finished: None,
        });
        Ok(())
    }

    fn cancel(&self, _repo: &Path) -> Result<(), String> {
        Ok(())
    }

    fn snapshot(&self, repo: &Path) -> Option<AuthorSnapshot> {
        lock(&self.snapshot)
            .clone()
            .filter(|snapshot| snapshot.repo == repo)
    }

    fn snapshots(&self) -> Vec<AuthorSnapshot> {
        lock(&self.snapshot).clone().into_iter().collect()
    }

    fn shutdown(&self) {}
}

/// One validated draft the fake host can publish for the refresh test.
const DRAFT_TOML: &str = r#"
schema = 3
name = "reviewcheck"
revision = 9

[[step]]
id = "plan"
kind = "harness"
skill = "analyze"
produces = "spec.md"

[[step]]
id = "check"
kind = "gate"
command = "cargo test --locked"
depends_on = ["plan"]

[[step]]
id = "report"
kind = "harness"
skill = "review"
depends_on = ["check"]
"#;

fn draft_review() -> Draft {
    let mut workflow = Workflow::parse(DRAFT_TOML).expect("the draft parses");
    workflow.validate().expect("the draft validates");
    workflow.revision = 1;
    let toml = workflow.to_toml().expect("the draft serializes");
    Draft {
        workflow,
        toml,
        session: "probe-session".to_owned(),
        based_on: None,
        cleanup_warnings: Vec::new(),
    }
}

// ---- minimal host ----------------------------------------------------------

struct ViewHost {
    view: Entity<RepoFlowsView>,
    events: Rc<RefCell<Vec<RepoFlowsEvent>>>,
}

impl ViewHost {
    fn new(
        snapshot: Snapshot,
        repo: PathBuf,
        authoring: Arc<dyn Authoring>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let events: Rc<RefCell<Vec<RepoFlowsEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let view = cx.new(|cx| RepoFlowsView::new(&snapshot, &repo, authoring, window, cx));
        let sink = Rc::clone(&events);
        cx.subscribe(&view, move |_host, _view, event: &RepoFlowsEvent, cx| {
            sink.borrow_mut().push(event.clone());
            cx.notify();
        })
        .detach();
        Self { view, events }
    }
}

impl Render for ViewHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(theme::surface())
            .flex()
            .flex_col()
            .child(self.view.clone())
    }
}

fn open_view_host(
    cx: &mut TestAppContext,
    snapshot: &Snapshot,
    repo: &Path,
    fake: Arc<FakeAuthor>,
) -> (WindowHandle<ViewHost>, VisualTestContext) {
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let snapshot = snapshot.clone();
    let repo = repo.to_path_buf();
    let authoring: Arc<dyn Authoring> = fake;
    let handle = cx.open_window(size(px(1400.), px(1200.)), move |window, cx| {
        ViewHost::new(snapshot, repo, authoring, window, cx)
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.update(|window, _| window.activate_window());
    settle(&mut visual);
    (handle, visual)
}

// ---- probe helpers ---------------------------------------------------------

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| drop(window.draw(cx)));
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..5 {
        cx.run_until_parked();
        draw(cx);
    }
}

fn selector(name: &str) -> &'static str {
    Box::leak(name.to_string().into_boxed_str())
}

fn bounds(cx: &mut VisualTestContext, name: &str) -> Option<gpui::Bounds<gpui::Pixels>> {
    cx.debug_bounds(selector(name))
}

fn assert_selector(cx: &mut VisualTestContext, name: &str) {
    assert!(
        bounds(cx, name).is_some(),
        "{name} is missing from the frame"
    );
}

fn assert_no_selector(cx: &mut VisualTestContext, name: &str) {
    assert!(
        bounds(cx, name).is_none(),
        "{name} should not be in the frame"
    );
}

/// Advance the executor clock past the facts settle window and pump until
/// `done` holds. The loading state stays visible until the clock moves.
fn wait_for(
    cx: &mut VisualTestContext,
    what: &str,
    mut done: impl FnMut(&mut VisualTestContext) -> bool,
) {
    cx.executor()
        .advance_clock(FACTS_SETTLE_DELAY + Duration::from_millis(1));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        settle(cx);
        if done(cx) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_facts_ready(cx: &mut VisualTestContext) {
    wait_for(cx, "the repository facts", |cx| {
        bounds(cx, "flow-repo-flows-facts-ready").is_some()
    });
}

fn wait_facts_error(cx: &mut VisualTestContext) {
    wait_for(cx, "the honest facts error", |cx| {
        bounds(cx, "flow-repo-flows-facts-error").is_some()
    });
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

fn has_label(cx: &mut VisualTestContext, label: &str) -> bool {
    labels(cx).iter().any(|seen| seen == label)
}

fn any_label_contains(cx: &mut VisualTestContext, needle: &str) -> bool {
    labels(cx).iter().any(|seen| seen.contains(needle))
}

fn click(cx: &mut VisualTestContext, name: &str) {
    let bounds = bounds(cx, name).unwrap_or_else(|| panic!("{name} is missing from the frame"));
    let center = Point {
        x: bounds.origin.x + bounds.size.width / 2.,
        y: bounds.origin.y + bounds.size.height / 2.,
    };
    cx.simulate_click(center, Modifiers::default());
    settle(cx);
}

fn view_read<R>(
    handle: WindowHandle<ViewHost>,
    cx: &mut VisualTestContext,
    read: impl FnOnce(&RepoFlowsView, &App) -> R,
) -> R {
    handle
        .read_with(cx, |host, cx| read(host.view.read(cx), cx))
        .expect("the host window is open")
}

fn view_update<R>(
    handle: WindowHandle<ViewHost>,
    cx: &mut VisualTestContext,
    update: impl FnOnce(&mut RepoFlowsView, &mut Window, &mut Context<RepoFlowsView>) -> R,
) -> R {
    handle
        .update(cx, |host, window, cx| {
            host.view.update(cx, |view, cx| update(view, window, cx))
        })
        .expect("the host window is open")
}

fn events(handle: WindowHandle<ViewHost>, cx: &mut VisualTestContext) -> Vec<RepoFlowsEvent> {
    handle
        .read_with(cx, |host, _| host.events.borrow().clone())
        .expect("the host window is open")
}

fn composer_open(handle: WindowHandle<ViewHost>, cx: &mut VisualTestContext) -> bool {
    view_read(handle, cx, |view, _| view.composer_open())
}

fn example_label(handle: WindowHandle<ViewHost>, cx: &mut VisualTestContext) -> Option<String> {
    view_read(handle, cx, |view, _| {
        view.example_label().map(str::to_owned)
    })
}

fn selected_flow(handle: WindowHandle<ViewHost>, cx: &mut VisualTestContext) -> Option<PathBuf> {
    view_read(handle, cx, |view, _| {
        view.selected_flow().map(Path::to_path_buf)
    })
}

fn prompt_text(handle: WindowHandle<ViewHost>, cx: &mut VisualTestContext) -> String {
    view_read(handle, cx, |view, cx| {
        view.composer_for_probe().read(cx).prompt_text(cx)
    })
}

fn composer_selected_label(
    handle: WindowHandle<ViewHost>,
    cx: &mut VisualTestContext,
) -> Option<String> {
    view_read(handle, cx, |view, cx| {
        view.composer_for_probe().read(cx).selected_label()
    })
}

fn facts_state(handle: WindowHandle<ViewHost>, cx: &mut VisualTestContext) -> Option<FactsState> {
    view_read(handle, cx, |view, _| view.facts_state_for_probe())
}

fn refresh(handle: WindowHandle<ViewHost>, cx: &mut VisualTestContext, snapshot: &Snapshot) {
    let snapshot = snapshot.clone();
    handle
        .update(cx, |host, _window, cx| {
            host.view
                .update(cx, |view, cx| view.set_snapshot(&snapshot, cx));
        })
        .expect("the host window is open");
    settle(cx);
}

fn show_repo(
    handle: WindowHandle<ViewHost>,
    cx: &mut VisualTestContext,
    snapshot: &Snapshot,
    repo: &Path,
) {
    let snapshot = snapshot.clone();
    let repo = repo.to_path_buf();
    handle
        .update(cx, |host, window, cx| {
            host.view
                .update(cx, |view, cx| view.show_repo(&snapshot, &repo, window, cx));
        })
        .expect("the host window is open");
    settle(cx);
}

fn set_prompt(handle: WindowHandle<ViewHost>, cx: &mut VisualTestContext, text: &str) {
    let text = text.to_owned();
    handle
        .update(cx, |host, window, cx| {
            let compose = host.view.read(cx).composer_for_probe().clone();
            compose.update(cx, |compose, cx| compose.set_prompt(text, window, cx));
        })
        .expect("the host window is open");
    settle(cx);
}

fn select_flow_for_probe(handle: WindowHandle<ViewHost>, cx: &mut VisualTestContext, path: &Path) {
    let path = path.to_path_buf();
    handle
        .update(cx, |host, _window, cx| {
            host.view.update(cx, |view, cx| view.select_flow(&path, cx));
        })
        .expect("the host window is open");
    settle(cx);
}

fn reset_view(handle: WindowHandle<ViewHost>, cx: &mut VisualTestContext) {
    handle
        .update(cx, |host, _window, cx| {
            host.view.update(cx, |view, cx| view.reset(cx));
        })
        .expect("the host window is open");
    settle(cx);
}

fn emit_compose_event(
    handle: WindowHandle<ViewHost>,
    cx: &mut VisualTestContext,
    event: FlowComposeEvent,
) {
    handle
        .update(cx, |host, _window, cx| {
            let compose = host.view.read(cx).composer_for_probe().clone();
            compose.update(cx, |_compose, cx| cx.emit(event));
        })
        .expect("the host window is open");
    settle(cx);
}

fn example_key(handle: WindowHandle<ViewHost>, cx: &mut VisualTestContext, label: &str) -> String {
    view_read(handle, cx, |view, cx| {
        view.composer_for_probe()
            .read(cx)
            .examples()
            .iter()
            .find(|example| example.label() == label)
            .unwrap_or_else(|| panic!("example `{label}` is in the data set"))
            .key()
            .to_owned()
    })
}

/// Select `repo / flow` through the embedded composer's real picker/preview.
fn select_example(handle: WindowHandle<ViewHost>, cx: &mut VisualTestContext, label: &str) {
    click(cx, "flow-compose-example-trigger");
    let key = example_key(handle, cx, label);
    click(cx, &format!("flow-compose-example-view-{key}"));
    click(cx, "flow-compose-preview-use");
    settle(cx);
}

// ---- expected wording ------------------------------------------------------

fn plural(count: usize, word: &str) -> String {
    if count == 1 {
        format!("1 {word}")
    } else {
        format!("{count} {word}s")
    }
}

fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The card's right-aligned counts, matching the design: a zero-gate flow
/// says "no gates".
fn counts_meta(flow: &FlowView) -> String {
    let gates = if flow.gates == 0 {
        "no gates".to_owned()
    } else {
        plural(flow.gates, "gate")
    };
    format!("{} · {gates}", plural(flow.steps, "step"))
}

fn card_label(flow: &FlowView) -> String {
    let name = flow.label();
    let file = relative_flow_path(&flow.path);
    if let Some(problem) = flow.problem.as_deref().map(normalize) {
        return format!("Open flow {name}, problem: {problem}, {file}");
    }
    if flow.is_valid() {
        let meta = counts_meta(flow);
        format!("Open flow {name}, {meta}, {file}")
    } else {
        format!("Open flow {name}, unreadable, {file}")
    }
}

fn chain_of(flow: &FlowView) -> String {
    flow.graph
        .as_ref()
        .map(|graph| {
            graph
                .steps
                .iter()
                .map(|step| step.id.clone())
                .collect::<Vec<_>>()
                .join(" → ")
        })
        .unwrap_or_default()
}

fn flow_by(flows: &[FlowView], keep: impl Fn(&FlowView) -> bool) -> FlowView {
    flows
        .iter()
        .find(|flow| keep(flow))
        .cloned()
        .expect("the seeded flow is in the scanned set")
}

// ---- cards, facts and no-I/O render ---------------------------------------

#[gpui_kit::gpui::test]
fn repository_view_renders_real_cards_facts_and_the_design_header(cx: &mut TestAppContext) {
    let scratch = Scratch::new("cards");
    let repo = git_repo(
        &scratch,
        "repo",
        &[
            (FlowRef::Legacy, SHIPPED),
            (FlowRef::Named("delivery".to_owned()), DELIVERY),
            (FlowRef::Named("broken".to_owned()), BROKEN),
        ],
        LONG_README,
        Some("git@github.com:acme/widget.git"),
    );
    let snapshot = store::scan(std::slice::from_ref(&repo));
    let scanned = snapshot.repo(&repo).expect("the repository is scanned");
    assert_eq!(
        scanned.flow_count(),
        3,
        "legacy, named and broken are all flows"
    );
    let implement = flow_by(&scanned.flows, |flow| flow.source == FlowSource::Legacy);
    let delivery = flow_by(&scanned.flows, |flow| {
        flow.id.as_deref() == Some("delivery")
    });
    let broken = flow_by(&scanned.flows, |flow| flow.id.as_deref() == Some("broken"));
    assert!(implement.is_valid() && delivery.is_valid());
    assert!(!broken.is_valid(), "the broken file stays an honest flow");
    assert!(broken.problem.is_some());
    let flows_before: Vec<(PathBuf, Vec<u8>)> = scanned
        .flows
        .iter()
        .map(|flow| {
            (
                flow.path.clone(),
                fs::read(&flow.path).expect("the flow file reads"),
            )
        })
        .collect();
    let delivery_chain = chain_of(&delivery);
    assert!(!delivery_chain.is_empty());

    let fake = Arc::new(FakeAuthor::new());
    let (handle, mut cx) = open_view_host(cx, &snapshot, &repo, fake.clone());

    // Loading is honest and the cards never wait on the facts probe.
    assert_selector(&mut cx, "flow-repo-flows");
    assert_selector(&mut cx, "flow-repo-flows-header");
    assert_selector(&mut cx, "flow-repo-flows-back");
    assert_selector(&mut cx, "flow-repo-flows-title");
    assert_selector(&mut cx, "flow-repo-flows-meta");
    assert!(
        has_label(&mut cx, "repo"),
        "the page title is the repo name"
    );
    assert!(
        has_label(&mut cx, "3 flows"),
        "the meta line counts the real flows: {:?}",
        labels(&mut cx)
    );
    assert!(
        has_label(&mut cx, "Back to runs"),
        "the header carries the Back to runs link"
    );
    assert_no_selector(&mut cx, "flow-repo-flows-head");
    assert_selector(&mut cx, "flow-repo-flows-facts-loading");
    assert_no_selector(&mut cx, "flow-repo-flows-facts-ready");
    assert_selector(&mut cx, "flow-repo-card-implement");
    assert_selector(&mut cx, "flow-repo-card-delivery");
    assert_selector(&mut cx, "flow-repo-card-broken");
    assert_no_selector(&mut cx, "flow-repo-flows-empty");
    assert_no_selector(&mut cx, "flow-compose");
    assert_selector(&mut cx, "flow-repo-flows-new");

    // Re-rendering does not start the probe synchronously.
    for _ in 0..3 {
        draw(&mut cx);
    }
    assert_selector(&mut cx, "flow-repo-flows-facts-loading");
    assert_no_selector(&mut cx, "flow-repo-flows-facts-ready");

    wait_facts_ready(&mut cx);
    assert_selector(&mut cx, "flow-repo-flows-facts-ready");
    assert_no_selector(&mut cx, "flow-repo-flows-facts-loading");
    assert_no_selector(&mut cx, "flow-repo-flows-facts-error");
    assert_no_selector(&mut cx, "flow-repo-flows-non-git");
    for fact in [
        "root", "branch", "tree", "sync", "remote", "language", "commit",
    ] {
        assert_selector(&mut cx, &format!("flow-repo-flows-fact-{fact}"));
    }
    // With flows the strip stays compact: there is no README row at all.
    assert_no_selector(&mut cx, "flow-repo-flows-readme");
    assert_no_selector(&mut cx, "flow-repo-flows-readme-full");
    assert!(
        !any_label_contains(&mut cx, "First paragraph."),
        "a repository with flows shows no README row"
    );
    assert!(
        !any_label_contains(&mut cx, "TAIL_MARKER"),
        "the README text never reaches the compact strip"
    );

    // Real facts, inline, with no fixture or Warp Station claim. The old
    // "Repository facts" card head is gone; each pill/segment keeps its full
    // fact in the accessible label.
    for label in [
        "Branch: main",
        "Working tree: Clean",
        "Sync: No upstream",
        "Remote / owner: acme/widget · github.com",
        "Language / build: Rust · Cargo",
    ] {
        assert!(
            has_label(&mut cx, label),
            "the facts strip carries {label:?}; labels: {:?}",
            labels(&mut cx)
        );
    }
    assert!(
        !has_label(&mut cx, "Repository facts"),
        "the old big facts card is gone"
    );
    assert!(
        !any_label_contains(&mut cx, "Warp Station"),
        "the strip never claims its facts came from Warp Station: {:?}",
        labels(&mut cx)
    );
    assert_selector(&mut cx, "flow-repo-station");
    assert!(
        labels(&mut cx)
            .iter()
            .any(|label| label.starts_with("Last commit: ") && label.contains(" · probe")),
        "the last commit is the real one"
    );

    // D3 landing order: Needs you → Open in → Status → Flows.
    let needs_you = bounds(&mut cx, "flow-repo-needs-you").expect("the Needs you card is drawn");
    let open_in = bounds(&mut cx, "flow-repo-open-in").expect("the Open in card is drawn");
    let status = bounds(&mut cx, "flow-repo-status").expect("the Status card is drawn");
    let flows = bounds(&mut cx, "flow-repo-flows-cards").expect("the flow cards are drawn");
    assert!(
        needs_you.origin.y < open_in.origin.y
            && open_in.origin.y < status.origin.y
            && status.origin.y < flows.origin.y,
        "the body reads Needs you → Open in → Status → Flows: {:?}",
        [
            needs_you.origin.y,
            open_in.origin.y,
            status.origin.y,
            flows.origin.y
        ]
    );
    assert_selector(&mut cx, "flow-repo-station");
    assert_selector(&mut cx, "flow-repo-folder");
    assert!(
        has_label(&mut cx, "Needs you"),
        "the card is named in the app's word: {:?}",
        labels(&mut cx)
    );
    assert!(
        has_label(&mut cx, "Open in"),
        "the Open in card is named: {:?}",
        labels(&mut cx)
    );
    assert!(
        has_label(&mut cx, "Status"),
        "the facts strip is the Status reference: {:?}",
        labels(&mut cx)
    );
    assert!(
        has_label(&mut cx, "Nothing needs you · 3 flows · clean"),
        "a clean repository carries the same-shape sentence: {:?}",
        labels(&mut cx)
    );

    // Card content: name/id, counts, chip chain and problem state. The source
    // file stays in the accessible name, never as a visible row.
    assert!(has_label(&mut cx, &card_label(&implement)));
    assert!(has_label(&mut cx, &card_label(&delivery)));
    assert!(has_label(&mut cx, &card_label(&broken)));
    for name in ["implement", "delivery", "broken"] {
        assert!(has_label(&mut cx, name), "the card names {name}");
    }
    assert!(has_label(&mut cx, "15 steps · 5 gates"));
    assert!(has_label(&mut cx, "12 steps · 4 gates"));
    assert!(has_label(&mut cx, &delivery_chain));
    assert!(has_label(&mut cx, &chain_of(&implement)));
    assert!(any_label_contains(&mut cx, ".flow/workflow.toml"));
    assert!(any_label_contains(&mut cx, ".flow/delivery.toml"));
    assert!(any_label_contains(&mut cx, ".flow/broken.toml"));
    for key in ["implement", "delivery", "broken"] {
        assert_no_selector(&mut cx, &format!("flow-repo-card-{key}-file"));
    }
    assert_selector(&mut cx, "flow-repo-card-delivery-chain");
    let broken_problem = normalize(
        broken
            .problem
            .as_deref()
            .expect("the broken flow carries a problem"),
    );
    assert!(has_label(&mut cx, &format!("Problem: {broken_problem}")));
    assert_no_selector(&mut cx, "flow-repo-card-broken-meta");
    assert_no_selector(&mut cx, "flow-repo-card-broken-chain");

    // Accessible names: cards are real buttons.
    let buttons: Vec<String> = cx.update(|window, _| {
        window
            .find_all_by_role(gpui::Role::Button)
            .into_iter()
            .filter_map(|element| element.label().map(str::to_owned))
            .collect()
    });
    for flow in [&implement, &delivery, &broken] {
        assert!(
            buttons.contains(&card_label(flow)),
            "the card for {} is an accessible button: {buttons:?}",
            flow.label()
        );
    }
    assert_selector(&mut cx, "flow-repo-flows-new");
    let all = labels(&mut cx);
    assert!(
        !all.iter().any(|label| {
            let lower = label.to_lowercase();
            lower.contains("save flow") || lower.contains("edit flow")
        }),
        "cards carry no edit or save controls: {all:?}"
    );

    // Activating a card selects it and emits OpenFlow for the exact slot.
    click(&mut cx, "flow-repo-card-implement");
    assert_eq!(
        events(handle, &mut cx),
        vec![RepoFlowsEvent::OpenFlow {
            repo: repo.clone(),
            flow: Some(FlowRef::Legacy),
            path: implement.path.clone(),
        }]
    );
    assert_eq!(selected_flow(handle, &mut cx), Some(implement.path.clone()));
    assert!(has_label(
        &mut cx,
        &format!("{}, selected", card_label(&implement))
    ));
    click(&mut cx, "flow-repo-card-delivery");
    click(&mut cx, "flow-repo-card-broken");
    let recorded = events(handle, &mut cx);
    assert_eq!(recorded.len(), 3, "one OpenFlow per card activation");
    assert_eq!(
        recorded[1],
        RepoFlowsEvent::OpenFlow {
            repo: repo.clone(),
            flow: Some(FlowRef::Named("delivery".to_owned())),
            path: delivery.path.clone(),
        }
    );
    assert_eq!(
        recorded[2],
        RepoFlowsEvent::OpenFlow {
            repo: repo.clone(),
            flow: Some(FlowRef::Named("broken".to_owned())),
            path: broken.path.clone(),
        }
    );
    assert_eq!(selected_flow(handle, &mut cx), Some(broken.path.clone()));
    assert!(has_label(
        &mut cx,
        &format!("{}, selected", card_label(&broken))
    ));

    // The view is read-only: no flow file changed and no draft was requested.
    let flows_after: Vec<(PathBuf, Vec<u8>)> = scanned
        .flows
        .iter()
        .map(|flow| {
            (
                flow.path.clone(),
                fs::read(&flow.path).expect("the flow file reads"),
            )
        })
        .collect();
    assert_eq!(
        flows_before, flows_after,
        "activating cards never writes a flow file"
    );
    assert!(
        fake.attempts().is_empty(),
        "no Generate was requested in this probe"
    );

    // Render reads no README or flow file: changing both on disk without a
    // scan or facts refresh leaves the loaded strip and cards unchanged.
    fs::write(
        repo.join("README.md"),
        "# Changed on disk\n\nON_DISK_CHANGE_MARKER\n",
    )
    .expect("rewrite the readme");
    fs::write(&delivery.path, BROKEN).expect("break the flow on disk");
    draw(&mut cx);
    assert_selector(&mut cx, "flow-repo-flows-facts-ready");
    assert!(
        !any_label_contains(&mut cx, "ON_DISK_CHANGE_MARKER"),
        "render never reads the README from disk"
    );
    assert!(
        has_label(&mut cx, &delivery_chain),
        "cards render from the snapshot, not the flow files on disk"
    );
    assert_selector(&mut cx, "flow-repo-card-delivery");
}

// ---- Back to repositories event -------------------------------------------

#[gpui_kit::gpui::test]
fn back_to_repositories_emits_its_navigation_event(cx: &mut TestAppContext) {
    let scratch = Scratch::new("back-event");
    let repo = git_repo(
        &scratch,
        "repo",
        &[(FlowRef::Named("delivery".to_owned()), DELIVERY)],
        LONG_README,
        None,
    );
    let snapshot = store::scan(std::slice::from_ref(&repo));
    let fake = Arc::new(FakeAuthor::new());
    let (handle, mut cx) = open_view_host(cx, &snapshot, &repo, fake);
    wait_facts_ready(&mut cx);

    assert_selector(&mut cx, "flow-repo-flows-back");
    click(&mut cx, "flow-repo-flows-back");
    assert_eq!(
        events(handle, &mut cx),
        vec![RepoFlowsEvent::BackToRepositories],
        "the header link asks the parent to land on the Runs board"
    );
    // The view itself routes nothing and leaves its state alone.
    assert_selector(&mut cx, "flow-repo-flows");
    assert_selector(&mut cx, "flow-repo-card-delivery");
    assert_eq!(selected_flow(handle, &mut cx), None);
}

// ---- empty repository ------------------------------------------------------

#[gpui_kit::gpui::test]
fn empty_repository_auto_opens_the_composer_without_a_readme_section(cx: &mut TestAppContext) {
    let scratch = Scratch::new("empty");
    let repo = git_repo(&scratch, "empty", &[], LONG_README, None);
    let snapshot = store::scan(std::slice::from_ref(&repo));
    assert_eq!(
        snapshot
            .repo(&repo)
            .expect("the repository is scanned")
            .flow_count(),
        0
    );

    let fake = Arc::new(FakeAuthor::new());
    let (handle, mut cx) = open_view_host(cx, &snapshot, &repo, fake);

    // Zero flows: the composer starts expanded and focused-ready while the
    // facts are still loading; there is no fabricated card.
    assert_selector(&mut cx, "flow-repo-flows-header");
    assert_selector(&mut cx, "flow-repo-flows-back");
    assert!(
        has_label(&mut cx, "empty"),
        "the page title is the repo name"
    );
    assert!(has_label(&mut cx, "0 flows"));
    assert_selector(&mut cx, "flow-repo-flows-facts-loading");
    assert_selector(&mut cx, "flow-compose");
    assert_selector(&mut cx, "flow-repo-flows-compose");
    assert_selector(&mut cx, "flow-repo-flows-empty");
    assert!(has_label(
        &mut cx,
        "No flows yet. Create one from the default menu without an Agent."
    ));
    assert_selector(&mut cx, "flow-repo-create-default");
    assert_no_selector(&mut cx, "flow-repo-flows-cards");
    assert_no_selector(&mut cx, "flow-repo-flows-new");
    assert_no_selector(&mut cx, "flow-repo-card-delivery");
    assert!(composer_open(handle, &mut cx));
    assert_eq!(selected_flow(handle, &mut cx), None);

    wait_facts_ready(&mut cx);
    assert_selector(&mut cx, "flow-repo-flows-facts-ready");
    assert_no_selector(&mut cx, "flow-repo-flows-readme");
    assert_no_selector(&mut cx, "flow-repo-flows-readme-full");
    assert!(
        !any_label_contains(&mut cx, "TAIL_MARKER"),
        "no README text reaches the repository flow view"
    );
    assert!(!any_label_contains(&mut cx, "First paragraph."));
    assert!(has_label(&mut cx, "Branch: main"));
    // The composer stays open and the empty state stays honest.
    assert_selector(&mut cx, "flow-compose");
    assert_selector(&mut cx, "flow-repo-flows-empty");
    assert_no_selector(&mut cx, "flow-repo-flows-cards");
    let compose = bounds(&mut cx, "flow-repo-flows-compose").expect("the composer bounds");
    let empty = bounds(&mut cx, "flow-repo-flows-empty").expect("the no-flow line bounds");
    assert!(
        compose.origin.y < empty.origin.y,
        "the quiet No flows yet line sits under the composer"
    );
}

#[gpui_kit::gpui::test]
fn a_huge_readme_is_not_shown_and_leaves_the_composer_visible(cx: &mut TestAppContext) {
    let scratch = Scratch::new("huge-readme");
    let huge = (0..120)
        .map(|index| {
            format!(
                "## Section {index}\n\nThis paragraph has **bold** and `code`.\n\n\
                 - item {index}\n- item {}\n\n",
                index + 1
            )
        })
        .collect::<String>();
    let repo = git_repo(&scratch, "big-readme", &[], &huge, None);
    let snapshot = store::scan(std::slice::from_ref(&repo));
    let fake = Arc::new(FakeAuthor::new());
    let (_handle, mut cx) = open_view_host(cx, &snapshot, &repo, fake);
    wait_facts_ready(&mut cx);

    assert_no_selector(&mut cx, "flow-repo-flows-readme");
    assert_no_selector(&mut cx, "flow-repo-flows-readme-full");
    assert!(
        !any_label_contains(&mut cx, "Section 0"),
        "even a huge README is not painted in the repository view"
    );
    let compose = bounds(&mut cx, "flow-repo-flows-compose").expect("composer bounds");
    assert!(
        compose.origin.y + compose.size.height <= px(1200.),
        "the New flow composer stays in the viewport: {compose:?}"
    );
}

// ---- New flow placement and Cancel ----------------------------------------

#[gpui_kit::gpui::test]
fn new_flow_opens_the_composer_above_the_cards_and_cancel_closes_it(cx: &mut TestAppContext) {
    let scratch = Scratch::new("new-flow");
    let repo = git_repo(
        &scratch,
        "repo",
        &[(FlowRef::Named("delivery".to_owned()), DELIVERY)],
        LONG_README,
        None,
    );
    let snapshot = store::scan(std::slice::from_ref(&repo));
    let fake = Arc::new(FakeAuthor::new());
    let (handle, mut cx) = open_view_host(cx, &snapshot, &repo, fake.clone());
    wait_facts_ready(&mut cx);

    // With flows the composer is closed and the head offers New flow.
    assert_no_selector(&mut cx, "flow-compose");
    assert_selector(&mut cx, "flow-repo-flows-new");
    assert_selector(&mut cx, "flow-repo-card-delivery");
    assert!(!composer_open(handle, &mut cx));

    // New flow opens the composer above the cards; the cards stay visible.
    click(&mut cx, "flow-repo-flows-new");
    assert_selector(&mut cx, "flow-compose");
    assert_selector(&mut cx, "flow-repo-flows-compose");
    assert_no_selector(&mut cx, "flow-repo-flows-new");
    assert_selector(&mut cx, "flow-repo-card-delivery");
    assert!(composer_open(handle, &mut cx));
    let facts = bounds(&mut cx, "flow-repo-flows-facts").expect("the facts strip bounds");
    let compose = bounds(&mut cx, "flow-compose").expect("the composer bounds");
    let card = bounds(&mut cx, "flow-repo-card-delivery").expect("the card bounds");
    assert!(
        facts.origin.y < compose.origin.y,
        "the facts strip sits above the composer"
    );
    assert!(
        compose.origin.y < card.origin.y,
        "the composer is placed above the flow cards"
    );

    // Cancel closes the composer; New flow returns and the cards stay.
    click(&mut cx, "flow-compose-cancel");
    assert_no_selector(&mut cx, "flow-compose");
    assert_selector(&mut cx, "flow-repo-flows-new");
    assert_selector(&mut cx, "flow-repo-card-delivery");
    assert!(!composer_open(handle, &mut cx));
    assert!(
        events(handle, &mut cx).is_empty(),
        "closing the composer routes nothing"
    );
    assert!(fake.attempts().is_empty());
}

// ---- honest facts error ----------------------------------------------------

#[gpui_kit::gpui::test]
fn facts_error_is_honest_and_never_hides_the_cards_or_composer(cx: &mut TestAppContext) {
    let scratch = Scratch::new("facts-error");
    let repo = git_repo(
        &scratch,
        "vanishing",
        &[(FlowRef::Named("delivery".to_owned()), DELIVERY)],
        LONG_README,
        None,
    );
    let snapshot = store::scan(std::slice::from_ref(&repo));
    // The folder exists for the scan (so the cards are real) and is gone
    // before the background facts probe runs.
    fs::remove_dir_all(&repo).expect("remove the repository before probing");

    let fake = Arc::new(FakeAuthor::new());
    let (handle, mut cx) = open_view_host(cx, &snapshot, &repo, fake);
    assert_selector(&mut cx, "flow-repo-flows-facts-loading");
    assert_selector(&mut cx, "flow-repo-card-delivery");

    wait_facts_error(&mut cx);
    assert_selector(&mut cx, "flow-repo-flows-facts-error");
    assert_no_selector(&mut cx, "flow-repo-flows-facts-ready");
    assert_no_selector(&mut cx, "flow-repo-flows-readme");
    assert!(
        any_label_contains(&mut cx, "Repository details could not be read for"),
        "the error names the repository and what failed: {:?}",
        labels(&mut cx)
    );
    assert!(
        matches!(facts_state(handle, &mut cx), Some(FactsState::Error { .. })),
        "the provider reports an honest error state"
    );

    // Neither the cards nor New flow depend on facts.
    assert_selector(&mut cx, "flow-repo-card-delivery");
    click(&mut cx, "flow-repo-flows-new");
    assert_selector(&mut cx, "flow-compose");
    assert_selector(&mut cx, "flow-repo-card-delivery");
    assert!(composer_open(handle, &mut cx));
}

// ---- non-git folder --------------------------------------------------------

#[gpui_kit::gpui::test]
fn non_git_folder_reports_the_note_and_only_real_file_facts(cx: &mut TestAppContext) {
    let scratch = Scratch::new("non-git");
    let repo = plain_repo(
        &scratch,
        "plain",
        &[(FlowRef::Named("delivery".to_owned()), DELIVERY)],
        LONG_README,
    );
    let snapshot = store::scan(std::slice::from_ref(&repo));
    assert_eq!(
        snapshot
            .repo(&repo)
            .expect("the plain folder is scanned")
            .flow_count(),
        1,
        "flow discovery works for a non-git folder"
    );
    let fake = Arc::new(FakeAuthor::new());
    let (_handle, mut cx) = open_view_host(cx, &snapshot, &repo, fake);
    wait_facts_ready(&mut cx);

    assert_selector(&mut cx, "flow-repo-flows-non-git");
    assert!(
        any_label_contains(&mut cx, "not a git repository"),
        "a non-git folder carries the Add page's note"
    );
    for absent in ["branch", "tree", "sync", "remote", "commit"] {
        assert_no_selector(&mut cx, &format!("flow-repo-flows-fact-{absent}"));
    }
    assert_selector(&mut cx, "flow-repo-flows-fact-language");
    assert!(has_label(&mut cx, "Language / build: Rust · Cargo"));
    // It has a flow, so there is no README row at all; the card is real and
    // the station action stays reachable in the compact strip.
    assert_no_selector(&mut cx, "flow-repo-flows-readme");
    assert_no_selector(&mut cx, "flow-repo-flows-readme-full");
    assert_selector(&mut cx, "flow-repo-station");
    assert_selector(&mut cx, "flow-repo-card-delivery");
}

// ---- sync pill -------------------------------------------------------------

#[gpui_kit::gpui::test]
fn sync_pill_shows_meaningful_ahead_or_behind_state_only(cx: &mut TestAppContext) {
    let scratch = Scratch::new("sync-pill");
    let in_sync = git_repo(
        &scratch,
        "in-sync",
        &[(FlowRef::Named("delivery".to_owned()), DELIVERY)],
        LONG_README,
        None,
    );
    let ahead = git_repo(
        &scratch,
        "ahead",
        &[(FlowRef::Named("delivery".to_owned()), DELIVERY)],
        LONG_README,
        None,
    );
    // A local bare remote: `in-sync` is pushed and tracking, `ahead` has one
    // more committed file than its upstream.
    for (repo, bare_name) in [
        (&in_sync, "in-sync-origin.git"),
        (&ahead, "ahead-origin.git"),
    ] {
        let bare = scratch.root.join(bare_name);
        fs::create_dir_all(&bare).expect("bare folder");
        git(&bare, &["init", "--bare", "--quiet"]);
        git(
            repo,
            &[
                "remote",
                "add",
                "origin",
                bare.to_str().expect("the scratch path is UTF-8"),
            ],
        );
        git(repo, &["push", "--quiet", "-u", "origin", "main"]);
    }
    fs::write(ahead.join("NOTES.md"), "one commit ahead\n").expect("new file");
    git(&ahead, &["add", "NOTES.md"]);
    git(&ahead, &["commit", "--quiet", "-m", "one ahead"]);

    let snapshot = store::scan(&[in_sync.clone(), ahead.clone()]);
    let fake = Arc::new(FakeAuthor::new());
    let (handle, mut cx) = open_view_host(cx, &snapshot, &in_sync, fake);
    wait_facts_ready(&mut cx);
    assert!(has_label(&mut cx, "Branch: main"));
    assert!(has_label(&mut cx, "Working tree: Clean"));
    assert_no_selector(&mut cx, "flow-repo-flows-fact-sync");
    assert!(
        !any_label_contains(&mut cx, "Sync:"),
        "an in-sync repository has nothing meaningful to report"
    );

    show_repo(handle, &mut cx, &snapshot, &ahead);
    wait_facts_ready(&mut cx);
    assert_selector(&mut cx, "flow-repo-flows-fact-sync");
    assert!(
        has_label(&mut cx, "Sync: Ahead 1 commit"),
        "the ahead count is the real local tracking state: {:?}",
        labels(&mut cx)
    );
}

// ---- composer Added / Closed ----------------------------------------------

#[gpui_kit::gpui::test]
fn added_event_closes_the_composer_and_the_parent_refresh_shows_the_new_card(
    cx: &mut TestAppContext,
) {
    let scratch = Scratch::new("added");
    let repo = git_repo(
        &scratch,
        "repo",
        &[(FlowRef::Named("delivery".to_owned()), DELIVERY)],
        LONG_README,
        None,
    );
    let snapshot = store::scan(std::slice::from_ref(&repo));
    let fake = Arc::new(FakeAuthor::new());
    let (handle, mut cx) = open_view_host(cx, &snapshot, &repo, fake.clone());
    wait_facts_ready(&mut cx);
    click(&mut cx, "flow-repo-flows-new");
    assert_selector(&mut cx, "flow-compose");
    assert!(composer_open(handle, &mut cx));

    // The engine would have written the flow; the test writes the real file
    // and the parent rescans it.
    let new_ref = FlowRef::Named("reviewcheck".to_owned());
    let new_path = write_flow_file(&repo, &new_ref, REVIEWCHECK);
    let new_snapshot = store::scan(std::slice::from_ref(&repo));
    assert!(
        new_snapshot
            .repo(&repo)
            .expect("the repository is rescanned")
            .flows
            .iter()
            .any(|flow| flow.id.as_deref() == Some("reviewcheck"))
    );

    emit_compose_event(
        handle,
        &mut cx,
        FlowComposeEvent::Added {
            repo: repo.clone(),
            id: "reviewcheck".to_owned(),
            flow: new_ref.clone(),
            path: new_path.clone(),
        },
    );

    // Added closes/reset the composer and hands the parent the exact write.
    assert!(
        events(handle, &mut cx).contains(&RepoFlowsEvent::FlowAdded {
            repo: repo.clone(),
            id: "reviewcheck".to_owned(),
            flow: new_ref.clone(),
            path: new_path.clone(),
        }),
        "the view emits FlowAdded for the parent's scan: {:?}",
        events(handle, &mut cx)
    );
    assert_no_selector(&mut cx, "flow-compose");
    assert_selector(&mut cx, "flow-repo-flows-new");
    assert!(!composer_open(handle, &mut cx));
    assert_eq!(prompt_text(handle, &mut cx), "");
    assert_no_selector(&mut cx, "flow-repo-card-reviewcheck");
    assert!(
        fake.attempts().is_empty(),
        "the probe never generated a draft"
    );

    // The parent's refresh is what makes the new card appear; it appears at
    // once from the snapshot and stays closed.
    refresh(handle, &mut cx, &new_snapshot);
    assert_selector(&mut cx, "flow-repo-card-reviewcheck");
    assert!(has_label(&mut cx, "3 steps · 1 gate"));
    assert!(has_label(&mut cx, "plan → check → report"));
    assert!(any_label_contains(&mut cx, ".flow/reviewcheck.toml"));
    assert_no_selector(&mut cx, "flow-repo-card-reviewcheck-file");
    assert_selector(&mut cx, "flow-repo-card-reviewcheck-chain");
    assert_no_selector(&mut cx, "flow-compose");
    assert_selector(&mut cx, "flow-repo-card-delivery");
}

// ---- refresh retention and example/cancel ---------------------------------

#[gpui_kit::gpui::test]
fn snapshot_refresh_keeps_the_composer_prompt_and_example_and_cancel_resets_them(
    cx: &mut TestAppContext,
) {
    let scratch = Scratch::new("refresh");
    let repo = git_repo(
        &scratch,
        "repo",
        &[
            (FlowRef::Legacy, SHIPPED),
            (FlowRef::Named("delivery".to_owned()), DELIVERY),
            (FlowRef::Named("broken".to_owned()), BROKEN),
        ],
        LONG_README,
        None,
    );
    let snapshot = store::scan(std::slice::from_ref(&repo));
    let fake = Arc::new(FakeAuthor::new());
    let (handle, mut cx) = open_view_host(cx, &snapshot, &repo, fake.clone());
    wait_facts_ready(&mut cx);

    click(&mut cx, "flow-repo-flows-new");
    assert!(composer_open(handle, &mut cx));
    set_prompt(handle, &mut cx, "Check the release");
    select_example(handle, &mut cx, "repo / delivery");
    assert_eq!(
        example_label(handle, &mut cx).as_deref(),
        Some("repo / delivery"),
        "ExampleChanged mirrors the transient repo / flow label"
    );
    assert_eq!(
        composer_selected_label(handle, &mut cx).as_deref(),
        Some("repo / delivery")
    );
    assert_eq!(prompt_text(handle, &mut cx), "Check the release");
    assert_selector(&mut cx, "flow-repo-card-broken");

    // A same-repository scan refresh keeps the prompt, the example and the
    // open composer; it never resets them.
    refresh(handle, &mut cx, &snapshot);
    assert!(composer_open(handle, &mut cx));
    assert_selector(&mut cx, "flow-compose");
    assert_no_selector(&mut cx, "flow-repo-flows-new");
    assert_eq!(prompt_text(handle, &mut cx), "Check the release");
    assert_eq!(
        example_label(handle, &mut cx).as_deref(),
        Some("repo / delivery")
    );
    assert_eq!(
        composer_selected_label(handle, &mut cx).as_deref(),
        Some("repo / delivery")
    );
    assert!(fake.attempts().is_empty());

    // Cancel (the composer's Closed event) hides and resets the card.
    click(&mut cx, "flow-compose-cancel");
    assert_no_selector(&mut cx, "flow-compose");
    assert_selector(&mut cx, "flow-repo-flows-new");
    assert!(!composer_open(handle, &mut cx));
    assert_eq!(example_label(handle, &mut cx), None);
    assert_eq!(composer_selected_label(handle, &mut cx), None);
    assert_eq!(prompt_text(handle, &mut cx), "");

    // Reopening clears the old prompt and example and offers the design's
    // suggestion as a chip: the field starts empty, never pre-filled.
    click(&mut cx, "flow-repo-flows-new");
    assert_selector(&mut cx, "flow-compose");
    assert_eq!(prompt_text(handle, &mut cx), "");
    assert_selector(&mut cx, "flow-compose-suggestion");
    assert_eq!(example_label(handle, &mut cx), None);
    assert_selector(&mut cx, "flow-repo-card-broken");
}

// ---- repository switch and leave -------------------------------------------

#[gpui_kit::gpui::test]
fn switching_repositories_resets_and_auto_opens_for_a_no_flow_repository(cx: &mut TestAppContext) {
    let scratch = Scratch::new("switch");
    let with_flows = git_repo(
        &scratch,
        "with-flows",
        &[(FlowRef::Named("delivery".to_owned()), DELIVERY)],
        LONG_README,
        None,
    );
    let empty = git_repo(
        &scratch,
        "empty",
        &[],
        "# Empty Repository\n\nEMPTY_MARKER\n",
        None,
    );
    let snapshot = store::scan(&[with_flows.clone(), empty.clone()]);
    let delivery_path = snapshot
        .repo(&with_flows)
        .expect("with-flows is scanned")
        .flows
        .iter()
        .find(|flow| flow.id.as_deref() == Some("delivery"))
        .expect("delivery is scanned")
        .path
        .clone();
    let fake = Arc::new(FakeAuthor::new());
    let (handle, mut cx) = open_view_host(cx, &snapshot, &with_flows, fake.clone());
    wait_facts_ready(&mut cx);

    // Open the composer, type, choose an example and select a card.
    click(&mut cx, "flow-repo-flows-new");
    set_prompt(handle, &mut cx, "keep this prompt");
    select_example(handle, &mut cx, "with-flows / delivery");
    select_flow_for_probe(handle, &mut cx, &delivery_path);
    assert_eq!(
        example_label(handle, &mut cx).as_deref(),
        Some("with-flows / delivery")
    );
    assert_eq!(selected_flow(handle, &mut cx), Some(delivery_path.clone()));

    // Switching to the no-flow repository leaves the old state and auto-opens
    // the composer for the first flow.
    show_repo(handle, &mut cx, &snapshot, &empty);
    assert!(composer_open(handle, &mut cx));
    assert_selector(&mut cx, "flow-compose");
    assert_no_selector(&mut cx, "flow-repo-flows-new");
    assert_selector(&mut cx, "flow-repo-flows-empty");
    assert_no_selector(&mut cx, "flow-repo-flows-cards");
    assert_eq!(
        prompt_text(handle, &mut cx),
        "",
        "the old prompt is dropped and the design suggestion is offered as a chip, not a value"
    );
    assert_selector(&mut cx, "flow-compose-suggestion");
    assert_eq!(example_label(handle, &mut cx), None);
    assert_eq!(selected_flow(handle, &mut cx), None);
    assert!(
        matches!(
            facts_state(handle, &mut cx),
            Some(FactsState::Loading { .. })
        ),
        "the new repository's facts load from scratch"
    );
    wait_facts_ready(&mut cx);
    assert_no_selector(&mut cx, "flow-repo-flows-readme");
    assert_no_selector(&mut cx, "flow-repo-flows-readme-full");
    assert!(
        !any_label_contains(&mut cx, "EMPTY_MARKER"),
        "the README is not painted in the repository view"
    );
    assert_selector(&mut cx, "flow-repo-flows-empty");

    // Switching back to the repository with flows closes the composer again.
    show_repo(handle, &mut cx, &snapshot, &with_flows);
    wait_facts_ready(&mut cx);
    assert!(!composer_open(handle, &mut cx));
    assert_no_selector(&mut cx, "flow-compose");
    assert_selector(&mut cx, "flow-repo-flows-new");
    assert_selector(&mut cx, "flow-repo-card-delivery");
    assert_eq!(prompt_text(handle, &mut cx), "");
    assert_eq!(example_label(handle, &mut cx), None);
    assert_eq!(selected_flow(handle, &mut cx), None);

    // Leaving the repository resets an open, filled composer and the facts.
    click(&mut cx, "flow-repo-flows-new");
    set_prompt(handle, &mut cx, "left behind");
    select_example(handle, &mut cx, "with-flows / delivery");
    reset_view(handle, &mut cx);
    assert!(!composer_open(handle, &mut cx));
    assert_no_selector(&mut cx, "flow-compose");
    assert_eq!(prompt_text(handle, &mut cx), "");
    assert_eq!(example_label(handle, &mut cx), None);
    assert_eq!(selected_flow(handle, &mut cx), None);
    assert_eq!(facts_state(handle, &mut cx), None);
    assert!(fake.attempts().is_empty());
}

// ---- Repos list counts -----------------------------------------------------

static HOME_LOCK: Mutex<()> = Mutex::new(());

fn hold_home() -> MutexGuard<'static, ()> {
    HOME_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

#[gpui_kit::gpui::test]
fn repos_list_summary_and_rows_count_flows_not_the_legacy_gate_count(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let scratch = Scratch::new("list-counts");
    let home = scratch.root.join("home");
    fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: this probe binary has one HOME test and holds HOME_LOCK for its
    // whole scenario.
    unsafe { std::env::set_var("HOME", &home) };

    // repo-a: legacy shipped flow plus a named flow. Its legacy gate count is
    // 5; its flow count is 2.
    let repo_a = git_repo(
        &scratch,
        "repo-a",
        &[
            (FlowRef::Legacy, SHIPPED),
            (FlowRef::Named("delivery".to_owned()), DELIVERY),
        ],
        LONG_README,
        None,
    );
    // repo-b: one named flow and no legacy slot (legacy gate count 0, flow
    // count 1).
    let repo_b = git_repo(
        &scratch,
        "repo-b",
        &[(FlowRef::Named("delivery".to_owned()), DELIVERY)],
        LONG_README,
        None,
    );
    // repo-c: no flows at all.
    let repo_c = git_repo(&scratch, "repo-c", &[], LONG_README, None);

    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let host = Arc::new(AppHost::new());
    let mut page = None;
    let handle = cx.open_window(size(px(1500.), px(960.)), |window, cx| {
        let app = FlowApp::with_host(
            Launch {
                repos: vec![repo_a.clone(), repo_b.clone(), repo_c.clone()],
            },
            host,
            window,
            cx,
        );
        page = Some(cx.entity());
        app
    });
    let page = page.expect("the window entity exists");
    cx.update(|app| {
        page.update(app, |page, cx| {
            page.set_filter_for_probe(store::RunFilter::All, cx);
        });
    });
    let mut cx = VisualTestContext::from_window(handle.into(), cx);
    cx.update(|window, _| window.activate_window());

    // Wait for the window's first scan before reading the list.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        settle(&mut cx);
        let scanned = handle
            .read_with(&cx, |app, _| app.snapshot_for_probe().repos.len())
            .expect("the window is open");
        if scanned == 3 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the repository scan"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    click(&mut cx, "flow-rail-repos");
    assert_selector(&mut cx, "flow-list");

    let snapshot = handle
        .read_with(&cx, |app, _| app.snapshot_for_probe().clone())
        .expect("the window is open");
    assert_eq!(
        snapshot
            .repos
            .iter()
            .map(|repo| repo.flow_count())
            .sum::<usize>(),
        3,
        "the seeded repositories carry three flows in total"
    );
    assert_eq!(
        snapshot.repos.iter().map(|repo| repo.gates).sum::<usize>(),
        5,
        "the legacy gate count differs from the flow count, so the assertion is real"
    );

    // The focused Repos sidebar has no aggregate summary and no redundant
    // Repositories band header. Its scope is Warp Station's segmented control:
    // all four categories are always drawn, a zero count included.
    assert!(
        cx.debug_bounds("flow-list-summary").is_none(),
        "the Repos list has no summary line"
    );
    assert!(
        has_label(&mut cx, "All, 3"),
        "All keeps the active repository count as a separate badge: {:?}",
        labels(&mut cx)
    );
    for present in ["Repos with work, 0", "Favorites, 0", "Archive, 0"] {
        assert!(
            has_label(&mut cx, present),
            "the zero-count segment {present:?} stays drawn like Warp Station's"
        );
    }
    assert!(
        !has_label(&mut cx, "All 3"),
        "the count stays a separate badge outside the word"
    );
    assert!(
        cx.debug_bounds("flow-list-band-repositories").is_none(),
        "the Repositories band header is omitted when it is the only band"
    );
    assert!(has_label(&mut cx, "Sort repositories: Attention first"));

    // Each row's signal line reads the flow count from RepoView::flow_count(),
    // not the legacy gate count, and does not repeat "clean" on every row.
    let expected: Vec<String> = snapshot
        .repos
        .iter()
        .map(|repo| plural(repo.flow_count(), "flow"))
        .collect();
    for label in &expected {
        assert!(
            has_label(&mut cx, label),
            "the row signal {label:?} is on screen: {:?}",
            labels(&mut cx)
        );
    }
    assert!(expected.iter().any(|label| label.starts_with("2 flows")));
    assert!(expected.iter().any(|label| label.starts_with("1 flow")));
    assert!(expected.iter().any(|label| label.starts_with("0 flows")));
    assert!(
        expected.iter().all(|label| !label.contains("gate")),
        "no row counts gates any more: {expected:?}"
    );
}

// ---- whole-app Repos routes (Task 16) --------------------------------------

/// A committed issue folder under `repo` that the board's scan picks up, so a
/// repository row names a real run.
fn seed_demo_run(repo: &Path) {
    let issue = repo.join(".scratch/demo-run");
    fs::create_dir_all(issue.join("issues")).expect("issue folder");
    fs::write(
        issue.join("spec.md"),
        "---\nstatus: ready-for-agent\n---\n\n# A routed run\n\nBody.\n",
    )
    .expect("spec.md");
    fs::write(
        issue.join("run.md"),
        "---\nissue: demo-run\nworkflow: implement\nrevision: 1\nstatus: running\n\
         step: code\n---\n\n# Run\n\n## Log\n\n\
         | Step | Task | Attempt | Outcome | At |\n\
         | --- | --- | --- | --- | --- |\n\
         | code | 01 | 1 | done | 12:00 |\n",
    )
    .expect("run.md");
    fs::write(
        warp_flow_core::layout::pinned_workflow(&issue),
        "schema = 3\nname = \"implement\"\nrevision = 1\n\n[[step]]\nid = \"code\"\n\
         kind = \"harness\"\nskill = \"code\"\nper_task = true\n",
    )
    .expect("workflow.toml");
    fs::write(
        issue.join("issues/01-task.md"),
        "# 01: The one task\n\n**What to build:** a thing.\n**Blocked by:** None\n\
         **Status:** ready-for-agent\n**Category:** feature\n",
    )
    .expect("task file");
}

fn open_flow_app(
    cx: &mut TestAppContext,
    repos: Vec<PathBuf>,
    authoring: Arc<dyn Authoring>,
) -> WindowHandle<FlowApp> {
    let host = Arc::new(AppHost::new());
    let page_slot = std::rc::Rc::new(std::cell::RefCell::new(None));
    let slot = std::rc::Rc::clone(&page_slot);
    let handle = cx.open_window(size(px(1500.), px(960.)), move |window, cx| {
        let app = FlowApp::with_author(Launch { repos }, host, authoring, window, cx);
        *slot.borrow_mut() = Some(cx.entity());
        app
    });
    let page = page_slot
        .borrow_mut()
        .take()
        .expect("the window entity exists");
    cx.update(|app| {
        page.update(app, |page, cx| {
            page.set_filter_for_probe(store::RunFilter::All, cx);
        });
    });
    handle
}

fn wait_for_repo_count(handle: WindowHandle<FlowApp>, cx: &mut VisualTestContext, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        settle(cx);
        let scanned = handle
            .read_with(cx, |app, _| app.snapshot_for_probe().repos.len())
            .expect("the window is open");
        if scanned == count {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {count} scanned repositories"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_selector(cx: &mut VisualTestContext, name: &str, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        settle(cx);
        if bounds(cx, name).is_some() {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn app_screen(handle: WindowHandle<FlowApp>, cx: &mut VisualTestContext) -> Option<Screen> {
    handle
        .read_with(cx, |app, _| app.screen_for_probe())
        .expect("the window is open")
}

#[gpui_kit::gpui::test]
fn repos_default_is_the_flow_view_and_a_named_card_opens_detail_editor_and_back(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let scratch = Scratch::new("routes-card");
    let home = scratch.root.join("home");
    fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: this probe binary's HOME tests hold HOME_LOCK for their scenario.
    unsafe { std::env::set_var("HOME", &home) };
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = git_repo(
        &scratch,
        "repo-a",
        &[
            (FlowRef::Legacy, SHIPPED),
            (FlowRef::Named("delivery".to_owned()), DELIVERY),
        ],
        LONG_README,
        None,
    );
    let delivery_path = flow_path(&repo, &FlowRef::Named("delivery".to_owned()));
    let fake = Arc::new(FakeAuthor::new());
    let authoring: Arc<dyn Authoring> = fake.clone();
    let handle = open_flow_app(cx, vec![repo.clone()], authoring);
    let mut cx = VisualTestContext::from_window(handle.into(), cx);
    cx.update(|window, _| window.activate_window());
    wait_for_repo_count(handle, &mut cx, 1);

    click(&mut cx, "flow-rail-repos");
    click(&mut cx, "flow-repo-repo-a");
    assert_selector(&mut cx, "flow-repo-detail");
    assert_selector(&mut cx, "flow-repo-flows");
    assert_selector(&mut cx, "flow-repo-card-implement");
    assert_selector(&mut cx, "flow-repo-card-delivery");
    assert_no_selector(&mut cx, "flow-workflow-column");
    assert_no_selector(&mut cx, "flow-workflow");
    handle
        .read_with(&cx, |app, _| {
            assert_eq!(app.section_for_probe(), Section::Repos);
            assert_eq!(app.screen_for_probe(), Some(Screen::RepoFlows));
            assert_eq!(app.selected_repo_for_probe(), Some(repo.as_path()));
            assert_eq!(app.flow_route_for_probe(), None);
            assert_eq!(
                app.history_len_for_probe(),
                1,
                "entering Repos pushed the Runs view; selecting the row adds no entry"
            );
        })
        .expect("the window is open");
    assert!(
        fake.attempts().is_empty(),
        "opening Repos renders the flow view without starting an agent"
    );

    // A named flow card opens the flow-scoped editor directly for that exact
    // flow; Flow detail is no longer a separate stop in the chain.
    click(&mut cx, "flow-repo-card-delivery");
    assert_selector(&mut cx, "flow-workflow-column");
    assert_selector(&mut cx, "flow-workflow-flow");
    assert_selector(&mut cx, "flow-workflow-add");
    assert_selector(&mut cx, "flow-repo-detail");
    assert_selector(&mut cx, "flow-repo-back");
    assert_no_selector(&mut cx, "flow-flowdetail-page");
    let (edited_flow, edited_path, edited_identity) = handle
        .read_with(&cx, |app, cx| {
            let workflow = app.screens_for_probe().workflow_for_probe();
            let screen = workflow.read(cx);
            (
                screen.flow_for_probe(),
                screen.flow_path_for_probe(),
                screen.flow_identity_for_probe(),
            )
        })
        .expect("the window is open");
    assert_eq!(
        edited_flow,
        Some(FlowRef::Named("delivery".to_owned())),
        "the editor opened the named flow, not the legacy default"
    );
    assert_eq!(edited_path, Some(delivery_path.clone()));
    assert_eq!(edited_identity.as_deref(), Some("delivery"));

    // One page head for the flow-scoped editor (S5): Back names the repository
    // it returns to, the flow name is the one page-sized title, and the meta
    // line carries the counts and the revision the flow file records.
    assert!(
        has_label(&mut cx, "Back to repo-a"),
        "the Back names the repository it returns to: {:?}",
        labels(&mut cx)
    );
    assert!(
        !has_label(&mut cx, "Back to flows"),
        "the Back does not name a flow list the editor never opened: {:?}",
        labels(&mut cx)
    );
    assert!(
        has_label(&mut cx, "12 steps · 4 gates · revision 7"),
        "the head's meta names the counts and the flow's own revision: {:?}",
        labels(&mut cx)
    );
    assert!(
        !has_label(&mut cx, "Workflow diagram"),
        "the diagram is a flow's: {:?}",
        labels(&mut cx)
    );
    assert!(
        !any_label_contains(&mut cx, "workflow"),
        "`workflow` is not an on-screen word for the entity: {:?}",
        labels(&mut cx)
    );
    // One page-sized title: the head's title is the screen-title step and the
    // inspector's step name is a section title at a smaller size.
    let page_head = bounds(&mut cx, "flow-repo-head").expect("the editor's page head is drawn");
    let page_title = bounds(&mut cx, "flow-repo-title").expect("the page title is drawn");
    assert!(
        (f32::from(page_title.size.width) - f32::from(page_head.size.width)).abs() > 1.,
        "the title row shares the head with its actions, never the whole width"
    );
    handle
        .read_with(&cx, |app, _| {
            assert_eq!(app.screen_for_probe(), Some(Screen::Workflow));
            assert_eq!(
                app.flow_route_for_probe(),
                Some((
                    repo.clone(),
                    Some(FlowRef::Named("delivery".to_owned())),
                    delivery_path.clone()
                )),
                "the editor keeps the repository and the exact flow slot"
            );
            assert_eq!(app.history_len_for_probe(), 2);
        })
        .expect("the window is open");
    let selected_card = handle
        .read_with(&cx, |app, cx| {
            app.screens_for_probe()
                .repo_flows_for_probe()
                .expect("the flow view exists")
                .read(cx)
                .selected_flow()
                .map(Path::to_path_buf)
        })
        .expect("the window is open");
    assert_eq!(
        selected_card.as_deref(),
        Some(delivery_path.as_path()),
        "the card is selected behind the editor"
    );

    // Back from the editor returns to the repository flow view with the card
    // still selected; the pushed entry is consumed.
    click(&mut cx, "flow-back");
    assert_selector(&mut cx, "flow-repo-detail");
    assert_selector(&mut cx, "flow-repo-flows");
    assert_selector(&mut cx, "flow-repo-card-delivery");
    assert_no_selector(&mut cx, "flow-flowdetail-page");
    assert_no_selector(&mut cx, "flow-workflow-column");
    let selected = handle
        .read_with(&cx, |app, cx| {
            app.screens_for_probe()
                .repo_flows_for_probe()
                .expect("the flow view exists")
                .read(cx)
                .selected_flow()
                .map(Path::to_path_buf)
        })
        .expect("the window is open");
    assert_eq!(selected.as_deref(), Some(delivery_path.as_path()));
    handle
        .read_with(&cx, |app, _| {
            assert_eq!(app.section_for_probe(), Section::Repos);
            assert_eq!(app.screen_for_probe(), Some(Screen::RepoFlows));
            assert_eq!(app.flow_route_for_probe(), None);
            assert_eq!(app.history_len_for_probe(), 1);
            assert!(app.back_enabled_for_probe());
        })
        .expect("the window is open");
    // The remaining entry is the Runs board the rail left behind.
    click(&mut cx, "flow-back");
    assert_selector(&mut cx, "flow-board");
    handle
        .read_with(&cx, |app, _| {
            assert_eq!(app.section_for_probe(), Section::Runs);
            assert_eq!(app.history_len_for_probe(), 0);
            assert!(!app.back_enabled_for_probe());
        })
        .expect("the window is open");
    assert!(
        fake.attempts().is_empty(),
        "card, editor and Back start no agent"
    );
}

#[gpui_kit::gpui::test]
fn broken_and_deleted_flows_show_honest_detail_errors_and_refresh_on_scans(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let scratch = Scratch::new("routes-broken");
    let home = scratch.root.join("home");
    fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: this probe binary's HOME tests hold HOME_LOCK for their scenario.
    unsafe { std::env::set_var("HOME", &home) };
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = git_repo(
        &scratch,
        "repo-a",
        &[
            (FlowRef::Legacy, SHIPPED),
            (FlowRef::Named("delivery".to_owned()), DELIVERY),
            (FlowRef::Named("broken".to_owned()), BROKEN),
        ],
        LONG_README,
        None,
    );
    let delivery_path = flow_path(&repo, &FlowRef::Named("delivery".to_owned()));
    let fake = Arc::new(FakeAuthor::new());
    let authoring: Arc<dyn Authoring> = fake.clone();
    let handle = open_flow_app(cx, vec![repo.clone()], authoring);
    let mut cx = VisualTestContext::from_window(handle.into(), cx);
    cx.update(|window, _| window.activate_window());
    wait_for_repo_count(handle, &mut cx, 1);
    click(&mut cx, "flow-rail-repos");
    assert_selector(&mut cx, "flow-repo-card-broken");

    // A broken flow opens the editor's honest unreadable state directly,
    // never a fabricated graph or an edit control that could overwrite it.
    click(&mut cx, "flow-repo-card-broken");
    assert_selector(&mut cx, "flow-workflow-unreadable");
    assert_no_selector(&mut cx, "flow-workflow-add");
    assert_no_selector(&mut cx, "flow-workflow-save");
    assert_no_selector(&mut cx, "flow-flowdetail-page");
    assert_eq!(app_screen(handle, &mut cx), Some(Screen::Workflow));
    assert_eq!(
        handle
            .read_with(&cx, |app, _| app.flow_route_for_probe())
            .expect("the window is open"),
        Some((
            repo.clone(),
            Some(FlowRef::Named("broken".to_owned())),
            flow_path(&repo, &FlowRef::Named("broken".to_owned()))
        )),
        "the broken flow still keeps its exact slot identity"
    );
    click(&mut cx, "flow-back");
    assert_selector(&mut cx, "flow-repo-flows");
    assert_eq!(app_screen(handle, &mut cx), Some(Screen::RepoFlows));

    // A valid flow whose file is deleted while its scoped editor is open
    // degrades to the editor's honest unreadable state, never the previous
    // graph or a control that could overwrite the missing file.
    click(&mut cx, "flow-repo-card-delivery");
    assert_selector(&mut cx, "flow-workflow-column");
    assert_eq!(app_screen(handle, &mut cx), Some(Screen::Workflow));
    fs::remove_file(&delivery_path).expect("remove the named flow file");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        cx.executor()
            .advance_clock(store::POLL_INTERVAL + Duration::from_millis(1));
        settle(&mut cx);
        if bounds(&mut cx, "flow-workflow-unreadable").is_some() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the editor to reflect the deleted flow"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_selector(&mut cx, "flow-workflow-unreadable");
    assert_no_selector(&mut cx, "flow-workflow-add");
    assert_no_selector(&mut cx, "flow-workflow-save");
    assert_no_selector(&mut cx, "flow-workflow-step-0");
    assert_eq!(
        handle
            .read_with(&cx, |app, _| app.flow_route_for_probe())
            .expect("the window is open"),
        Some((
            repo.clone(),
            Some(FlowRef::Named("delivery".to_owned())),
            delivery_path.clone()
        )),
        "the editor route keeps the deleted flow's identity"
    );

    // Back returns to the flow view, whose scan-updated cards no longer include
    // the deleted flow.
    click(&mut cx, "flow-back");
    assert_selector(&mut cx, "flow-repo-flows");
    assert_no_selector(&mut cx, "flow-repo-card-delivery");
    assert_selector(&mut cx, "flow-repo-card-implement");
    assert_no_selector(&mut cx, "flow-flowdetail-page");
    assert!(fake.attempts().is_empty());
}

#[gpui_kit::gpui::test]
fn board_repo_navigation_empty_repo_composer_and_generate_use_the_injected_host(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let scratch = Scratch::new("routes-board-empty");
    let home = scratch.root.join("home");
    fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: this probe binary's HOME tests hold HOME_LOCK for their scenario.
    unsafe { std::env::set_var("HOME", &home) };
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo_a = git_repo(
        &scratch,
        "repo-a",
        &[
            (FlowRef::Legacy, SHIPPED),
            (FlowRef::Named("delivery".to_owned()), DELIVERY),
        ],
        LONG_README,
        None,
    );
    seed_demo_run(&repo_a);
    let repo_empty = git_repo(&scratch, "repo-empty", &[], LONG_README, None);
    let fake = Arc::new(FakeAuthor::new());
    let authoring: Arc<dyn Authoring> = fake.clone();
    let handle = open_flow_app(cx, vec![repo_a.clone(), repo_empty.clone()], authoring);
    let mut cx = VisualTestContext::from_window(handle.into(), cx);
    cx.update(|window, _| window.activate_window());
    wait_for_repo_count(handle, &mut cx, 2);
    wait_for_selector(&mut cx, "flow-card-repo-a-demo-run", "the seeded board run");

    // A repository name on the board opens its repository flow view, and Back
    // restores the board.
    click(&mut cx, "flow-board-repo-repo-a");
    assert_selector(&mut cx, "flow-repo-detail");
    assert_selector(&mut cx, "flow-repo-flows");
    assert_selector(&mut cx, "flow-repo-card-delivery");
    assert_no_selector(&mut cx, "flow-workflow-column");
    handle
        .read_with(&cx, |app, _| {
            assert_eq!(app.section_for_probe(), Section::Repos);
            assert_eq!(app.screen_for_probe(), Some(Screen::RepoFlows));
            assert_eq!(app.selected_repo_for_probe(), Some(repo_a.as_path()));
            assert_eq!(app.history_len_for_probe(), 1);
        })
        .expect("the window is open");
    click(&mut cx, "flow-back");
    assert_selector(&mut cx, "flow-board");
    handle
        .read_with(&cx, |app, _| {
            assert_eq!(app.section_for_probe(), Section::Runs);
            assert_eq!(app.screen_for_probe(), None);
            assert_eq!(app.history_len_for_probe(), 0);
        })
        .expect("the window is open");
    assert!(fake.attempts().is_empty());

    // Selecting a no-flow repository opens its flow view with the composer
    // expanded and its empty state honest.
    click(&mut cx, "flow-rail-repos");
    assert_selector(&mut cx, "flow-repo-card-delivery");
    click(&mut cx, "flow-repo-repo-empty");
    assert_selector(&mut cx, "flow-repo-flows");
    assert_selector(&mut cx, "flow-repo-flows-empty");
    assert_selector(&mut cx, "flow-repo-flows-compose");
    assert_selector(&mut cx, "flow-compose");
    assert_no_selector(&mut cx, "flow-repo-card-delivery");
    let composer_open = handle
        .read_with(&cx, |app, cx| {
            app.screens_for_probe()
                .repo_flows_for_probe()
                .expect("the flow view exists")
                .read(cx)
                .composer_open()
        })
        .expect("the window is open");
    assert!(composer_open, "the composer auto-opens for a no-flow repo");
    assert!(
        fake.attempts().is_empty(),
        "opening the composer starts no draft"
    );

    // Generate uses the injected authoring seam, never a live agent.
    let compose = handle
        .update(&mut cx, |app, _window, cx| {
            app.screens_for_probe()
                .repo_flows_for_probe()
                .expect("the flow view exists")
                .read(cx)
                .composer_for_probe()
                .clone()
        })
        .expect("the window is open");
    handle
        .update(&mut cx, |_app, window, cx| {
            compose.update(cx, |compose, cx| {
                compose.set_prompt("Draft a release flow", window, cx)
            });
        })
        .expect("the window is open");
    settle(&mut cx);
    assert_selector(&mut cx, "flow-compose-generate");
    click(&mut cx, "flow-compose-generate");
    let attempts = fake.attempts();
    assert_eq!(
        attempts.len(),
        1,
        "Generate asks the injected Authoring host exactly once"
    );
    assert_eq!(
        attempts[0].target, repo_empty,
        "the draft targets the selected repository"
    );
    assert_selector(&mut cx, "flow-compose-error");

    // Switching to a repository with flows resets the composer and shows its
    // cards again.
    click(&mut cx, "flow-repo-repo-a");
    assert_selector(&mut cx, "flow-repo-card-delivery");
    assert_no_selector(&mut cx, "flow-compose");
    assert_no_selector(&mut cx, "flow-repo-flows-empty");
}

#[gpui_kit::gpui::test]
fn flow_added_triggers_a_prompt_scan_so_the_new_card_appears(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let scratch = Scratch::new("routes-added");
    let home = scratch.root.join("home");
    fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: this probe binary's HOME tests hold HOME_LOCK for their scenario.
    unsafe { std::env::set_var("HOME", &home) };
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = git_repo(
        &scratch,
        "repo-a",
        &[(FlowRef::Named("delivery".to_owned()), DELIVERY)],
        LONG_README,
        None,
    );
    let fake = Arc::new(FakeAuthor::new());
    let authoring: Arc<dyn Authoring> = fake.clone();
    let handle = open_flow_app(cx, vec![repo.clone()], authoring);
    let mut cx = VisualTestContext::from_window(handle.into(), cx);
    cx.update(|window, _| window.activate_window());
    wait_for_repo_count(handle, &mut cx, 1);
    click(&mut cx, "flow-rail-repos");
    assert_selector(&mut cx, "flow-repo-card-delivery");
    assert_no_selector(&mut cx, "flow-repo-card-reviewcheck");

    // The new flow file is written through the engine; the composer emits
    // Added and the parent's prompt scan must make the card appear without
    // waiting for a poll tick.
    let new_ref = FlowRef::Named("reviewcheck".to_owned());
    let new_path = write_flow_file(&repo, &new_ref, REVIEWCHECK);
    let compose = handle
        .update(&mut cx, |app, _window, cx| {
            app.screens_for_probe()
                .repo_flows_for_probe()
                .expect("the flow view exists")
                .read(cx)
                .composer_for_probe()
                .clone()
        })
        .expect("the window is open");
    handle
        .update(&mut cx, |_app, _window, cx| {
            compose.update(cx, |_compose, cx| {
                cx.emit(FlowComposeEvent::Added {
                    repo: repo.clone(),
                    id: "reviewcheck".to_owned(),
                    flow: new_ref.clone(),
                    path: new_path.clone(),
                });
            });
        })
        .expect("the window is open");
    wait_for_selector(
        &mut cx,
        "flow-repo-card-reviewcheck",
        "the new flow card after FlowAdded",
    );
    assert_selector(&mut cx, "flow-repo-card-delivery");
    assert!(has_label(&mut cx, "3 steps · 1 gate"));
    assert!(any_label_contains(&mut cx, ".flow/reviewcheck.toml"));
    assert_no_selector(&mut cx, "flow-repo-card-reviewcheck-file");
    assert!(
        fake.attempts().is_empty(),
        "the parent's prompt scan started no authoring session"
    );
}

#[gpui_kit::gpui::test]
fn scan_refresh_preserves_the_open_composer_prompt_example_draft_and_selection(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let scratch = Scratch::new("routes-compose-refresh");
    let home = scratch.root.join("home");
    fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: this probe binary's HOME tests hold HOME_LOCK for their scenario.
    unsafe { std::env::set_var("HOME", &home) };
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = git_repo(
        &scratch,
        "repo-a",
        &[
            (FlowRef::Legacy, SHIPPED),
            (FlowRef::Named("delivery".to_owned()), DELIVERY),
        ],
        LONG_README,
        None,
    );
    let author = Arc::new(DraftAuthor::new());
    let authoring: Arc<dyn Authoring> = author.clone();
    let handle = open_flow_app(cx, vec![repo.clone()], authoring);
    let mut cx = VisualTestContext::from_window(handle.into(), cx);
    cx.update(|window, _| window.activate_window());
    wait_for_repo_count(handle, &mut cx, 1);
    click(&mut cx, "flow-rail-repos");
    click(&mut cx, "flow-repo-repo-a");
    assert_selector(&mut cx, "flow-repo-card-delivery");

    // "New flow" opens the composer above the cards and focuses the prompt;
    // the design's suggestion is seeded. Replacing it simulates the person
    // selecting/replacing the suggestion with their own request.
    click(&mut cx, "flow-repo-flows-new");
    assert_selector(&mut cx, "flow-compose");
    let compose = handle
        .update(&mut cx, |app, _window, cx| {
            app.screens_for_probe()
                .repo_flows_for_probe()
                .expect("the flow view exists")
                .read(cx)
                .composer_for_probe()
                .clone()
        })
        .expect("the window is open");
    assert_eq!(
        handle
            .read_with(&cx, |_, cx| compose
                .read(cx)
                .suggestion()
                .map(str::to_owned))
            .expect("the window is open")
            .as_deref(),
        Some("Add a docs flow based on implement, with no build gates."),
        "the suggestion is offered as a chip, not as the field's value"
    );
    assert_eq!(
        handle
            .read_with(&cx, |_, cx| compose.read(cx).prompt_text(cx))
            .expect("the window is open"),
        "",
        "the prompt starts empty"
    );
    handle
        .update(&mut cx, |_app, window, cx| {
            compose.update(cx, |compose, cx| {
                compose.set_prompt("Draft a release flow", window, cx)
            });
        })
        .expect("the window is open");
    draw(&mut cx);
    assert_eq!(
        handle
            .read_with(&cx, |_, cx| compose.read(cx).prompt_text(cx))
            .expect("the window is open"),
        "Draft a release flow"
    );

    // Pick the real existing delivery flow as the example.
    click(&mut cx, "flow-compose-example-trigger");
    let key = handle
        .read_with(&cx, |_, cx| {
            compose
                .read(cx)
                .examples()
                .iter()
                .find(|example| example.label() == "repo-a / delivery")
                .expect("the delivery flow is an example")
                .key()
                .to_owned()
        })
        .expect("the window is open");
    click(&mut cx, &format!("flow-compose-example-view-{key}"));
    click(&mut cx, "flow-compose-preview-use");
    assert_eq!(
        handle
            .read_with(&cx, |_, cx| compose.read(cx).selected_label())
            .expect("the window is open")
            .as_deref(),
        Some("repo-a / delivery")
    );

    click(&mut cx, "flow-compose-generate");
    author.finish(&repo, draft_review());
    for _ in 0..10 {
        cx.executor()
            .advance_clock(AUTHOR_POLL_INTERVAL + Duration::from_millis(1));
        settle(&mut cx);
        if bounds(&mut cx, "flow-compose-draft").is_some() {
            break;
        }
    }
    assert_selector(&mut cx, "flow-compose-draft");
    assert_eq!(
        handle
            .read_with(&cx, |_, cx| {
                compose
                    .read(cx)
                    .draft()
                    .map(|draft| draft.workflow.name.clone())
            })
            .expect("the window is open")
            .as_deref(),
        Some("reviewcheck")
    );

    // A real scan refresh (a new flow file appears) must keep the prompt, the
    // example selection, the ready draft and the selected repository.
    let extra_ref = FlowRef::Named("extra".to_owned());
    write_flow_file(
        &repo,
        &extra_ref,
        &REVIEWCHECK.replace("reviewcheck", "extra"),
    );
    cx.executor()
        .advance_clock(store::POLL_INTERVAL + Duration::from_millis(1));
    wait_for_selector(&mut cx, "flow-repo-card-extra", "the scan-refreshed card");
    assert_selector(&mut cx, "flow-compose");
    assert_selector(&mut cx, "flow-compose-draft");
    assert_eq!(
        handle
            .read_with(&cx, |_, cx| compose.read(cx).prompt_text(cx))
            .expect("the window is open"),
        "Draft a release flow",
        "the scan refresh keeps the typed prompt"
    );
    assert_eq!(
        handle
            .read_with(&cx, |_, cx| compose.read(cx).selected_label())
            .expect("the window is open")
            .as_deref(),
        Some("repo-a / delivery"),
        "the scan refresh keeps the selected example"
    );
    assert_eq!(
        handle
            .read_with(&cx, |_, cx| {
                compose
                    .read(cx)
                    .draft()
                    .map(|draft| draft.workflow.name.clone())
            })
            .expect("the window is open")
            .as_deref(),
        Some("reviewcheck"),
        "the scan refresh keeps the ready draft"
    );
    assert_eq!(
        handle
            .read_with(&cx, |app, _| app
                .selected_repo_for_probe()
                .map(Path::to_path_buf))
            .expect("the window is open"),
        Some(repo),
        "the scan refresh keeps the selected repository"
    );
}

#[gpui_kit::gpui::test]
fn flow_editor_route_and_card_selection_survive_a_scan_refresh(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let scratch = Scratch::new("routes-detail-refresh");
    let home = scratch.root.join("home");
    fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: this probe binary's HOME tests hold HOME_LOCK for their scenario.
    unsafe { std::env::set_var("HOME", &home) };
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = git_repo(
        &scratch,
        "repo-a",
        &[
            (FlowRef::Legacy, SHIPPED),
            (FlowRef::Named("delivery".to_owned()), DELIVERY),
        ],
        LONG_README,
        None,
    );
    let delivery_path = flow_path(&repo, &FlowRef::Named("delivery".to_owned()));
    let fake = Arc::new(FakeAuthor::new());
    let authoring: Arc<dyn Authoring> = fake.clone();
    let handle = open_flow_app(cx, vec![repo.clone()], authoring);
    let mut cx = VisualTestContext::from_window(handle.into(), cx);
    cx.update(|window, _| window.activate_window());
    wait_for_repo_count(handle, &mut cx, 1);
    click(&mut cx, "flow-rail-repos");
    click(&mut cx, "flow-repo-card-delivery");
    assert_selector(&mut cx, "flow-workflow-column");

    // Change the store with a real scan while the flow-scoped editor stays
    // open: the route and the selected card behind it must survive.
    let extra_ref = FlowRef::Named("extra".to_owned());
    write_flow_file(
        &repo,
        &extra_ref,
        &REVIEWCHECK.replace("reviewcheck", "extra"),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        cx.executor()
            .advance_clock(store::POLL_INTERVAL + Duration::from_millis(1));
        settle(&mut cx);
        let flows = handle
            .read_with(&cx, |app, _| {
                app.snapshot_for_probe()
                    .repo(&repo)
                    .map(|view| view.flows.len())
                    .unwrap_or(0)
            })
            .expect("the window is open");
        if flows == 3 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the scan to carry the new flow"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    assert_selector(&mut cx, "flow-workflow-column");
    assert_selector(&mut cx, "flow-repo-back");
    assert_eq!(app_screen(handle, &mut cx), Some(Screen::Workflow));
    assert_eq!(
        handle
            .read_with(&cx, |app, _| app.flow_route_for_probe())
            .expect("the window is open"),
        Some((
            repo.clone(),
            Some(FlowRef::Named("delivery".to_owned())),
            delivery_path.clone()
        )),
        "the scan keeps the repository and flow identity"
    );

    // Back returns to the flow view with the old card still selected and the
    // new card present from the same scan.
    click(&mut cx, "flow-back");
    assert_selector(&mut cx, "flow-repo-card-extra");
    let selected = handle
        .read_with(&cx, |app, cx| {
            app.screens_for_probe()
                .repo_flows_for_probe()
                .expect("the flow view exists")
                .read(cx)
                .selected_flow()
                .map(Path::to_path_buf)
        })
        .expect("the window is open");
    assert_eq!(
        selected.as_deref(),
        Some(delivery_path.as_path()),
        "the selected card survives the scan"
    );
    assert!(fake.attempts().is_empty());
}

#[gpui_kit::gpui::test]
fn back_to_repositories_and_all_repos_open_the_runs_board_and_back_restores(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let scratch = Scratch::new("routes-back-board");
    let home = scratch.root.join("home");
    fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: this probe binary's HOME tests hold HOME_LOCK for their scenario.
    unsafe { std::env::set_var("HOME", &home) };
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo_a = git_repo(
        &scratch,
        "repo-a",
        &[(FlowRef::Named("delivery".to_owned()), DELIVERY)],
        LONG_README,
        None,
    );
    let repo_b = git_repo(
        &scratch,
        "repo-b",
        &[(FlowRef::Named("delivery".to_owned()), DELIVERY)],
        LONG_README,
        None,
    );
    let fake = Arc::new(FakeAuthor::new());
    let authoring: Arc<dyn Authoring> = fake.clone();
    let handle = open_flow_app(cx, vec![repo_a.clone(), repo_b.clone()], authoring);
    let mut cx = VisualTestContext::from_window(handle.into(), cx);
    cx.update(|window, _| window.activate_window());
    wait_for_repo_count(handle, &mut cx, 2);

    // Enter Repos and select one repository: the repository flow view shows.
    click(&mut cx, "flow-rail-repos");
    assert!(
        cx.debug_bounds("flow-repo-all").is_none(),
        "the Repositories list has no All Repos row"
    );
    click(&mut cx, "flow-repo-repo-a");
    assert_selector(&mut cx, "flow-repo-flows");
    assert_selector(&mut cx, "flow-repo-card-delivery");
    handle
        .read_with(&cx, |app, _| {
            assert_eq!(app.section_for_probe(), Section::Repos);
            assert_eq!(app.screen_for_probe(), Some(Screen::RepoFlows));
            assert_eq!(app.selected_repo_for_probe(), Some(repo_a.as_path()));
            assert_eq!(app.history_len_for_probe(), 1);
        })
        .expect("the window is open");

    // Back to repositories in the view's own header lands on the Runs board
    // with All Repos scope and pushes the view it leaves once.
    click(&mut cx, "flow-repo-flows-back");
    assert_selector(&mut cx, "flow-board");
    assert_selector(&mut cx, "flow-runs-all");
    handle
        .read_with(&cx, |app, _| {
            assert_eq!(app.section_for_probe(), Section::Runs);
            assert_eq!(app.screen_for_probe(), None);
            assert_eq!(app.selected_run_for_probe(), None);
            assert_eq!(app.selected_repo_for_probe(), None);
            assert_eq!(app.flow_route_for_probe(), None);
            assert_eq!(app.history_len_for_probe(), 2);
        })
        .expect("the window is open");

    // The title-bar Back restores the repository flow view and its card.
    click(&mut cx, "flow-back");
    assert_selector(&mut cx, "flow-repo-flows");
    assert_selector(&mut cx, "flow-repo-card-delivery");
    handle
        .read_with(&cx, |app, _| {
            assert_eq!(app.section_for_probe(), Section::Repos);
            assert_eq!(app.screen_for_probe(), Some(Screen::RepoFlows));
            assert_eq!(app.selected_repo_for_probe(), Some(repo_a.as_path()));
            assert_eq!(app.history_len_for_probe(), 1);
        })
        .expect("the window is open");

    // The Runs list's own All Repos row is a scope change in the Runs section:
    // it puts one entry on the Back stack, so Back returns to the previous
    // scope, and it does not leave the section.
    click(&mut cx, "flow-rail-runs");
    assert_selector(&mut cx, "flow-board");
    let before = handle
        .read_with(&cx, |app, _| app.history_len_for_probe())
        .expect("the window is open");
    click(&mut cx, "flow-runs-all");
    assert_selector(&mut cx, "flow-board");
    handle
        .read_with(&cx, |app, _| {
            assert_eq!(app.section_for_probe(), Section::Runs);
            assert_eq!(app.screen_for_probe(), None);
            assert_eq!(app.selected_repo_for_probe(), None);
            assert_eq!(app.history_len_for_probe(), before + 1);
        })
        .expect("the window is open");
    // Back undoes the scope move: the Runs board returns to repo-a's scope.
    click(&mut cx, "flow-back");
    assert_selector(&mut cx, "flow-board");
    handle
        .read_with(&cx, |app, _| {
            assert_eq!(app.section_for_probe(), Section::Runs);
            assert_eq!(app.selected_repo_for_probe(), Some(repo_a.as_path()));
            assert_eq!(app.history_len_for_probe(), before);
        })
        .expect("the window is open");
    assert!(
        fake.attempts().is_empty(),
        "the navigation probes started no authoring session"
    );
}

// ---- Needs you (D3): the repository landing grows an attention card -------

/// One attention row the landing shows: a waiting/blocked run, or the dirty
/// working tree.
#[derive(Clone, Debug, PartialEq, Eq)]
struct NeedsYouRow {
    run: Option<warp_flow::store::RunKey>,
    text: String,
    clickable: bool,
}

/// The pure landing model, independent of GPUI. Reads the same predicate the
/// list row and the board lane use (`Column::is_attention`) and returns the
/// rows in store order, followed by the dirty row when the tree is dirty.
fn needs_you_rows(repo: &warp_flow::store::RepoView) -> Vec<NeedsYouRow> {
    let mut rows = Vec::new();
    for run in &repo.runs {
        if !run.column.is_attention() {
            continue;
        }
        let (step, _) = run.current_step_and_task();
        let age = run
            .age()
            .or_else(|| store::age_words(run.updated))
            .unwrap_or_else(|| "now".to_owned());
        rows.push(NeedsYouRow {
            run: Some(warp_flow::store::RunKey {
                repo: repo.path.clone(),
                id: run.key.id.clone(),
            }),
            text: format!("{} · {step} · {age}", run.title),
            clickable: true,
        });
    }
    if repo.dirty {
        rows.push(NeedsYouRow {
            run: None,
            text: "uncommitted changes".to_owned(),
            clickable: false,
        });
    }
    rows
}

/// The `Nothing needs you` sentence in the approved shape: attention word ·
/// flow count · tree word.
fn nothing_needs_you(flows: usize, dirty: bool) -> String {
    format!(
        "Nothing needs you · {} · {}",
        plural(flows, "flow"),
        if dirty { "uncommitted" } else { "clean" }
    )
}

/// A seeded repository where the run is waiting on a person.
fn seed_waiting_run(repo: &Path) {
    let issue = repo.join(".scratch/waiting-run");
    fs::create_dir_all(issue.join("issues")).expect("issue folder");
    fs::write(
        issue.join("spec.md"),
        "---\nstatus: ready-for-agent\n---\n\n# A waiting run\n\nBody.\n",
    )
    .expect("spec.md");
    fs::write(
        issue.join("run.md"),
        "---\nissue: waiting-run\nworkflow: implement\nrevision: 1\nstatus: waiting\n\
         step: approve-plan\n---\n\n# Run\n\n## Log\n\n\
         | Step | Task | Attempt | Outcome | At |\n\
         | --- | --- | --- | --- | --- |\n\
         | approve-plan | 01 | 1 | question | 12:00 |\n",
    )
    .expect("run.md");
    fs::write(
        warp_flow_core::layout::pinned_workflow(&issue),
        "schema = 3\nname = \"implement\"\nrevision = 1\n\n[[step]]\nid = \"approve-plan\"\n\
         kind = \"question\"\n",
    )
    .expect("workflow.toml");
    fs::write(
        issue.join("issues/01-task.md"),
        "# 01: The one task\n\n**What to build:** a thing.\n**Blocked by:** None\n\
         **Status:** ready-for-agent\n**Category:** feature\n",
    )
    .expect("task file");
}

#[test]
fn needs_you_rows_use_the_attention_predicate_and_the_one_sentence() {
    let scratch = Scratch::new("needs-you-model");
    let repo_dir = scratch.root.join("model-repo");
    fs::create_dir_all(&repo_dir).expect("repo dir");
    seed_waiting_run(&repo_dir);
    seed_demo_run(&repo_dir);
    let snapshot = store::scan(std::slice::from_ref(&repo_dir));
    let view = snapshot.repo(&repo_dir).expect("the repo is scanned");

    // The waiting run is the first row, named `title · step · age`, and its
    // key points at the run the row opens.
    let rows = needs_you_rows(view);
    assert!(!rows.is_empty(), "a waiting run needs a person");
    let first = &rows[0];
    assert!(first.clickable, "a run row is a button");
    assert_eq!(
        first.run.as_ref().map(|key| key.id.as_str()),
        Some("waiting-run"),
        "the row names the waiting run"
    );
    let parts: Vec<&str> = first.text.split(" · ").collect();
    assert_eq!(
        parts.len(),
        3,
        "rows read title · step · age: {:?}",
        first.text
    );
    assert_eq!(
        parts[1], "approve-plan",
        "the step is the run's current step"
    );

    // A clean repository with only landed runs has no rows; the sentence says
    // so in the same shape and the count uses the one plural rule.
    let mut clean = view.clone();
    clean
        .runs
        .retain(|run| run.column == warp_flow::store::Column::Merged);
    clean.dirty = false;
    assert!(
        needs_you_rows(&clean).is_empty(),
        "landed and running runs need nobody"
    );
    assert_eq!(
        nothing_needs_you(clean.flow_count(), clean.dirty),
        format!(
            "Nothing needs you · {} · clean",
            plural(clean.flow_count(), "flow")
        )
    );
    assert_eq!(
        nothing_needs_you(1, false),
        "Nothing needs you · 1 flow · clean"
    );
    assert_eq!(
        nothing_needs_you(3, true),
        "Nothing needs you · 3 flows · uncommitted"
    );

    // A dirty tree adds the `uncommitted changes` row, after the runs, and it
    // is not a run row: no key and no button.
    let mut dirty = view.clone();
    dirty
        .runs
        .retain(|run| run.column == warp_flow::store::Column::Merged);
    dirty.dirty = true;
    let dirty_rows = needs_you_rows(&dirty);
    assert_eq!(dirty_rows.len(), 1);
    assert_eq!(dirty_rows[0].text, "uncommitted changes");
    assert!(!dirty_rows[0].clickable, "the dirty row opens no run");
    assert!(dirty_rows[0].run.is_none());
}

#[gpui_kit::gpui::test]
fn a_waiting_run_needs_you_and_its_row_opens_the_run_and_back_returns_to_the_repo(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let scratch = Scratch::new("needs-you-landing");
    let home = scratch.root.join("home");
    fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: this probe binary's HOME tests hold HOME_LOCK for their scenario.
    unsafe { std::env::set_var("HOME", &home) };
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = git_repo(
        &scratch,
        "repo-a",
        &[(FlowRef::Named("delivery".to_owned()), DELIVERY)],
        LONG_README,
        None,
    );
    seed_waiting_run(&repo);
    let fake = Arc::new(FakeAuthor::new());
    let authoring: Arc<dyn Authoring> = fake.clone();
    let handle = open_flow_app(cx, vec![repo.clone()], authoring);
    let mut cx = VisualTestContext::from_window(handle.into(), cx);
    cx.update(|window, _| window.activate_window());
    wait_for_repo_count(handle, &mut cx, 1);

    click(&mut cx, "flow-rail-repos");
    click(&mut cx, "flow-repo-repo-a");
    assert_selector(&mut cx, "flow-repo-flows");
    assert_selector(&mut cx, "flow-repo-needs-you");
    assert_selector(&mut cx, "flow-repo-card-delivery");
    assert_selector(&mut cx, "flow-repo-card-needs-you-waiting-run");
    assert_selector(&mut cx, "flow-repo-needs-you-dirty");
    assert!(
        has_label(&mut cx, "uncommitted changes"),
        "a dirty working tree adds the uncommitted changes row: {:?}",
        labels(&mut cx)
    );
    assert!(
        !has_label(&mut cx, "Nothing needs you · 1 flow · clean"),
        "a repository with a waiting run does not claim it is clean: {:?}",
        labels(&mut cx)
    );
    // The row names the run: `title · step · age`, title carried by the run
    // heading the store read from spec.md.
    let scanned = handle
        .read_with(&cx, |app, _| {
            let view = app
                .snapshot_for_probe()
                .repo(&repo)
                .expect("the repo is scanned");
            let run = view
                .runs
                .iter()
                .find(|run| run.key.id == "waiting-run")
                .expect("the waiting run is scanned");
            (
                run.title.clone(),
                run.current_step_and_task().0,
                run.age().unwrap_or_else(|| "now".to_owned()),
            )
        })
        .expect("the window is open");
    assert_eq!(scanned.1, "approve-plan", "the run waits at approve-plan");
    let expected = format!("Open {}, {}, {}", scanned.0, scanned.1, scanned.2);
    assert!(
        has_label(&mut cx, &expected),
        "the Needs you row is a button named {expected:?}: {:?}",
        labels(&mut cx)
    );
    let before = handle
        .read_with(&cx, |app, _| app.history_len_for_probe())
        .expect("the window is open");

    click(&mut cx, "flow-repo-card-needs-you-waiting-run");
    assert_selector(&mut cx, "flow-run");
    handle
        .read_with(&cx, |app, _| {
            assert_eq!(app.section_for_probe(), Section::Runs);
            assert_eq!(app.screen_for_probe(), Some(Screen::Run));
            assert_eq!(
                app.selected_run_for_probe().map(|key| key.id.as_str()),
                Some("waiting-run"),
                "the row opened that run"
            );
            assert_eq!(
                app.history_len_for_probe(),
                before + 1,
                "opening the run pushed one entry"
            );
        })
        .expect("the window is open");

    // Back returns to the repository landing, not the board.
    click(&mut cx, "flow-back");
    assert_selector(&mut cx, "flow-repo-flows");
    assert_selector(&mut cx, "flow-repo-needs-you");
    assert_selector(&mut cx, "flow-repo-card-delivery");
    handle
        .read_with(&cx, |app, _| {
            assert_eq!(app.section_for_probe(), Section::Repos);
            assert_eq!(app.screen_for_probe(), Some(Screen::RepoFlows));
            assert_eq!(app.selected_repo_for_probe(), Some(repo.as_path()));
            assert_eq!(app.history_len_for_probe(), before);
        })
        .expect("the window is open");

    // The list row's attention counts are now answered by the page: the row
    // says `1 waiting`, and the page names that run.
    assert!(
        fake.attempts().is_empty(),
        "the Needs you row and its run started no authoring session"
    );
}

#[gpui_kit::gpui::test]
fn a_clean_repository_says_nothing_needs_you_in_the_same_shape(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let scratch = Scratch::new("needs-you-clean");
    let home = scratch.root.join("home");
    fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: this probe binary's HOME tests hold HOME_LOCK for their scenario.
    unsafe { std::env::set_var("HOME", &home) };
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = git_repo(
        &scratch,
        "repo-a",
        &[(FlowRef::Named("delivery".to_owned()), DELIVERY)],
        LONG_README,
        None,
    );
    let fake = Arc::new(FakeAuthor::new());
    let authoring: Arc<dyn Authoring> = fake.clone();
    let handle = open_flow_app(cx, vec![repo.clone()], authoring);
    let mut cx = VisualTestContext::from_window(handle.into(), cx);
    cx.update(|window, _| window.activate_window());
    wait_for_repo_count(handle, &mut cx, 1);

    click(&mut cx, "flow-rail-repos");
    click(&mut cx, "flow-repo-repo-a");
    assert_selector(&mut cx, "flow-repo-needs-you");
    assert_selector(&mut cx, "flow-repo-card-delivery");
    assert!(
        has_label(&mut cx, "Nothing needs you · 1 flow · clean"),
        "a clean repository says so in the approved shape: {:?}",
        labels(&mut cx)
    );
    assert_no_selector(&mut cx, "flow-repo-needs-you-dirty");
    assert_no_selector(&mut cx, "flow-repo-card-needs-you-delivery");
    // The composer and empty-flow behavior do not depend on the card: a
    // zero-flow repository still opens the composer with the quiet line.
    assert_no_selector(&mut cx, "flow-repo-flows-empty");
}

#[gpui_kit::gpui::test]
fn open_in_station_is_one_name_in_the_row_menu_and_the_repo_page(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let scratch = Scratch::new("one-open-in-name");
    let home = scratch.root.join("home");
    fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: this probe binary's HOME tests hold HOME_LOCK for their scenario.
    unsafe { std::env::set_var("HOME", &home) };
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = git_repo(
        &scratch,
        "repo-a",
        &[(FlowRef::Named("delivery".to_owned()), DELIVERY)],
        LONG_README,
        None,
    );
    let fake = Arc::new(FakeAuthor::new());
    let authoring: Arc<dyn Authoring> = fake.clone();
    let handle = open_flow_app(cx, vec![repo.clone()], authoring);
    let mut cx = VisualTestContext::from_window(handle.into(), cx);
    cx.update(|window, _| window.activate_window());
    wait_for_repo_count(handle, &mut cx, 1);

    click(&mut cx, "flow-rail-repos");
    // Suppress the launch side effect: the menu row deep-links through the
    // real open path, so the probe never presses it; it reads the label.
    let row = bounds(&mut cx, "flow-repo-repo-a").expect("the repository row");
    let center = Point {
        x: row.origin.x + row.size.width / 2.,
        y: row.origin.y + row.size.height / 2.,
    };
    cx.simulate_mouse_down(center, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(center, MouseButton::Right, Modifiers::default());
    settle(&mut cx);
    assert_selector(&mut cx, "flow-repo-menu");
    // The row menu's Open in verb is the same name the repository page's
    // Open in card uses: one label in the source, one visible word on screen.
    assert_selector(&mut cx, "flow-repo-menu-open-station");
    assert!(
        !any_label_contains(&mut cx, "Open in Warp Station"),
        "the old two-name wording is gone: {:?}",
        labels(&mut cx)
    );
    // Escape closes the menu, then the page's Open in card carries the same
    // label as a button.
    cx.simulate_keystrokes("escape");
    settle(&mut cx);
    click(&mut cx, "flow-repo-repo-a");
    assert_selector(&mut cx, "flow-repo-flows");
    assert!(
        has_label(&mut cx, "Open in Station"),
        "the page's Open in card uses the one name: {:?}",
        labels(&mut cx)
    );
    assert!(
        !any_label_contains(&mut cx, "Warp Station"),
        "no surface carries the old wording: {:?}",
        labels(&mut cx)
    );
    assert!(fake.attempts().is_empty());
}

#[gpui_kit::gpui::test]
fn a_zero_flow_repository_keeps_the_composer_and_the_empty_sentence_under_needs_you(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let scratch = Scratch::new("needs-you-empty");
    let home = scratch.root.join("home");
    fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: this probe binary's HOME tests hold HOME_LOCK for their scenario.
    unsafe { std::env::set_var("HOME", &home) };
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = git_repo(&scratch, "repo-a", &[], LONG_README, None);
    let fake = Arc::new(FakeAuthor::new());
    let authoring: Arc<dyn Authoring> = fake.clone();
    let handle = open_flow_app(cx, vec![repo.clone()], authoring);
    let mut cx = VisualTestContext::from_window(handle.into(), cx);
    cx.update(|window, _| window.activate_window());
    wait_for_repo_count(handle, &mut cx, 1);

    click(&mut cx, "flow-rail-repos");
    click(&mut cx, "flow-repo-repo-a");
    assert_selector(&mut cx, "flow-repo-flows");
    assert_selector(&mut cx, "flow-repo-needs-you");
    assert_selector(&mut cx, "flow-compose");
    assert!(
        has_label(&mut cx, "Nothing needs you · 0 flows · clean"),
        "the sentence counts real flows at zero: {:?}",
        labels(&mut cx)
    );
    // Cancelling the auto-opened composer shows the quiet empty line; the
    // Needs you card stays above.
    click(&mut cx, "flow-compose-cancel");
    assert_no_selector(&mut cx, "flow-compose");
    assert_selector(&mut cx, "flow-repo-flows-empty");
    assert_selector(&mut cx, "flow-repo-needs-you");
    assert!(fake.attempts().is_empty());
}

#[gpui_kit::gpui::test]
fn a_flowless_repository_creates_its_first_flow_without_warp_agent(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let scratch = Scratch::new("flowless-default");
    let home = scratch.root.join("home");
    fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: this probe binary's HOME tests hold HOME_LOCK for their scenario;
    // the first save may materialize an agent, so the explicit config roots
    // point into the scratch home too.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
        std::env::set_var("DSH_HOME", home.join(".dsh"));
    }
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = git_repo(&scratch, "repo-empty", &[], LONG_README, None);
    let fake = Arc::new(FakeAuthor::new());
    let handle = open_flow_app(cx, vec![repo.clone()], fake.clone());
    let mut cx = VisualTestContext::from_window(handle.into(), cx);
    cx.update(|window, _| window.activate_window());
    wait_for_repo_count(handle, &mut cx, 1);

    click(&mut cx, "flow-rail-repos");
    click(&mut cx, "flow-repo-repo-empty");
    assert_selector(&mut cx, "flow-repo-flows-empty");
    assert_selector(&mut cx, "flow-repo-create-default");
    assert!(
        fake.attempts().is_empty(),
        "the flowless view starts no Agent draft"
    );

    click(&mut cx, "flow-repo-create-default");
    wait_for_selector(&mut cx, "flow-workflow", "the manual default-menu editor");
    assert_selector(&mut cx, "flow-workflow-page-bar");
    assert_selector(&mut cx, "flow-workflow-page-save");
    assert!(
        fake.attempts().is_empty(),
        "opening the editor starts no Agent session"
    );
    let graph = handle
        .read_with(&cx, |app, cx| {
            app.screens_for_probe()
                .workflow_for_probe()
                .read(cx)
                .graph_for_probe()
                .cloned()
        })
        .expect("the window is open")
        .expect("the default menu is loaded");
    assert_eq!(graph.steps.len(), 15);
    assert!(
        graph.steps.iter().all(|step| !step.enabled),
        "the default menu opens with every step off"
    );

    click(&mut cx, "flow-workflow-page-save");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        settle(&mut cx);
        if Workflow::read(warp_flow_core::layout::workflow_file(&repo)).is_ok_and(|flow| {
            flow.revision == 2 && flow.steps.len() == 15 && flow.steps.iter().all(|s| !s.enabled)
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the first flow is saved without an Agent"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[gpui_kit::gpui::test]
fn a_flowless_repository_offers_the_example_flow_in_one_click(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let scratch = Scratch::new("flowless-example");
    let home = scratch.root.join("home");
    fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: this probe binary's HOME tests hold HOME_LOCK for their scenario.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
        std::env::set_var("DSH_HOME", home.join(".dsh"));
    }
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = git_repo(&scratch, "repo-example", &[], LONG_README, None);
    let fake = Arc::new(FakeAuthor::new());
    let handle = open_flow_app(cx, vec![repo.clone()], fake.clone());
    let mut cx = VisualTestContext::from_window(handle.into(), cx);
    cx.update(|window, _| window.activate_window());
    wait_for_repo_count(handle, &mut cx, 1);

    click(&mut cx, "flow-rail-repos");
    click(&mut cx, "flow-repo-repo-example");
    assert_selector(&mut cx, "flow-repo-flows-empty");
    assert_selector(&mut cx, "flow-repo-empty-example");
    assert_selector(&mut cx, "flow-repo-create-default");
    assert!(
        fake.attempts().is_empty(),
        "the flowless view starts no Agent draft"
    );

    // The one-click example route lands on the same manual first-flow editor
    // on the legacy slot with the shipped default menu; the existing
    // Create from default menu and Agent composer both stay untouched.
    click(&mut cx, "flow-repo-empty-example");
    wait_for_selector(&mut cx, "flow-workflow", "the manual default-menu editor");
    assert_selector(&mut cx, "flow-workflow-page-bar");
    assert_selector(&mut cx, "flow-workflow-page-save");
    assert!(
        fake.attempts().is_empty(),
        "opening the example flow starts no Agent session"
    );
    let graph = handle
        .read_with(&cx, |app, cx| {
            app.screens_for_probe()
                .workflow_for_probe()
                .read(cx)
                .graph_for_probe()
                .cloned()
        })
        .expect("the window is open")
        .expect("the default menu is loaded");
    assert_eq!(graph.steps.len(), 15);
    assert!(
        graph.steps.iter().all(|step| !step.enabled),
        "the shipped example menu opens with every step off"
    );
}

#[gpui_kit::gpui::test]
fn a_dirty_flow_editor_guards_navigation_save_discard_and_close(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let scratch = Scratch::new("flow-guard");
    let home = scratch.root.join("home");
    fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: this probe binary's HOME tests hold HOME_LOCK for their scenario.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
        std::env::set_var("DSH_HOME", home.join(".dsh"));
    }
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = git_repo(
        &scratch,
        "repo-guard",
        &[(FlowRef::Named("delivery".to_owned()), DELIVERY)],
        LONG_README,
        None,
    );
    let delivery_path = flow_path(&repo, &FlowRef::Named("delivery".to_owned()));
    let fake = Arc::new(FakeAuthor::new());
    let handle = open_flow_app(cx, vec![repo.clone()], fake.clone());
    let mut cx = VisualTestContext::from_window(handle.into(), cx);
    cx.update(|window, _| window.activate_window());
    wait_for_repo_count(handle, &mut cx, 1);

    click(&mut cx, "flow-rail-repos");
    click(&mut cx, "flow-repo-repo-guard");
    click(&mut cx, "flow-repo-card-delivery");
    wait_for_selector(&mut cx, "flow-workflow", "the flow-scoped editor");
    assert_eq!(app_screen(handle, &mut cx), Some(Screen::Workflow));
    let history_before = handle
        .read_with(&cx, |app, _| app.history_len_for_probe())
        .expect("the window is open");

    let dirty = |handle: WindowHandle<FlowApp>, cx: &mut VisualTestContext, produces: &str| {
        let produces = produces.to_owned();
        handle
            .update(cx, |app, _, cx| {
                let workflow = app.screens_for_probe().workflow_for_probe();
                workflow.update(cx, |screen, cx| {
                    let mut graph = screen.graph_for_probe().cloned().expect("the graph");
                    graph.steps[0].produces = Some(produces);
                    screen.set_graph_for_probe(graph, cx);
                });
            })
            .expect("the window is open");
        settle(cx);
    };

    // Back / Back to <repo> asks first: Cancel keeps the editor and its edits.
    dirty(handle, &mut cx, "plan.md");
    assert!(cx.debug_bounds("flow-workflow-dirty").is_some());
    click(&mut cx, "flow-repo-back");
    assert_selector(&mut cx, "flow-flow-guard");
    assert_eq!(app_screen(handle, &mut cx), Some(Screen::Workflow));
    assert_eq!(
        handle
            .read_with(&cx, |app, _| app.history_len_for_probe())
            .expect("the window is open"),
        history_before,
        "the guard intercepts navigation before it pushes history"
    );
    assert!(cx.debug_bounds("flow-flow-guard-save").is_some());
    assert!(cx.debug_bounds("flow-flow-guard-discard").is_some());
    assert!(cx.debug_bounds("flow-flow-guard-cancel").is_some());
    click(&mut cx, "flow-flow-guard-cancel");
    assert_no_selector(&mut cx, "flow-flow-guard");
    assert_eq!(app_screen(handle, &mut cx), Some(Screen::Workflow));
    assert!(cx.debug_bounds("flow-workflow-dirty").is_some());

    // A dirty editor refuses the window close and asks the same question.
    assert!(
        !cx.simulate_close(),
        "the window close is refused while the editor is dirty"
    );
    settle(&mut cx);
    assert_selector(&mut cx, "flow-flow-guard");
    click(&mut cx, "flow-flow-guard-cancel");
    assert_no_selector(&mut cx, "flow-flow-guard");
    assert_eq!(app_screen(handle, &mut cx), Some(Screen::Workflow));

    // Save on the guard writes the edits and then completes the navigation.
    click(&mut cx, "flow-repo-back");
    assert_selector(&mut cx, "flow-flow-guard");
    click(&mut cx, "flow-flow-guard-save");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        settle(&mut cx);
        if app_screen(handle, &mut cx) == Some(Screen::RepoFlows) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the guard save finishes and then leaves the editor"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let saved = Workflow::read(&delivery_path).expect("the saved named flow");
    assert_eq!(saved.steps[0].produces.as_deref(), Some("plan.md"));

    // Discard drops the edits and then completes a rail section switch.
    click(&mut cx, "flow-repo-card-delivery");
    wait_for_selector(&mut cx, "flow-workflow", "the editor again");
    dirty(handle, &mut cx, "discarded.md");
    click(&mut cx, "flow-rail-runs");
    assert_selector(&mut cx, "flow-flow-guard");
    assert_eq!(app_screen(handle, &mut cx), Some(Screen::Workflow));
    click(&mut cx, "flow-flow-guard-discard");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        settle(&mut cx);
        if app_screen(handle, &mut cx).is_none() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the guard discard lands on the Runs board"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        app_screen(handle, &mut cx),
        None,
        "the rail switch completes after Discard"
    );
    let after = Workflow::read(&delivery_path).expect("the flow file is untouched");
    assert_eq!(
        after.steps[0].produces.as_deref(),
        Some("plan.md"),
        "discard never writes the workspace edit"
    );

    // Ctrl+S saves the visible dirty editor without navigating.
    click(&mut cx, "flow-rail-repos");
    click(&mut cx, "flow-repo-card-delivery");
    wait_for_selector(&mut cx, "flow-workflow", "the editor for Ctrl+S");
    dirty(handle, &mut cx, "ctrl-s.md");
    cx.simulate_keystrokes("ctrl-s");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        settle(&mut cx);
        if Workflow::read(&delivery_path)
            .is_ok_and(|flow| flow.steps[0].produces.as_deref() == Some("ctrl-s.md"))
        {
            break;
        }
        assert!(Instant::now() < deadline, "Ctrl+S saves the flow");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(app_screen(handle, &mut cx), Some(Screen::Workflow));
    assert!(fake.attempts().is_empty());
}

// ---- flow lifecycle and debris probes ---------------------------------------

const LIFECYCLE_FLOW: &str = r#"schema = 3
name = "{name}"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
agent = "{agent}"

[[step]]
id = "check"
kind = "gate"
command = "true"
depends_on = ["code"]
"#;

const GATE_FLOW: &str = r#"schema = 3
name = "{name}"
revision = 1

[[step]]
id = "check"
kind = "gate"
command = "true"
"#;

fn seed_lifecycle_policy(repo: &Path, flow: &str, agent: &str, steps: &[&str]) {
    use warp_flow_core::isolation::Policy;
    let policy = Policy::base(flow, agent, steps.iter().map(|s| (*s).to_owned()).collect());
    let path = warp_flow_core::isolation::policy_path(repo, agent);
    fs::create_dir_all(path.parent().expect("agents folder")).expect("agents folder");
    fs::write(&path, policy.to_toml().expect("policy toml")).expect("policy");
}

fn seed_lifecycle_issue(repo: &Path, issue: &str, tasks: &[(u32, &str, &str)]) {
    let dir = repo.join(".scratch").join(issue).join("issues");
    fs::create_dir_all(&dir).expect("issues folder");
    for (number, status, branch) in tasks {
        fs::write(
            dir.join(format!("{number:02}-task.md")),
            format!(
                "# {number:02}: Task {number}\n\n**Status:** {status}\n**Category:** \
                 enhancement\n**Blocked by:** None\n**Branch:** {branch}\n\n## What to build\n\nDo \
                 it.\n"
            ),
        )
        .expect("task file");
    }
}

fn worktree_for(repo: &Path, slug: &str, branch: &str) -> PathBuf {
    let path = repo.join(".worktrees").join(slug);
    let path_text = path.to_string_lossy().into_owned();
    git(repo, &["worktree", "add", "-q", "-b", branch, &path_text]);
    path
}

fn branch_exists(repo: &Path, branch: &str) -> bool {
    std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .status()
        .expect("git runs")
        .success()
}

fn labels_contain(cx: &mut VisualTestContext, needle: &str) -> bool {
    labels(cx).iter().any(|label| label.contains(needle))
}

fn wait_for_debris(cx: &mut VisualTestContext, selector: &str) {
    wait_for(cx, "the debris scan", |cx| {
        bounds(cx, selector).is_some()
            || bounds(cx, "flow-repo-debris-empty").is_some()
            || bounds(cx, "flow-repo-debris-error").is_some()
    });
}

#[gpui_kit::gpui::test]
fn flow_card_overflow_menu_is_keyboard_operable_and_returns_focus(cx: &mut TestAppContext) {
    let scratch = Scratch::new("lifecycle-menu");
    let legacy = GATE_FLOW.replace("{name}", "implement");
    let build = LIFECYCLE_FLOW
        .replace("{name}", "build")
        .replace("{agent}", "warp-flow-probe-build-7f3a01");
    let repo = git_repo(
        &scratch,
        "repo",
        &[
            (FlowRef::Legacy, legacy.as_str()),
            (FlowRef::Named("build".into()), build.as_str()),
        ],
        "# Probe\n",
        None,
    );
    seed_lifecycle_policy(&repo, "build", "warp-flow-probe-build-7f3a01", &["code"]);
    let snapshot = store::scan(std::slice::from_ref(&repo));
    let fake = Arc::new(FakeAuthor::new());
    let (handle, mut cx) = open_view_host(cx, &snapshot, &repo, fake);

    assert_selector(&mut cx, "flow-repo-card-build-actions");
    let events_before = events(handle, &mut cx).len();

    // A click on the trigger opens the menu and does not open the flow editor.
    click(&mut cx, "flow-repo-card-build-actions");
    assert_selector(&mut cx, "flow-repo-card-menu");
    for row in [
        "flow-repo-card-menu-rename",
        "flow-repo-card-menu-duplicate",
        "flow-repo-card-menu-export",
        "flow-repo-card-menu-import",
        "flow-repo-card-menu-delete",
    ] {
        assert_selector(&mut cx, row);
    }
    assert_eq!(
        selected_flow(handle, &mut cx),
        None,
        "the trigger is not the card"
    );
    assert!(
        !events(handle, &mut cx)
            .iter()
            .any(|event| matches!(event, RepoFlowsEvent::OpenFlow { .. })),
        "opening the menu emits no OpenFlow"
    );

    // Esc closes the menu and returns focus to the trigger: Enter on that
    // focus opens the menu again.
    cx.simulate_keystrokes("escape");
    settle(&mut cx);
    assert_no_selector(&mut cx, "flow-repo-card-menu");
    cx.simulate_keystrokes("enter");
    settle(&mut cx);
    assert_selector(&mut cx, "flow-repo-card-menu");

    // Row navigation: down goes Rename → Duplicate, up goes back, Enter
    // activates the focused row (Rename).
    cx.simulate_keystrokes("down");
    settle(&mut cx);
    cx.simulate_keystrokes("up");
    settle(&mut cx);
    cx.simulate_keystrokes("enter");
    settle(&mut cx);
    assert_selector(&mut cx, "flow-repo-lifecycle-modal");
    assert_selector(&mut cx, "flow-repo-rename-input");
    assert_selector(&mut cx, "flow-repo-rename-submit");
    view_read(handle, &mut cx, |view, _| {
        assert!(view.dialog_open_for_probe(), "Rename opened");
    });

    // Esc closes the dialog and the root keeps the page usable.
    cx.simulate_keystrokes("escape");
    settle(&mut cx);
    assert_no_selector(&mut cx, "flow-repo-lifecycle-modal");
    assert!(events(handle, &mut cx).len() >= events_before);
}

#[gpui_kit::gpui::test]
fn flow_lifecycle_actions_rename_duplicate_export_import_and_delete_through_the_engine(
    cx: &mut TestAppContext,
) {
    let scratch = Scratch::new("lifecycle-actions");
    let agent = "warp-flow-probe-build-7f3a01";
    let legacy = GATE_FLOW.replace("{name}", "implement");
    let build = LIFECYCLE_FLOW
        .replace("{name}", "build")
        .replace("{agent}", agent);
    let repo = git_repo(
        &scratch,
        "repo",
        &[
            (FlowRef::Legacy, legacy.as_str()),
            (FlowRef::Named("build".into()), build.as_str()),
        ],
        "# Probe\n",
        None,
    );
    let policy_file = warp_flow_core::isolation::policy_path(&repo, agent);
    seed_lifecycle_policy(&repo, "build", agent, &["code"]);
    let snapshot = store::scan(std::slice::from_ref(&repo));
    let fake = Arc::new(FakeAuthor::new());
    let (handle, mut cx) = open_view_host(cx, &snapshot, &repo, fake);
    wait_for_debris(&mut cx, "flow-repo-debris-empty");

    // ---- Rename -----------------------------------------------------------
    click(&mut cx, "flow-repo-card-build-actions");
    click(&mut cx, "flow-repo-card-menu-rename");
    assert_selector(&mut cx, "flow-repo-rename-input");
    // The input is focused and prefilled with the old id, so ctrl-a + typing
    // replaces it entirely.
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_keystrokes("backspace");
    cx.simulate_input("ship");
    settle(&mut cx);
    click(&mut cx, "flow-repo-rename-submit");
    settle(&mut cx);
    assert_no_selector(&mut cx, "flow-repo-lifecycle-modal");
    assert!(
        !repo.join(".flow/build.toml").exists(),
        "the old flow file moved"
    );
    assert!(
        repo.join(".flow/ship.toml").exists(),
        "the new flow file exists"
    );
    let renamed_policy = warp_flow_core::isolation::Policy::read(&policy_file).expect("policy");
    assert_eq!(renamed_policy.flow, "ship");
    assert_eq!(renamed_policy.agent, agent, "the stored agent id is kept");
    assert_eq!(renamed_policy.revision, 2);
    assert!(labels_contain(&mut cx, "Renamed flow `build` to `ship`"));
    let renamed_events = events(handle, &mut cx);
    assert!(renamed_events.iter().any(|event| matches!(
        event,
        RepoFlowsEvent::FlowAdded { id, flow, .. }
            if id == "ship" && *flow == FlowRef::Named("ship".into())
    )));
    let snapshot = store::scan(std::slice::from_ref(&repo));
    refresh(handle, &mut cx, &snapshot);
    assert_selector(&mut cx, "flow-repo-card-ship-actions");
    assert_no_selector(&mut cx, "flow-repo-card-build-actions");

    // ---- Duplicate (derived id `ship-copy`, fresh policy) -----------------
    click(&mut cx, "flow-repo-card-ship-actions");
    click(&mut cx, "flow-repo-card-menu-duplicate");
    assert_selector(&mut cx, "flow-repo-duplicate-input");
    click(&mut cx, "flow-repo-duplicate-submit");
    settle(&mut cx);
    assert!(repo.join(".flow/ship-copy.toml").exists());
    let copied = Workflow::read(repo.join(".flow/ship-copy.toml")).expect("copied flow");
    assert_eq!(copied.name, "ship-copy");
    let fresh_agent = warp_flow_core::isolation::new_agent_id(&repo, "ship-copy");
    assert!(
        warp_flow_core::isolation::policy_path(&repo, &fresh_agent).exists(),
        "a fresh policy names the new flow's own agent"
    );
    assert!(
        labels_contain(&mut cx, "not copied"),
        "the duplicate notice says the old policy was not copied: {:?}",
        labels(&mut cx)
    );
    let snapshot = store::scan(std::slice::from_ref(&repo));
    refresh(handle, &mut cx, &snapshot);
    assert_selector(&mut cx, "flow-repo-card-ship-copy-actions");

    // ---- Export shows and copies the raw bytes ----------------------------
    let raw = fs::read_to_string(repo.join(".flow/ship.toml")).expect("raw flow");
    click(&mut cx, "flow-repo-card-ship-actions");
    click(&mut cx, "flow-repo-card-menu-export");
    assert_selector(&mut cx, "flow-repo-export-text");
    assert!(
        labels(&mut cx).iter().any(|label| label == &raw),
        "the export view carries the raw TOML as its accessible text"
    );
    click(&mut cx, "flow-repo-export-copy");
    settle(&mut cx);
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some(raw),
        "Copy TOML copies the raw bytes"
    );
    click(&mut cx, "flow-repo-export-close");
    settle(&mut cx);
    assert_no_selector(&mut cx, "flow-repo-lifecycle-modal");

    // ---- Import: validation error, then replace ---------------------------
    let imported_toml = GATE_FLOW.replace("{name}", "imported");
    click(&mut cx, "flow-repo-import-flow");
    assert_selector(&mut cx, "flow-repo-import-toml");
    view_update(handle, &mut cx, |view, window, cx| {
        view.set_import_toml_for_probe(&imported_toml, window, cx);
    });
    settle(&mut cx);
    click(&mut cx, "flow-repo-import-submit");
    settle(&mut cx);
    assert!(repo.join(".flow/imported.toml").exists());
    assert_eq!(
        Workflow::read(repo.join(".flow/imported.toml"))
            .expect("imported")
            .revision,
        1
    );
    let snapshot = store::scan(std::slice::from_ref(&repo));
    refresh(handle, &mut cx, &snapshot);
    assert_selector(&mut cx, "flow-repo-card-imported-actions");

    // Importing again without Replace is refused in-page and the dialog stays.
    click(&mut cx, "flow-repo-import-flow");
    view_update(handle, &mut cx, |view, window, cx| {
        view.set_import_toml_for_probe(&imported_toml, window, cx);
    });
    settle(&mut cx);
    click(&mut cx, "flow-repo-import-submit");
    settle(&mut cx);
    assert_selector(&mut cx, "flow-repo-lifecycle-error");
    assert_selector(&mut cx, "flow-repo-import-submit");
    assert_eq!(
        Workflow::read(repo.join(".flow/imported.toml"))
            .expect("unchanged")
            .revision,
        1
    );
    click(&mut cx, "flow-repo-import-replace");
    click(&mut cx, "flow-repo-import-submit");
    settle(&mut cx);
    assert_no_selector(&mut cx, "flow-repo-lifecycle-modal");
    assert_eq!(
        Workflow::read(repo.join(".flow/imported.toml"))
            .expect("replaced")
            .revision,
        2
    );

    // ---- Delete: a pinned flow refuses; an unpinned flow confirms ---------
    let pin_dir = repo.join(".scratch/pinned");
    fs::create_dir_all(&pin_dir).expect("pin folder");
    fs::write(
        warp_flow_core::layout::pinned_workflow(&pin_dir),
        GATE_FLOW.replace("{name}", "imported"),
    )
    .expect("pin");
    click(&mut cx, "flow-repo-card-imported-actions");
    click(&mut cx, "flow-repo-card-menu-delete");
    assert_selector(&mut cx, "flow-repo-lifecycle-modal");
    assert_selector(&mut cx, "flow-repo-delete-pins");
    assert!(labels_contain(&mut cx, "pinned"));
    let before = repo.join(".flow/imported.toml").exists();
    click(&mut cx, "flow-repo-delete-confirm");
    settle(&mut cx);
    assert!(
        before && repo.join(".flow/imported.toml").exists(),
        "a pinned flow is not deleted"
    );
    assert_selector(&mut cx, "flow-repo-lifecycle-modal");
    click(&mut cx, "flow-repo-delete-cancel");
    settle(&mut cx);
    assert_no_selector(&mut cx, "flow-repo-lifecycle-modal");

    // Deleting a flow with an agent policy leaves the policy as a reported
    // orphan unless the explicit toggle is checked.
    click(&mut cx, "flow-repo-card-ship-actions");
    click(&mut cx, "flow-repo-card-menu-delete");
    assert_selector(&mut cx, "flow-repo-delete-remove-policy");
    assert_selector(&mut cx, "flow-repo-delete-remove-machine");
    click(&mut cx, "flow-repo-delete-confirm");
    settle(&mut cx);
    assert!(
        !repo.join(".flow/ship.toml").exists(),
        "the flow is deleted"
    );
    assert!(
        policy_file.exists(),
        "the agent policy is left as an orphan when not explicitly removed"
    );
    assert!(labels_contain(&mut cx, "orphan") || labels_contain(&mut cx, "left in place"));
}

#[gpui_kit::gpui::test]
fn debris_card_lists_selected_items_confirms_exact_removal_and_shows_empty_state(
    cx: &mut TestAppContext,
) {
    let scratch = Scratch::new("debris-ui");
    let flow = GATE_FLOW.replace("{name}", "implement");
    let repo = git_repo(
        &scratch,
        "repo",
        &[(FlowRef::Legacy, flow.as_str())],
        "# Probe\n",
        None,
    );
    let merged_tree = worktree_for(&repo, "alpha-01", "agent/01-first");
    let unmerged_tree = worktree_for(&repo, "alpha-02", "agent/02-second");
    fs::write(unmerged_tree.join("work.txt"), "unmerged\n").expect("work");
    git(&unmerged_tree, &["add", "-A"]);
    git(
        &unmerged_tree,
        &["commit", "--quiet", "-m", "unmerged work"],
    );
    seed_lifecycle_issue(
        &repo,
        "alpha",
        &[
            (1, "resolved", "agent/01-first"),
            (2, "ready-for-agent", "agent/02-second"),
        ],
    );
    let snapshot = store::scan(std::slice::from_ref(&repo));
    let fake = Arc::new(FakeAuthor::new());
    let (handle, mut cx) = open_view_host(cx, &snapshot, &repo, fake);
    wait_for_debris(&mut cx, "flow-repo-debris-summary");

    assert_selector(&mut cx, "flow-repo-debris-item-worktree-alpha-01");
    assert_selector(&mut cx, "flow-repo-debris-item-branch-alpha-01");
    assert_selector(&mut cx, "flow-repo-debris-item-worktree-alpha-02");
    assert!(labels_contain(&mut cx, "unmerged"));
    let selected =
        view_read(handle, &mut cx, |view, _| view.debris_selected_for_probe()).unwrap_or_default();
    assert!(
        selected.contains(&"worktree:alpha:01".to_owned()),
        "{selected:?}"
    );
    assert!(
        selected.contains(&"branch:alpha:01".to_owned()),
        "{selected:?}"
    );
    assert!(
        !selected.contains(&"worktree:alpha:02".to_owned()),
        "unmerged work is not selected by default: {selected:?}"
    );

    // The confirmation names the exact items before anything is removed, and
    // nothing is removed until the confirmation is confirmed.
    click(&mut cx, "flow-repo-debris-clean");
    assert_selector(&mut cx, "flow-repo-debris-confirm-list");
    assert!(labels_contain(&mut cx, "agent/01-first"));
    assert!(merged_tree.exists());
    assert!(branch_exists(&repo, "agent/01-first"));
    click(&mut cx, "flow-repo-debris-confirm-clean");
    wait_for(&mut cx, "the debris clean notice", |cx| {
        bounds(cx, "flow-repo-debris-notice").is_some()
    });
    assert!(!merged_tree.exists(), "the merged worktree was removed");
    assert!(!branch_exists(&repo, "agent/01-first"));
    assert!(unmerged_tree.exists(), "unmerged work stays untouched");
    assert!(branch_exists(&repo, "agent/02-second"));
    let log = fs::read_to_string(warp_flow_core::gc::log_path(&repo)).expect("gc log");
    assert!(log.contains("agent/01-first"), "{log}");
    assert!(labels_contain(&mut cx, "Removed 2 item(s)"));

    // An unmerged item can be selected explicitly and cancelling the
    // confirmation leaves it in place.
    click(&mut cx, "flow-repo-debris-item-worktree-alpha-02");
    click(&mut cx, "flow-repo-debris-item-branch-alpha-02");
    settle(&mut cx);
    click(&mut cx, "flow-repo-debris-clean");
    assert_selector(&mut cx, "flow-repo-debris-confirm-list");
    assert!(labels_contain(&mut cx, "agent/02-second"));
    click(&mut cx, "flow-repo-debris-confirm-cancel");
    settle(&mut cx);
    assert_no_selector(&mut cx, "flow-repo-lifecycle-modal");
    assert!(unmerged_tree.exists(), "cancelling removes nothing");
    assert!(branch_exists(&repo, "agent/02-second"));
}

#[gpui_kit::gpui::test]
fn debris_card_shows_an_honest_empty_state_for_a_clean_repository(cx: &mut TestAppContext) {
    let scratch = Scratch::new("debris-empty");
    let repo = git_repo(&scratch, "clean", &[], "# Clean\n", None);
    worktree_for(&repo, "unused", "agent/01-unused");
    // A clean repository with an unrecorded task worktree is not empty: give
    // it no tasks and remove the worktree so the scan really finds nothing.
    git(
        &repo,
        &[
            "worktree",
            "remove",
            "--force",
            repo.join(".worktrees/unused").to_string_lossy().as_ref(),
        ],
    );
    git(&repo, &["branch", "-D", "agent/01-unused"]);
    let snapshot = store::scan(std::slice::from_ref(&repo));
    let fake = Arc::new(FakeAuthor::new());
    let (_handle, mut cx) = open_view_host(cx, &snapshot, &repo, fake);
    wait_for_debris(&mut cx, "flow-repo-debris-empty");
    assert_selector(&mut cx, "flow-repo-debris-empty");
    assert!(
        !bounds(&mut cx, "flow-repo-debris-clean").is_some(),
        "the empty state offers no clean action"
    );
}

#[gpui_kit::gpui::test]
fn debris_card_reports_a_non_git_repository_honestly(cx: &mut TestAppContext) {
    let scratch = Scratch::new("debris-nongit");
    let repo = plain_repo(&scratch, "plain", &[], "# Plain\n");
    let snapshot = store::scan(std::slice::from_ref(&repo));
    let fake = Arc::new(FakeAuthor::new());
    let (_handle, mut cx) = open_view_host(cx, &snapshot, &repo, fake);
    wait_for(&mut cx, "the debris error", |cx| {
        bounds(cx, "flow-repo-debris-error").is_some()
    });
    assert!(labels_contain(&mut cx, "Debris could not be read"));
}
