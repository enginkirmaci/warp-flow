//! Headless probe for the Flow compose example picker and preview (Task 13).
//!
//! The data set comes from real scanned repository flows: the shipped
//! 15-step `.flow/workflow.toml` (as a repository's legacy flow) and a seeded
//! 12-step named flow, plus minimal valid named flows and honest broken files.
//! The probe covers:
//!
//! - the pure data set: current repository first, all configured repositories,
//!   `repo / flow` labels and steps/gates meta, broken flows and the built-in
//!   `warp-flow-example-flow` entry omitted, stable ids/keys;
//! - the rendered picker: collapsed placeholder and summary, grouped list,
//!   None, per-row View, close on outside, keyboard opening/navigation;
//! - the preview: the shared Flow detail body in its `flow-example-preview-*`
//!   selectors, node selection changing the inspector, Close leaving the
//!   selection alone, **Use as example** setting `Based on repo / flow`, None
//!   clearing it, and the handoff value Task 14 passes to authoring;
//! - refresh retention, no writes to any flow file, no live Agent and no
//!   skill/template or built-in example entry.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    Context, Entity, IntoElement, Modifiers, Point, Render, TestAppContext, VisualTestContext,
    Window, WindowHandle, div, px, size,
};
use gpui_kit::base::test_support::ElementSnapshot;
use gpui_kit::test::TestQueryExt as _;
use warp_flow::author_host::{
    AuthorPhase, AuthorRequest, AuthorSnapshot, AuthorStartError, Authoring,
};
use warp_flow::store::{self, FlowSource, FlowView, Snapshot};
use warp_flow::theme;
use warp_flow::ui::flow_compose::{
    AUTHOR_POLL_INTERVAL, BUILTIN_EXAMPLE_ID, COST_LINE, ComposeState, FlowCompose,
    FlowComposeEvent, GENERATE_AGAIN_LABEL, GENERATE_LABEL, PICKER_PLACEHOLDER, PROMPT_PLACEHOLDER,
    SUGGESTION_DISMISS_LABEL, examples_from_pairs, examples_from_snapshot, suggested_prompt,
};
use warp_flow_core::author::Draft;
use warp_flow_core::flows::{FlowRef, flow_path};
use warp_flow_core::graph::Workflow;

/// The shipped 15-step pipeline, carried by this repository's own `.flow/`.
const SHIPPED: &str = include_str!("../.flow/workflow.toml");

/// A seeded named 12-step flow covering every step kind, defaults and loops.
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

/// A small valid named flow with one harness step and one gate.
const ALPHA: &str = r#"
schema = 3
name = "alphaflow"
revision = 2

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
"#;

/// A valid one-step named flow.
const GAMMA: &str = r#"
schema = 3
name = "gammaflow"
revision = 1

[[step]]
id = "solo"
kind = "harness"
skill = "code"
"#;

/// A valid flow deliberately named like the built-in skill example; the
/// picker must never offer it even when some repository happens to carry it.
const BUILTIN: &str = r#"
schema = 3
name = "warp-flow-example-flow"
revision = 1

[[step]]
id = "solo"
kind = "harness"
skill = "code"
"#;

/// Not a workflow at all: the store reports it broken and the picker omits it.
const BROKEN: &str = "this is not a workflow [\n";

static NEXT_SCRATCH: AtomicU64 = AtomicU64::new(1);

/// A throwaway folder with one repository per configured path.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Self {
        let n = NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "warpflow-flow-compose-{name}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("scratch root");
        Self { root }
    }

    /// Write the given flow files through the engine's path rule and return
    /// the repository folder.
    fn repo(&self, name: &str, flows: &[(FlowRef, &str)]) -> PathBuf {
        let repo = self.root.join(name);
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

// ---- fake authoring host ---------------------------------------------------

/// The injectable `Authoring` a fake composer drives: scripted phases, drafts
/// and errors, with no door, companion or model anywhere.
struct FakeAuthor {
    state: Mutex<FakeAuthorState>,
}

#[derive(Default)]
struct FakeAuthorState {
    /// Every `start` call, including one refused by a scripted start error.
    attempts: Vec<AuthorRequest>,
    /// The `start` calls that were accepted.
    starts: Vec<AuthorRequest>,
    /// Accepted cancels.
    cancels: Vec<PathBuf>,
    /// Every cancel call, including one refused because the fake draft had
    /// already reached a terminal phase.
    cancel_attempts: Vec<PathBuf>,
    snapshots: BTreeMap<PathBuf, AuthorSnapshot>,
    next_start_error: Option<AuthorStartError>,
    shutdowns: usize,
}

fn lock_fake<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl FakeAuthor {
    fn new() -> Self {
        Self {
            state: Mutex::new(FakeAuthorState::default()),
        }
    }

    fn fail_next_start(&self, error: AuthorStartError) {
        lock_fake(&self.state).next_start_error = Some(error);
    }

    /// Publish a validated draft, as the real host does on `Done`.
    fn finish_done(&self, repo: &Path, draft: Draft) {
        let mut state = lock_fake(&self.state);
        let snapshot = state
            .snapshots
            .get_mut(repo)
            .expect("a fake draft for that repo");
        snapshot.phase = AuthorPhase::Done;
        snapshot.draft = Some(draft);
        snapshot.error = None;
        snapshot.finished = Some("fake-finished".to_owned());
    }

    /// Publish a failure snapshot, as the real host does on `Failed`.
    fn finish_failed(&self, repo: &Path, error: &str) {
        let mut state = lock_fake(&self.state);
        let snapshot = state
            .snapshots
            .get_mut(repo)
            .expect("a fake draft for that repo");
        snapshot.phase = AuthorPhase::Failed;
        snapshot.draft = None;
        snapshot.error = Some(error.to_owned());
        snapshot.finished = Some("fake-finished".to_owned());
    }

    fn attempts(&self) -> Vec<AuthorRequest> {
        lock_fake(&self.state).attempts.clone()
    }

    fn starts(&self) -> Vec<AuthorRequest> {
        lock_fake(&self.state).starts.clone()
    }

    fn cancels(&self) -> Vec<PathBuf> {
        lock_fake(&self.state).cancels.clone()
    }

    fn cancel_attempts(&self) -> Vec<PathBuf> {
        lock_fake(&self.state).cancel_attempts.clone()
    }
}

impl Authoring for FakeAuthor {
    fn start(&self, request: AuthorRequest) -> Result<(), AuthorStartError> {
        let mut state = lock_fake(&self.state);
        state.attempts.push(request.clone());
        if let Some(error) = state.next_start_error.take() {
            return Err(error);
        }
        if request.description.trim().is_empty() {
            return Err(AuthorStartError::EmptyDescription);
        }
        let target = request.target.clone();
        if let Some(existing) = state.snapshots.get(&target)
            && existing.is_active()
        {
            return Err(AuthorStartError::Busy {
                repo: target,
                phase: existing.phase,
            });
        }
        let snapshot = AuthorSnapshot {
            repo: target.clone(),
            phase: AuthorPhase::Generating,
            workspace: Some(PathBuf::from("/tmp/fake-author-workspace")),
            based_on: request.example.as_ref().map(|example| example.label()),
            draft: None,
            error: None,
            cleanup_warnings: Vec::new(),
            started: "fake-started".to_owned(),
            finished: None,
        };
        state.starts.push(request);
        state.snapshots.insert(target, snapshot);
        Ok(())
    }

    fn cancel(&self, repo: &Path) -> Result<(), String> {
        let mut state = lock_fake(&self.state);
        state.cancel_attempts.push(repo.to_path_buf());
        let Some(snapshot) = state.snapshots.get_mut(repo) else {
            return Err("no fake draft for that repository".to_owned());
        };
        if !snapshot.is_active() {
            return Err("the fake draft already finished".to_owned());
        }
        snapshot.phase = AuthorPhase::Cancelled;
        snapshot.draft = None;
        snapshot.error = Some("draft generation was cancelled in the fake host".to_owned());
        snapshot.finished = Some("fake-finished".to_owned());
        state.cancels.push(repo.to_path_buf());
        Ok(())
    }

    fn snapshot(&self, repo: &Path) -> Option<AuthorSnapshot> {
        lock_fake(&self.state).snapshots.get(repo).cloned()
    }

    fn snapshots(&self) -> Vec<AuthorSnapshot> {
        lock_fake(&self.state).snapshots.values().cloned().collect()
    }

    fn shutdown(&self) {
        lock_fake(&self.state).shutdowns += 1;
    }
}

/// One validated draft with three steps and one gate. The TOML carries a
/// revision the model "proposed"; a real draft is always revision 1.
const DRAFT_TEMPLATE: &str = r#"
schema = 3
name = "{name}"
revision = 9

[[step]]
id = "plan"
kind = "harness"
skill = "analyze"
produces = "spec.md"

[[step]]
id = "test"
kind = "gate"
command = "cargo test --locked"
depends_on = ["plan"]

[[step]]
id = "report"
kind = "harness"
skill = "review"
depends_on = ["test"]
"#;

fn draft_for(name: &str) -> Draft {
    let text = DRAFT_TEMPLATE.replace("{name}", name);
    let mut workflow = Workflow::parse(&text).expect("the draft parses");
    workflow.validate().expect("the draft validates");
    workflow.revision = 1;
    let toml = workflow.to_toml().expect("the draft serializes");
    Draft {
        workflow,
        toml,
        session: "fake-session-0001".to_owned(),
        based_on: None,
        cleanup_warnings: Vec::new(),
    }
}

/// The hash of every entry in `root` (`.flow/` included), independent of the
/// authoring host's own fingerprint. Used to prove the target repository is
/// byte-identical on every non-Add path.
fn tree_fingerprint(root: &Path) -> String {
    fn hash_bytes(bytes: &[u8]) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for &byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash
    }

    fn walk(directory: &Path, relative: &Path, out: &mut String) {
        let mut entries: Vec<_> = fs::read_dir(directory)
            .expect("read a fixture directory")
            .collect::<Result<Vec<_>, _>>()
            .expect("fixture entries");
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let name = entry.file_name();
            let relative = if relative.as_os_str().is_empty() {
                PathBuf::from(&name)
            } else {
                relative.join(&name)
            };
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path).expect("fixture metadata");
            if metadata.file_type().is_symlink() {
                out.push_str(&format!(
                    "l {} -> {}\n",
                    relative.display(),
                    fs::read_link(&path).expect("fixture symlink").display()
                ));
            } else if metadata.is_dir() {
                out.push_str(&format!("d {}\n", relative.display()));
                walk(&path, &relative, out);
            } else if metadata.is_file() {
                let bytes = fs::read(&path).expect("fixture file");
                let hash = hash_bytes(&bytes);
                out.push_str(&format!(
                    "f {} {} {hash:016x}\n",
                    relative.display(),
                    bytes.len()
                ));
            }
        }
    }

    let mut out = String::new();
    walk(root, Path::new(""), &mut out);
    out
}

/// Make a directory read-only for the length of one test, restoring its
/// permissions on drop so the scratch tree can be removed.
#[cfg(unix)]
struct ReadOnlyDir {
    path: PathBuf,
    original: fs::Permissions,
}

#[cfg(unix)]
impl ReadOnlyDir {
    fn new(path: &Path) -> Self {
        use std::os::unix::fs::PermissionsExt as _;
        let original = fs::metadata(path)
            .expect("read-only target metadata")
            .permissions();
        let mut read_only = original.clone();
        read_only.set_mode(0o555);
        fs::set_permissions(path, read_only).expect("make target directory read-only");
        Self {
            path: path.to_path_buf(),
            original,
        }
    }
}

#[cfg(unix)]
impl Drop for ReadOnlyDir {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.path, self.original.clone());
    }
}

/// The four configured repositories, in settings order: alpha, delta (broken
/// only), gamma, beta (the current repository, with the shipped legacy flow,
/// the seeded 12-step named flow and a broken file).
struct Scenario {
    _scratch: Scratch,
    snapshot: Snapshot,
    alpha: PathBuf,
    gamma: PathBuf,
    beta: PathBuf,
}

fn scenario() -> Scenario {
    let scratch = Scratch::new("scenario");
    let alpha = scratch.repo(
        "alpha",
        &[
            (FlowRef::Named("alphaflow".to_owned()), ALPHA),
            (FlowRef::Named("broken".to_owned()), BROKEN),
        ],
    );
    let delta = scratch.repo("delta", &[(FlowRef::Named("broken".to_owned()), BROKEN)]);
    let gamma = scratch.repo(
        "gamma",
        &[
            (FlowRef::Named("gammaflow".to_owned()), GAMMA),
            (FlowRef::Named(BUILTIN_EXAMPLE_ID.to_owned()), BUILTIN),
        ],
    );
    let beta = scratch.repo(
        "beta",
        &[
            (FlowRef::Legacy, SHIPPED),
            (FlowRef::Named("delivery".to_owned()), DELIVERY),
            (FlowRef::Named("broken".to_owned()), BROKEN),
        ],
    );
    let snapshot = store::scan(&[alpha.clone(), delta, gamma.clone(), beta.clone()]);
    Scenario {
        _scratch: scratch,
        snapshot,
        alpha,
        gamma,
        beta,
    }
}

fn labels(handle: WindowHandle<Host>, cx: &mut VisualTestContext) -> Vec<String> {
    handle
        .read_with(cx, |host, cx| {
            host.compose
                .read(cx)
                .examples()
                .iter()
                .map(|example| example.label())
                .collect()
        })
        .expect("the host window is open")
}

fn example_key(handle: WindowHandle<Host>, cx: &mut VisualTestContext, label: &str) -> String {
    handle
        .read_with(cx, |host, cx| {
            host.compose
                .read(cx)
                .examples()
                .iter()
                .find(|example| example.label() == label)
                .unwrap_or_else(|| panic!("example `{label}` is in the data set"))
                .key()
                .to_owned()
        })
        .expect("the host window is open")
}

fn flow_bytes(snapshot: &Snapshot) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files = Vec::new();
    for repo in &snapshot.repos {
        for flow in &repo.flows {
            files.push((
                flow.path.clone(),
                fs::read(&flow.path).expect("the flow file reads"),
            ));
        }
    }
    files.sort();
    files
}

// ---- pure data-set tests ---------------------------------------------------

#[test]
fn the_data_set_lists_every_repo_current_first_and_omits_broken_and_builtin() {
    let scenario = scenario();
    let examples = examples_from_snapshot(&scenario.snapshot, Some(&scenario.beta));

    let labels: Vec<String> = examples.iter().map(|example| example.label()).collect();
    assert_eq!(
        labels,
        vec![
            "beta / implement",
            "beta / delivery",
            "alpha / alphaflow",
            "gamma / gammaflow",
        ],
        "the current repository comes first, then the others in snapshot order; \
         broken flows, the built-in-named flow and the broken-only repository are omitted"
    );
    let metas: Vec<String> = examples.iter().map(|example| example.meta()).collect();
    assert_eq!(
        metas,
        vec![
            "15 steps · 5 gates",
            "12 steps · 4 gates",
            "2 steps · 1 gate",
            "1 step · 0 gates",
        ],
        "every row carries its real steps/gates meta from the scanned graph"
    );
    assert_eq!(
        examples[0].accessible(),
        "beta / implement, 15 steps · 5 gates"
    );
    assert_eq!(examples[0].repo(), "beta");
    assert_eq!(examples[0].flow_label(), "implement");
    assert_eq!(examples[0].flow().source, FlowSource::Legacy);

    for example in &examples {
        assert!(
            example.flow().is_valid(),
            "only flows with a valid graph are offered: {}",
            example.label()
        );
        assert!(
            example.flow().problem.is_none(),
            "a broken flow is never offered: {}",
            example.label()
        );
        assert_ne!(example.flow_label(), BUILTIN_EXAMPLE_ID);
        let lower = example.label().to_lowercase();
        assert!(!lower.contains("broken"), "broken flows are omitted");
        assert!(
            !lower.contains("skill") && !lower.contains("template"),
            "the data set is repository flows only, never a skill/template entry"
        );
    }

    // Stable ids and selector-safe unique keys across rebuilds.
    let again = examples_from_snapshot(&scenario.snapshot, Some(&scenario.beta));
    let ids: Vec<&str> = examples.iter().map(|example| example.id()).collect();
    let keys: Vec<&str> = examples.iter().map(|example| example.key()).collect();
    assert_eq!(
        ids,
        again.iter().map(|example| example.id()).collect::<Vec<_>>()
    );
    assert_eq!(
        keys,
        again
            .iter()
            .map(|example| example.key())
            .collect::<Vec<_>>()
    );
    let mut unique = ids.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), ids.len(), "ids are unique");
    let mut unique = keys.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), keys.len(), "keys are unique");
    for key in &keys {
        assert!(
            !key.is_empty()
                && key
                    .chars()
                    .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-'),
            "key `{key}` is selector-safe"
        );
    }
    assert_eq!(keys[0], "beta-implement");
    assert_eq!(keys[1], "beta-delivery");

    // `None` (or an unknown current repository) keeps the snapshot order, with
    // the same omissions.
    let snapshot_order: Vec<String> = examples_from_snapshot(&scenario.snapshot, None)
        .iter()
        .map(|example| example.label())
        .collect();
    assert_eq!(
        snapshot_order,
        vec![
            "alpha / alphaflow",
            "gamma / gammaflow",
            "beta / implement",
            "beta / delivery",
        ]
    );
    let unknown: Vec<String> =
        examples_from_snapshot(&scenario.snapshot, Some(Path::new("/not/configured")))
            .iter()
            .map(|example| example.label())
            .collect();
    assert_eq!(unknown, snapshot_order);

    // The built-in skill entry is absent even though gamma carries a flow
    // named exactly like it.
    let gamma_flows = scenario
        .snapshot
        .repo(&scenario.gamma)
        .expect("gamma is scanned")
        .flows
        .iter()
        .map(FlowView::label)
        .collect::<Vec<_>>();
    assert!(
        gamma_flows.contains(&BUILTIN_EXAMPLE_ID.to_owned()),
        "the fixture really has a repo flow named like the built-in skill"
    );
    assert!(
        examples
            .iter()
            .all(|example| example.flow_label() != BUILTIN_EXAMPLE_ID)
    );
}

#[test]
fn injected_pairs_group_by_repository_with_the_current_one_first() {
    let scenario = scenario();
    let alpha = scenario
        .snapshot
        .repo(&scenario.alpha)
        .expect("alpha is scanned");
    let beta = scenario
        .snapshot
        .repo(&scenario.beta)
        .expect("beta is scanned");
    let alphaflow = alpha
        .flows
        .iter()
        .find(|flow| flow.id.as_deref() == Some("alphaflow"))
        .cloned()
        .expect("alphaflow is scanned");
    let broken = alpha
        .flows
        .iter()
        .find(|flow| flow.id.as_deref() == Some("broken"))
        .cloned()
        .expect("the broken alpha flow is scanned");
    assert!(broken.problem.is_some());
    let implement = beta
        .flows
        .iter()
        .find(|flow| flow.id.as_deref() == Some("implement"))
        .cloned()
        .expect("the legacy shipped flow is scanned");
    let delivery = beta
        .flows
        .iter()
        .find(|flow| flow.id.as_deref() == Some("delivery"))
        .cloned()
        .expect("delivery is scanned");

    let examples = examples_from_pairs(
        "beta",
        vec![
            ("other".to_owned(), alphaflow),
            ("beta".to_owned(), delivery),
            ("other".to_owned(), broken),
            ("beta".to_owned(), implement),
        ],
    );
    let labels: Vec<String> = examples.iter().map(|example| example.label()).collect();
    assert_eq!(
        labels,
        vec!["beta / delivery", "beta / implement", "other / alphaflow"],
        "the current repository group moves first and broken flows are dropped"
    );
}

// ---- minimal host ----------------------------------------------------------

/// Renders only the composer entity and records the events the repository
/// view will subscribe to once Task 15 embeds it.
struct Host {
    compose: Entity<FlowCompose>,
    events: Rc<RefCell<Vec<FlowComposeEvent>>>,
}

impl Host {
    fn new(
        snapshot: Snapshot,
        repo: PathBuf,
        authoring: Arc<dyn Authoring>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let events: Rc<RefCell<Vec<FlowComposeEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let compose =
            cx.new(|cx| FlowCompose::from_snapshot(&snapshot, &repo, authoring, window, cx));
        let sink = Rc::clone(&events);
        cx.subscribe(
            &compose,
            move |_host, _compose, event: &FlowComposeEvent, cx| {
                sink.borrow_mut().push(event.clone());
                cx.notify();
            },
        )
        .detach();
        Self { compose, events }
    }
}

impl Render for Host {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(theme::surface())
            .flex()
            .flex_col()
            .p(px(16.))
            .child(self.compose.clone())
    }
}

fn open_host(
    cx: &mut TestAppContext,
    snapshot: &Snapshot,
    repo: &Path,
) -> (WindowHandle<Host>, VisualTestContext) {
    open_host_with(cx, snapshot, repo, Arc::new(FakeAuthor::new()))
}

fn open_host_with(
    cx: &mut TestAppContext,
    snapshot: &Snapshot,
    repo: &Path,
    fake: Arc<FakeAuthor>,
) -> (WindowHandle<Host>, VisualTestContext) {
    ensure_probe_installer();
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let snapshot = snapshot.clone();
    let repo = repo.to_path_buf();
    let authoring: Arc<dyn Authoring> = fake;
    let handle = cx.open_window(size(px(1400.), px(1100.)), move |window, cx| {
        Host::new(snapshot, repo, authoring, window, cx)
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.update(|window, _| window.activate_window());
    settle(&mut visual);
    (handle, visual)
}

/// The composer installs a new flow's agent after it is added. A probe must
/// never write the real OpenCode or DSH config, so one no-op installer serves
/// the whole binary; the flow named `warninstall` gets a failed-install notice.
fn ensure_probe_installer() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        warp_flow::isolation_install::set_installer_for_probe(Some(Arc::new(|policy, _root| {
            if policy.flow == "warninstall" {
                warp_flow::isolation_install::InstallOutcome {
                    installed: false,
                    warning: Some("the agent could not be installed in the probe".to_owned()),
                }
            } else {
                warp_flow::isolation_install::InstallOutcome {
                    installed: true,
                    warning: None,
                }
            }
        })));
    });
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..5 {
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

fn events(handle: WindowHandle<Host>, cx: &mut VisualTestContext) -> Vec<FlowComposeEvent> {
    handle
        .read_with(cx, |host, _| host.events.borrow().clone())
        .expect("the host window is open")
}

fn selected_label(handle: WindowHandle<Host>, cx: &mut VisualTestContext) -> Option<String> {
    handle
        .read_with(cx, |host, cx| host.compose.read(cx).selected_label())
        .expect("the host window is open")
}

fn preview_selected(handle: WindowHandle<Host>, cx: &mut VisualTestContext) -> Option<String> {
    handle
        .read_with(cx, |host, cx| {
            host.compose.read(cx).preview_selected_step(cx)
        })
        .expect("the host window is open")
}

fn preview_open(handle: WindowHandle<Host>, cx: &mut VisualTestContext) -> bool {
    handle
        .read_with(cx, |host, cx| host.compose.read(cx).preview_open())
        .expect("the host window is open")
}

fn refresh(
    handle: WindowHandle<Host>,
    cx: &mut VisualTestContext,
    snapshot: &Snapshot,
    repo: &Path,
) {
    let snapshot = snapshot.clone();
    let repo = repo.to_path_buf();
    handle
        .update(cx, |host, _window, cx| {
            host.compose
                .update(cx, |compose, cx| compose.set_snapshot(&snapshot, &repo, cx));
        })
        .expect("the host window is open");
    settle(cx);
}

fn compose_state(handle: WindowHandle<Host>, cx: &mut VisualTestContext) -> ComposeState {
    handle
        .read_with(cx, |host, cx| host.compose.read(cx).state())
        .expect("the host window is open")
}

fn prompt_text(handle: WindowHandle<Host>, cx: &mut VisualTestContext) -> String {
    handle
        .read_with(cx, |host, cx| host.compose.read(cx).prompt_text(cx))
        .expect("the host window is open")
}

fn compose_error(handle: WindowHandle<Host>, cx: &mut VisualTestContext) -> Option<String> {
    handle
        .read_with(cx, |host, cx| {
            host.compose.read(cx).error().map(str::to_owned)
        })
        .expect("the host window is open")
}

fn draft_name(handle: WindowHandle<Host>, cx: &mut VisualTestContext) -> Option<String> {
    handle
        .read_with(cx, |host, cx| {
            host.compose
                .read(cx)
                .draft()
                .map(|draft| draft.workflow.name.clone())
        })
        .expect("the host window is open")
}

fn set_prompt(handle: WindowHandle<Host>, cx: &mut VisualTestContext, text: &str) {
    let text = text.to_owned();
    handle
        .update(cx, |host, window, cx| {
            host.compose
                .update(cx, |compose, cx| compose.set_prompt(text, window, cx));
        })
        .expect("the host window is open");
    settle(cx);
}

/// Offer the repository view's suggested prompt as the chip the composer
/// renders, exactly as the view's open path does.
fn offer(handle: WindowHandle<Host>, cx: &mut VisualTestContext, flow: Option<&str>) {
    let flow = flow.map(str::to_owned);
    handle
        .update(cx, |host, _window, cx| {
            let name = host.compose.read(cx).repo_name().to_owned();
            host.compose.update(cx, |compose, cx| {
                compose.offer_suggested_prompt(&name, flow.as_deref());
                cx.notify();
            });
        })
        .expect("the host window is open");
    settle(cx);
}

/// Offer one exact text as the suggestion chip, the way the composer renders
/// whatever its repository view handed it.
fn offer_text(handle: WindowHandle<Host>, cx: &mut VisualTestContext, text: &str) {
    let text = text.to_owned();
    handle
        .update(cx, |host, _window, cx| {
            host.compose.update(cx, |compose, cx| {
                compose.offer_suggestion_text(text);
                cx.notify();
            });
        })
        .expect("the host window is open");
    settle(cx);
}

/// The prefix of the suggestion chip's accessible name.
const SUGGESTION_LABEL_PREFIX: &str = "Use suggestion:";

/// Type into the prompt through the real field: click it, then send the text.
fn type_prompt(handle: WindowHandle<Host>, cx: &mut VisualTestContext, text: &str) {
    click(cx, "flow-compose-prompt");
    cx.simulate_input(text);
    settle(cx);
    assert_eq!(
        prompt_text(handle, cx),
        text,
        "the prompt field receives the typed description"
    );
}

/// The observed accessibility node of the one element with `label`, if any.
fn element_by_label(cx: &mut VisualTestContext, label: &str) -> Option<ElementSnapshot> {
    cx.update(|window, _| window.try_find_by_label(label))
}

/// Whether the control named `label` carries the accessibility disabled flag.
fn is_disabled(cx: &mut VisualTestContext, label: &str) -> bool {
    element_by_label(cx, label)
        .and_then(|element| element.disabled())
        .unwrap_or(false)
}

/// The suggestion chip's accessible name for `text`: the verb, then the text
/// it would insert, so a screen reader hears what the click does.
fn suggestion_label(text: &str) -> String {
    format!("{SUGGESTION_LABEL_PREFIX} {text}")
}

/// Advance the timer-driven authoring poll and paint until `done` holds.
fn pump_until(
    cx: &mut VisualTestContext,
    what: &str,
    mut done: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done(cx) {
        cx.executor()
            .advance_clock(AUTHOR_POLL_INTERVAL + Duration::from_millis(1));
        settle(cx);
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn advance_poll(cx: &mut VisualTestContext) {
    cx.executor()
        .advance_clock(AUTHOR_POLL_INTERVAL + Duration::from_millis(1));
    settle(cx);
}

/// Select `repo / flow` by clicking its picker row: the row selects directly,
/// closes the inline menu and never opens the preview.
fn select_example(handle: WindowHandle<Host>, cx: &mut VisualTestContext, label: &str) {
    click(cx, "flow-compose-example-trigger");
    let key = example_key(handle, cx, label);
    click(cx, &format!("flow-compose-example-row-{key}"));
    assert_eq!(selected_label(handle, cx).as_deref(), Some(label));
    assert!(
        !preview_open(handle, cx),
        "a row click never opens the preview"
    );
    assert_no_selector(cx, "flow-compose-example-panel");
    assert_label(cx, &format!("Example workflow: {label}"));
}

fn assert_no_skill_or_builtin_labels(cx: &mut VisualTestContext) {
    let labels: Vec<String> = cx.update(|window, _| {
        window
            .elements()
            .into_iter()
            .filter_map(|element| element.label().map(str::to_owned))
            .collect()
    });
    for label in &labels {
        let lower = label.to_lowercase();
        assert!(
            !lower.contains("warp-flow-example-flow"),
            "the built-in example must never be offered: {label:?}"
        );
        // The draft card names the flow's automatic agent isolation; that is
        // a status line, not a skill or template entry the composer offers.
        if lower.starts_with("agent isolation:") {
            continue;
        }
        assert!(
            !lower.contains("skill") && !lower.contains("template"),
            "the composer has no skill/template entry: {label:?}"
        );
    }
}

// ---- picker and preview ----------------------------------------------------

#[gpui_kit::gpui::test]
fn the_picker_groups_every_repo_and_views_a_flow_in_the_shared_preview(cx: &mut TestAppContext) {
    let scenario = scenario();
    let (handle, mut cx) = open_host(cx, &scenario.snapshot, &scenario.beta);

    // Collapsed: the small label heading, the placeholder, no list and no
    // preview.
    assert_selector(&mut cx, "flow-compose");
    assert_selector(&mut cx, "flow-compose-title");
    assert_selector(&mut cx, "flow-compose-prompt");
    assert_selector(&mut cx, "flow-compose-example");
    assert_selector(&mut cx, "flow-compose-example-label");
    assert_no_selector(&mut cx, "flow-compose-prompt-label");
    assert_no_label(&mut cx, "Describe the flow");
    assert_label(&mut cx, &format!("Example workflow: {PICKER_PLACEHOLDER}"));
    assert_no_selector(&mut cx, "flow-compose-example-panel");
    assert_no_selector(&mut cx, "flow-compose-preview");
    assert_eq!(labels(handle, &mut cx).len(), 4);

    // The "New flow" heading is the design's small label, not a screen title.
    let title_bounds = cx.debug_bounds(selector("flow-compose-title")).unwrap();
    let prompt_bounds = cx.debug_bounds(selector("flow-compose-prompt")).unwrap();
    assert!(
        prompt_bounds.origin.y >= title_bounds.origin.y + title_bounds.size.height,
        "the prompt sits under the small New flow label"
    );
    assert!(
        title_bounds.size.height < px(24.),
        "the New flow label is compact, not a screen-title heading"
    );

    // The trigger is full width (no 440 px cap) and carries the flow glyph and
    // chevron; the Example workflow label sits above it, not beside it.
    let trigger_bounds = cx
        .debug_bounds(selector("flow-compose-example-trigger"))
        .unwrap();
    let label_bounds = cx
        .debug_bounds(selector("flow-compose-example-label"))
        .unwrap();
    assert!(
        trigger_bounds.size.width > px(600.),
        "the trigger spans the composer width"
    );
    assert!(
        label_bounds.origin.y + label_bounds.size.height <= trigger_bounds.origin.y,
        "the Example workflow label sits above the trigger"
    );
    assert!(
        prompt_bounds.origin.y + prompt_bounds.size.height <= label_bounds.origin.y,
        "the prompt comes before the example picker"
    );
    assert_eq!(
        prompt_bounds.size.height,
        px(theme::scaled(78.)),
        "the textarea uses the design's ~78 px height"
    );

    // Open: None, three repository groups (current first) and four flow rows.
    click(&mut cx, "flow-compose-example-trigger");
    assert_selector(&mut cx, "flow-compose-example-panel");
    assert_selector(&mut cx, "flow-compose-example-list");
    assert_selector(&mut cx, "flow-compose-example-none");
    assert_label(&mut cx, "None — use no example workflow");
    assert_selector(&mut cx, "flow-compose-example-group-0");
    assert_selector(&mut cx, "flow-compose-example-group-1");
    assert_selector(&mut cx, "flow-compose-example-group-2");
    assert_no_selector(&mut cx, "flow-compose-example-group-3");
    assert_no_selector(&mut cx, "flow-compose-example-empty");
    assert_label(&mut cx, "beta");
    assert_label(&mut cx, "alpha");
    assert_label(&mut cx, "gamma");
    assert_no_label(&mut cx, "delta");

    // The menu is inline under the trigger: in the card's flow it pushes the
    // action row down instead of floating over it.
    let panel_bounds = cx
        .debug_bounds(selector("flow-compose-example-panel"))
        .unwrap();
    let generate_bounds = cx.debug_bounds(selector("flow-compose-generate")).unwrap();
    assert!(
        panel_bounds.origin.y >= trigger_bounds.origin.y + trigger_bounds.size.height,
        "the menu opens directly under the trigger"
    );
    assert!(
        panel_bounds.size.width >= trigger_bounds.size.width - px(1.),
        "the inline menu spans the trigger's width"
    );
    assert!(
        generate_bounds.origin.y >= panel_bounds.origin.y + panel_bounds.size.height,
        "the open menu is in flow above the Generate/Cancel row, not a floating popover"
    );

    let group_y = |cx: &mut VisualTestContext, name: &str| {
        cx.debug_bounds(selector(name))
            .unwrap_or_else(|| panic!("{name} is missing"))
            .origin
            .y
    };
    assert!(
        group_y(&mut cx, "flow-compose-example-none")
            < group_y(&mut cx, "flow-compose-example-group-0"),
        "None sits above the groups"
    );
    assert!(
        group_y(&mut cx, "flow-compose-example-group-0")
            < group_y(&mut cx, "flow-compose-example-group-1")
            && group_y(&mut cx, "flow-compose-example-group-1")
                < group_y(&mut cx, "flow-compose-example-group-2"),
        "the current repository's group is first, then the others in snapshot order"
    );

    let keys: Vec<(String, String)> = labels(handle, &mut cx)
        .into_iter()
        .map(|label| {
            let key = example_key(handle, &mut cx, &label);
            (label, key)
        })
        .collect();
    for (label, key) in &keys {
        assert_selector(&mut cx, &format!("flow-compose-example-row-{key}"));
        assert_selector(&mut cx, &format!("flow-compose-example-view-{key}"));
        let accessible_row = handle
            .read_with(&cx, |host, cx| {
                host.compose
                    .read(cx)
                    .examples()
                    .iter()
                    .find(|example| example.label() == *label)
                    .map(|example| format!("Select {}, {}", example.label(), example.meta()))
            })
            .expect("the host window is open")
            .expect("the example row");
        assert_label(&mut cx, &accessible_row);
        assert_label(&mut cx, &format!("View {label}"));
    }
    assert!(
        keys.iter()
            .any(|(label, _)| label.as_str() == "beta / implement")
    );
    assert!(keys.iter().all(|(label, _)| !label.contains("broken")));

    // No skill/template picker and no built-in example entry in the list.
    let frame_labels: Vec<String> = cx.update(|window, _| {
        window
            .elements()
            .into_iter()
            .filter_map(|element| element.label().map(str::to_owned))
            .collect()
    });
    for label in &frame_labels {
        let lower = label.to_lowercase();
        assert!(
            !lower.contains("warp-flow-example-flow"),
            "the built-in example must not be offered: {label:?}"
        );
        assert!(
            !lower.contains("skill") && !lower.contains("template"),
            "the picker has no skill/template entry: {label:?}"
        );
    }

    // View opens the shared read-only preview under its own modal header.
    let delivery_key = example_key(handle, &mut cx, "beta / delivery");
    click(
        &mut cx,
        &format!("flow-compose-example-view-{delivery_key}"),
    );
    assert_no_selector(&mut cx, "flow-compose-example-panel");
    assert_selector(&mut cx, "flow-compose-preview-backdrop");
    assert_selector(&mut cx, "flow-compose-preview");
    assert_selector(&mut cx, "flow-compose-preview-title");
    assert_selector(&mut cx, "flow-compose-preview-icon");
    assert_selector(&mut cx, "flow-compose-preview-body");
    assert_selector(&mut cx, "flow-compose-preview-close");
    assert_selector(&mut cx, "flow-compose-preview-close-footer");
    assert_selector(&mut cx, "flow-compose-preview-use");
    assert_selector(&mut cx, "flow-compose-preview-hint");
    assert_label(&mut cx, "beta / delivery");
    assert_label(&mut cx, "Example preview: beta / delivery");
    assert_label(&mut cx, "Example workflow");
    assert_label(&mut cx, "Close preview");
    assert_no_label(&mut cx, "Read-only preview");

    // The dialog follows the design's wide proportions: <= 920 px, not the
    // old 1120 px / 92%-height card.
    let dialog_bounds = cx.debug_bounds(selector("flow-compose-preview")).unwrap();
    assert!(
        dialog_bounds.size.width <= px(theme::scaled(920.)),
        "the preview dialog is at most 920 px wide"
    );
    assert!(
        dialog_bounds.size.height < px(theme::scaled(900.)),
        "the preview dialog hugs its content rather than filling the viewport height"
    );
    assert!(preview_open(handle, &mut cx));
    assert_eq!(
        handle
            .read_with(&cx, |host, cx| host.compose.read(cx).preview_label())
            .expect("the host window is open"),
        Some("beta / delivery".to_owned())
    );

    // The body is Flow detail's preview mode: its read-only diagram, facts,
    // inspector and loops with the preview prefix, never the detail screen's
    // chrome or the editor.
    for name in [
        "flow-example-preview-page",
        "flow-example-preview-graph-head",
        "flow-example-preview-graph-title",
        "flow-example-preview-graph-hint",
        "flow-example-preview-flow-facts",
        "flow-example-preview-inspector-divider",
        "flow-example-preview-column",
        "flow-example-preview-diagram",
        "flow-example-preview-inspector",
        "flow-example-preview-loops",
        "flow-example-preview-loops-title",
        "flow-example-preview-step-kind",
        "flow-example-preview-step-title",
        "flow-example-preview-node-plan",
    ] {
        assert_selector(&mut cx, name);
    }
    for name in [
        "flow-example-preview-facts-strip",
        "flow-example-preview-read-only",
        "flow-example-preview-header",
        "flow-example-preview-back",
        "flow-example-preview-meta",
        "flow-flowdetail-page",
        "flow-flowdetail-header",
        "flow-flowdetail-open-editor",
        "flow-flowdetail-back",
        "flow-workflow-add",
        "flow-workflow-save",
        "flow-workflow-inspector",
        "flow-compose-preview-edit",
        "flow-compose-preview-add",
        "flow-compose-preview-save",
    ] {
        assert_no_selector(&mut cx, name);
    }
    assert_eq!(preview_selected(handle, &mut cx).as_deref(), Some("plan"));

    // A diagram node selects its step and the shared inspector follows.
    click(&mut cx, "flow-example-preview-node-approve-plan");
    assert_eq!(
        preview_selected(handle, &mut cx).as_deref(),
        Some("approve-plan")
    );
    assert_selector(&mut cx, "flow-example-preview-selected-approve-plan");
    assert_no_selector(&mut cx, "flow-example-preview-selected-plan");
    assert_label(&mut cx, "Id: approve-plan");
    assert_label(&mut cx, "Kind: question");
    assert_no_selector(&mut cx, "flow-example-preview-section-harness");
    assert_no_selector(&mut cx, "flow-example-preview-section-gate");

    // Close without Use leaves the selection alone and restores the picker.
    click(&mut cx, "flow-compose-preview-close");
    assert!(!preview_open(handle, &mut cx));
    assert_no_selector(&mut cx, "flow-compose-preview");
    assert_no_selector(&mut cx, "flow-example-preview-page");
    assert_eq!(selected_label(handle, &mut cx), None);
    assert_no_selector(&mut cx, "flow-compose-example-based-on");
    assert_no_selector(&mut cx, "flow-compose-draft-based-on");
    assert_label(&mut cx, &format!("Example workflow: {PICKER_PLACEHOLDER}"));
}

#[gpui_kit::gpui::test]
fn use_as_example_sets_the_transient_label_and_none_clears_it(cx: &mut TestAppContext) {
    let scenario = scenario();
    let before = flow_bytes(&scenario.snapshot);
    let (handle, mut cx) = open_host(cx, &scenario.snapshot, &scenario.beta);

    // View beta / delivery, then Use as example.
    click(&mut cx, "flow-compose-example-trigger");
    let delivery_key = example_key(handle, &mut cx, "beta / delivery");
    click(
        &mut cx,
        &format!("flow-compose-example-view-{delivery_key}"),
    );
    click(&mut cx, "flow-compose-preview-use");

    assert!(!preview_open(handle, &mut cx));
    assert_no_selector(&mut cx, "flow-compose-preview");
    assert_no_selector(&mut cx, "flow-compose-example-panel");
    assert_eq!(
        selected_label(handle, &mut cx).as_deref(),
        Some("beta / delivery")
    );
    assert_label(&mut cx, "Example workflow: beta / delivery");
    assert_no_selector(&mut cx, "flow-compose-example-based-on");
    assert_no_selector(&mut cx, "flow-compose-draft-based-on");
    assert_no_label(&mut cx, "Based on beta / delivery");
    assert_eq!(
        events(handle, &mut cx),
        vec![FlowComposeEvent::ExampleChanged(Some(
            "beta / delivery".to_owned()
        ))]
    );

    // The selected example previews as already selected: the footer names it
    // **Selected** and its quiet Close leaves the selection alone.
    click(&mut cx, "flow-compose-example-trigger");
    click(
        &mut cx,
        &format!("flow-compose-example-view-{delivery_key}"),
    );
    assert!(preview_open(handle, &mut cx));
    assert_label(&mut cx, "Example workflow");
    click(&mut cx, "flow-compose-preview-use");
    assert!(!preview_open(handle, &mut cx));
    assert_no_selector(&mut cx, "flow-compose-example-panel");
    assert_eq!(
        selected_label(handle, &mut cx).as_deref(),
        Some("beta / delivery")
    );
    assert_eq!(
        events(handle, &mut cx).len(),
        1,
        "the Selected button closes the preview without repeating the selection"
    );

    // Task 14's Generate handoff: the label and the example's TOML, reference
    // only. The TOML is the validated flow and names no `based_on` field.
    let handoff = handle
        .read_with(&cx, |host, cx| {
            host.compose.read(cx).selected_author_example()
        })
        .expect("the host window is open")
        .expect("an example is selected");
    assert_eq!(handoff.repo, "beta");
    assert_eq!(handoff.flow, "delivery");
    assert_eq!(handoff.label(), "beta / delivery");
    assert!(
        !handoff.toml.contains("based_on"),
        "based_on is transient UI state, never part of the example TOML"
    );
    let graph = Workflow::parse(&handoff.toml).expect("the example TOML parses");
    assert_eq!(graph.name, "delivery");
    assert_eq!(graph.steps.len(), 12);

    // Viewing another flow and closing without Use keeps the selection.
    click(&mut cx, "flow-compose-example-trigger");
    let alpha_key = example_key(handle, &mut cx, "alpha / alphaflow");
    click(&mut cx, &format!("flow-compose-example-view-{alpha_key}"));
    assert_label(&mut cx, "alpha / alphaflow");
    assert!(preview_open(handle, &mut cx));
    click(&mut cx, "flow-compose-preview-close-footer");
    assert!(!preview_open(handle, &mut cx));
    assert_eq!(
        selected_label(handle, &mut cx).as_deref(),
        Some("beta / delivery")
    );
    assert_label(&mut cx, "Example workflow: beta / delivery");
    assert_no_selector(&mut cx, "flow-compose-draft-based-on");
    assert_eq!(
        events(handle, &mut cx).len(),
        1,
        "closing a preview does not change the selection"
    );

    // None clears the example and the transient label.
    click(&mut cx, "flow-compose-example-trigger");
    click(&mut cx, "flow-compose-example-none");
    assert_eq!(selected_label(handle, &mut cx), None);
    assert_no_selector(&mut cx, "flow-compose-example-based-on");
    assert_no_selector(&mut cx, "flow-compose-draft-based-on");
    assert_no_label(&mut cx, "Based on beta / delivery");
    assert_label(&mut cx, &format!("Example workflow: {PICKER_PLACEHOLDER}"));
    assert_eq!(
        events(handle, &mut cx),
        vec![
            FlowComposeEvent::ExampleChanged(Some("beta / delivery".to_owned())),
            FlowComposeEvent::ExampleChanged(None),
        ]
    );

    // Nothing was added, edited or written: every flow file is byte-identical
    // and no file carries a based_on field.
    assert_eq!(flow_bytes(&scenario.snapshot), before);
    for (_, bytes) in &before {
        assert!(!String::from_utf8_lossy(bytes).contains("based_on"));
    }
}

#[gpui_kit::gpui::test]
fn the_picker_and_preview_are_keyboard_reachable_and_close_on_outside(cx: &mut TestAppContext) {
    let scenario = scenario();
    let (handle, mut cx) = open_host(cx, &scenario.snapshot, &scenario.beta);

    // A click focuses the trigger and opens the list.
    click(&mut cx, "flow-compose-example-trigger");
    assert_selector(&mut cx, "flow-compose-example-panel");

    // Escape closes the list; focus stays on the trigger.
    cx.simulate_keystrokes("escape");
    settle(&mut cx);
    assert_no_selector(&mut cx, "flow-compose-example-panel");

    // Enter on the focused trigger opens the list again.
    cx.simulate_keystrokes("enter");
    settle(&mut cx);
    assert_selector(&mut cx, "flow-compose-example-panel");

    // Down moves from None to the first example (beta / implement); Enter
    // selects that example directly, closes the menu, emits ExampleChanged
    // and never opens the preview.
    cx.simulate_keystrokes("down");
    settle(&mut cx);
    cx.simulate_keystrokes("enter");
    settle(&mut cx);
    assert!(!preview_open(handle, &mut cx));
    assert_no_selector(&mut cx, "flow-compose-preview");
    assert_no_selector(&mut cx, "flow-compose-example-panel");
    assert_eq!(
        selected_label(handle, &mut cx).as_deref(),
        Some("beta / implement")
    );
    assert_label(&mut cx, "Example workflow: beta / implement");
    assert_eq!(
        events(handle, &mut cx),
        vec![FlowComposeEvent::ExampleChanged(Some(
            "beta / implement".to_owned()
        ))]
    );

    // Focus stayed on the trigger: Enter opens the list again. Home moves to
    // None and Enter clears the selection; Down then Space selects the first
    // example (the active row), still without a preview.
    cx.simulate_keystrokes("enter");
    settle(&mut cx);
    assert_selector(&mut cx, "flow-compose-example-panel");
    cx.simulate_keystrokes("home");
    settle(&mut cx);
    cx.simulate_keystrokes("enter");
    settle(&mut cx);
    assert_eq!(selected_label(handle, &mut cx), None);
    assert_no_selector(&mut cx, "flow-compose-example-panel");
    assert_label(&mut cx, &format!("Example workflow: {PICKER_PLACEHOLDER}"));
    cx.simulate_keystrokes("enter");
    settle(&mut cx);
    assert_selector(&mut cx, "flow-compose-example-panel");
    cx.simulate_keystrokes("down");
    settle(&mut cx);
    cx.simulate_keystrokes("space");
    settle(&mut cx);
    assert_eq!(
        selected_label(handle, &mut cx).as_deref(),
        Some("beta / implement")
    );
    assert_no_selector(&mut cx, "flow-compose-example-panel");
    assert!(!preview_open(handle, &mut cx));
    assert_eq!(
        events(handle, &mut cx),
        vec![
            FlowComposeEvent::ExampleChanged(Some("beta / implement".to_owned())),
            FlowComposeEvent::ExampleChanged(None),
            FlowComposeEvent::ExampleChanged(Some("beta / implement".to_owned())),
        ]
    );

    // The View button still opens the existing preview; Enter inside it is
    // Use as example (the preview's own default action).
    click(&mut cx, "flow-compose-example-trigger");
    let delivery_key = example_key(handle, &mut cx, "beta / delivery");
    click(
        &mut cx,
        &format!("flow-compose-example-view-{delivery_key}"),
    );
    assert!(preview_open(handle, &mut cx));
    assert_label(&mut cx, "beta / delivery");
    cx.simulate_keystrokes("enter");
    settle(&mut cx);
    assert!(!preview_open(handle, &mut cx));
    assert_eq!(
        selected_label(handle, &mut cx).as_deref(),
        Some("beta / delivery")
    );
    assert_label(&mut cx, "Example workflow: beta / delivery");
    assert_eq!(
        events(handle, &mut cx).len(),
        4,
        "Use as example from the preview emits one more ExampleChanged"
    );

    // Escape in the preview closes it without choosing; focus returns to the
    // trigger, so Enter opens the picker again.
    click(&mut cx, "flow-compose-example-trigger");
    let alpha_key = example_key(handle, &mut cx, "alpha / alphaflow");
    click(&mut cx, &format!("flow-compose-example-view-{alpha_key}"));
    assert!(preview_open(handle, &mut cx));
    cx.simulate_keystrokes("escape");
    settle(&mut cx);
    assert!(!preview_open(handle, &mut cx));
    assert_eq!(
        selected_label(handle, &mut cx).as_deref(),
        Some("beta / delivery")
    );
    cx.simulate_keystrokes("enter");
    settle(&mut cx);
    assert_selector(&mut cx, "flow-compose-example-panel");
    cx.simulate_keystrokes("escape");
    settle(&mut cx);

    // A click outside the picker closes the inline menu.
    click(&mut cx, "flow-compose-example-trigger");
    click(&mut cx, "flow-compose-title");
    assert_no_selector(&mut cx, "flow-compose-example-panel");

    // A second click on the trigger while open closes the list itself.
    click(&mut cx, "flow-compose-example-trigger");
    assert_selector(&mut cx, "flow-compose-example-panel");
    click(&mut cx, "flow-compose-example-trigger");
    assert_no_selector(&mut cx, "flow-compose-example-panel");
}

#[gpui_kit::gpui::test]
fn an_empty_data_set_offers_none_and_says_there_are_no_examples(cx: &mut TestAppContext) {
    let scenario = scenario();
    let delta = scenario
        .snapshot
        .repos
        .iter()
        .find(|repo| repo.name == "delta")
        .expect("delta is scanned")
        .path
        .clone();
    // Only the broken-only repository is configured: the list is truly empty
    // and the picker says so instead of inventing an entry.
    let only_broken = store::scan(std::slice::from_ref(&delta));
    assert!(
        only_broken.repos[0]
            .flows
            .iter()
            .all(|flow| !flow.is_valid())
    );
    let (handle, mut cx) = open_host(cx, &only_broken, &delta);
    assert_eq!(labels(handle, &mut cx), Vec::<String>::new());
    assert_label(&mut cx, &format!("Example workflow: {PICKER_PLACEHOLDER}"));

    click(&mut cx, "flow-compose-example-trigger");
    assert_selector(&mut cx, "flow-compose-example-panel");
    assert_selector(&mut cx, "flow-compose-example-none");
    assert_selector(&mut cx, "flow-compose-example-empty");
    assert_label(&mut cx, "No existing workflows are available as examples.");
    assert_no_selector(&mut cx, "flow-compose-example-group-0");
    assert_no_selector(&mut cx, "flow-compose-preview");
}

#[gpui_kit::gpui::test]
fn a_refresh_keeps_the_selection_and_leaving_the_repo_clears_it(cx: &mut TestAppContext) {
    let scenario = scenario();
    let (handle, mut cx) = open_host(cx, &scenario.snapshot, &scenario.beta);

    // Select beta / delivery.
    click(&mut cx, "flow-compose-example-trigger");
    let delivery_key = example_key(handle, &mut cx, "beta / delivery");
    click(
        &mut cx,
        &format!("flow-compose-example-view-{delivery_key}"),
    );
    click(&mut cx, "flow-compose-preview-use");
    assert_eq!(
        selected_label(handle, &mut cx).as_deref(),
        Some("beta / delivery")
    );

    // A scan refresh of the same repository keeps the selection and its label.
    refresh(handle, &mut cx, &scenario.snapshot, &scenario.beta);
    assert_eq!(
        selected_label(handle, &mut cx).as_deref(),
        Some("beta / delivery")
    );
    assert_label(&mut cx, "Example workflow: beta / delivery");

    // Even when the refreshed scan no longer carries that example, the
    // transient selection is not reset (leaving the repo is the reset).
    let mut without_beta = scenario.snapshot.clone();
    without_beta.repos.retain(|repo| repo.path != scenario.beta);
    refresh(handle, &mut cx, &without_beta, &scenario.beta);
    assert_eq!(
        selected_label(handle, &mut cx).as_deref(),
        Some("beta / delivery")
    );
    assert_label(&mut cx, "Example workflow: beta / delivery");

    // Leaving for another repository clears the transient selection.
    refresh(handle, &mut cx, &scenario.snapshot, &scenario.alpha);
    assert_eq!(selected_label(handle, &mut cx), None);
    assert_no_selector(&mut cx, "flow-compose-example-based-on");
    assert_no_selector(&mut cx, "flow-compose-draft-based-on");
    assert_label(&mut cx, &format!("Example workflow: {PICKER_PLACEHOLDER}"));
    assert_eq!(
        events(handle, &mut cx),
        vec![
            FlowComposeEvent::ExampleChanged(Some("beta / delivery".to_owned())),
            FlowComposeEvent::ExampleChanged(None),
        ]
    );
    let repo_name = handle
        .read_with(&cx, |host, cx| host.compose.read(cx).repo_name().to_owned())
        .expect("the host window is open");
    assert_eq!(repo_name, "alpha");
}

// ---- prompt, Generate, draft, Add, Discard, Cancel -------------------------

#[gpui_kit::gpui::test]
fn the_prompt_is_empty_by_default_and_generate_requires_a_description(cx: &mut TestAppContext) {
    let scenario = scenario();
    let fake = Arc::new(FakeAuthor::new());
    let before = tree_fingerprint(&scenario.beta);
    let (handle, mut cx) = open_host_with(cx, &scenario.snapshot, &scenario.beta, fake.clone());

    // Empty by default: no fixture prefill, no draft, no Add.
    assert_selector(&mut cx, "flow-compose-prompt");
    assert_selector(&mut cx, "flow-compose-generate");
    assert_selector(&mut cx, "flow-compose-cancel");
    assert_label(&mut cx, "Flow description");
    assert_no_selector(&mut cx, "flow-compose-prompt-label");
    assert_no_label(&mut cx, "Describe the flow");
    assert_eq!(PROMPT_PLACEHOLDER, "What should this flow do?");
    assert_eq!(prompt_text(handle, &mut cx), "");
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Composing);
    assert!(
        !is_disabled(&mut cx, GENERATE_LABEL),
        "an empty description never draws an enabled Generate"
    );
    assert_no_selector(&mut cx, "flow-compose-draft");
    assert_no_selector(&mut cx, "flow-compose-add");
    assert_no_selector(&mut cx, "flow-compose-error");

    // Cancel is the quiet neighbour of Generate in the bottom action row, not
    // a top-right heading control.
    let generate_bounds = cx.debug_bounds(selector("flow-compose-generate")).unwrap();
    let cancel_bounds = cx.debug_bounds(selector("flow-compose-cancel")).unwrap();
    assert!(
        generate_bounds.origin.y == cancel_bounds.origin.y,
        "Generate and Cancel share the action row"
    );
    assert!(
        cancel_bounds.origin.x > generate_bounds.origin.x + generate_bounds.size.width,
        "Cancel sits beside Generate"
    );
    let title_bounds = cx.debug_bounds(selector("flow-compose-title")).unwrap();
    assert!(
        cancel_bounds.origin.y > title_bounds.origin.y + title_bounds.size.height,
        "there is no Cancel control in the heading"
    );

    // The empty-prompt Generate button is drawn disabled; pressing it still
    // reaches no host and surfaces the prompt requirement inline.
    click(&mut cx, "flow-compose-generate");
    assert!(
        fake.attempts().is_empty(),
        "an empty description never reaches the authoring host"
    );
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Error);
    let error = compose_error(handle, &mut cx).expect("the prompt refusal is shown inline");
    assert!(error.contains("description is required"), "{error}");
    assert_selector(&mut cx, "flow-compose-error");
    assert_no_selector(&mut cx, "flow-compose-draft");
    assert_no_selector(&mut cx, "flow-compose-add");

    // Typing through the real field clears the stale error; the prompt is the
    // only thing sent and nothing is written.
    type_prompt(handle, &mut cx, "Add a lint gate after tests");
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Composing);
    assert_no_selector(&mut cx, "flow-compose-error");
    assert!(
        !is_disabled(&mut cx, GENERATE_LABEL),
        "a description arms Generate"
    );
    assert!(fake.attempts().is_empty());
    assert_eq!(tree_fingerprint(&scenario.beta), before);
}

#[gpui_kit::gpui::test]
fn cancel_while_composing_closes_the_card_and_clears_the_form(cx: &mut TestAppContext) {
    let scenario = scenario();
    let fake = Arc::new(FakeAuthor::new());
    let before = tree_fingerprint(&scenario.beta);
    let (handle, mut cx) = open_host_with(cx, &scenario.snapshot, &scenario.beta, fake.clone());

    select_example(handle, &mut cx, "beta / delivery");
    type_prompt(handle, &mut cx, "A flow I decide not to draft");
    click(&mut cx, "flow-compose-cancel");

    assert_eq!(compose_state(handle, &mut cx), ComposeState::Composing);
    assert_eq!(prompt_text(handle, &mut cx), "");
    assert_eq!(selected_label(handle, &mut cx), None);
    assert_no_selector(&mut cx, "flow-compose-example-based-on");
    assert_no_selector(&mut cx, "flow-compose-draft-based-on");
    assert_no_selector(&mut cx, "flow-compose-error");
    assert_no_selector(&mut cx, "flow-compose-progress");
    assert_no_selector(&mut cx, "flow-compose-draft");
    assert_no_selector(&mut cx, "flow-compose-add");
    assert!(
        fake.attempts().is_empty(),
        "Cancel while composing starts nothing"
    );
    assert_eq!(
        events(handle, &mut cx),
        vec![
            FlowComposeEvent::ExampleChanged(Some("beta / delivery".to_owned())),
            FlowComposeEvent::ExampleChanged(None),
            FlowComposeEvent::Closed,
        ]
    );
    assert_eq!(tree_fingerprint(&scenario.beta), before);
}

#[gpui_kit::gpui::test]
fn reset_drops_an_unsaved_finished_draft_without_writing(cx: &mut TestAppContext) {
    let scenario = scenario();
    let fake = Arc::new(FakeAuthor::new());
    let before = tree_fingerprint(&scenario.beta);
    let (handle, mut cx) = open_host_with(cx, &scenario.snapshot, &scenario.beta, fake.clone());

    select_example(handle, &mut cx, "beta / delivery");
    type_prompt(handle, &mut cx, "A flow to reset away");
    click(&mut cx, "flow-compose-generate");
    fake.finish_done(&scenario.beta, draft_for("unsaved"));
    pump_until(&mut cx, "the unsaved draft", |cx| {
        cx.debug_bounds(selector("flow-compose-draft")).is_some()
    });
    assert_eq!(compose_state(handle, &mut cx), ComposeState::DraftReady);
    assert_selector(&mut cx, "flow-compose-add");

    handle
        .update(&mut cx, |host, _window, cx| {
            host.compose.update(cx, |compose, cx| compose.reset(cx));
        })
        .expect("the host window is open");
    settle(&mut cx);

    assert_eq!(compose_state(handle, &mut cx), ComposeState::Composing);
    assert_eq!(draft_name(handle, &mut cx), None);
    assert_eq!(prompt_text(handle, &mut cx), "");
    assert_eq!(selected_label(handle, &mut cx), None);
    assert_no_selector(&mut cx, "flow-compose-draft");
    assert_no_selector(&mut cx, "flow-compose-add");
    assert!(
        events(handle, &mut cx)
            .iter()
            .all(|event| !matches!(event, FlowComposeEvent::Added { .. })),
        "resetting an unsaved draft never writes or emits Added"
    );
    assert_eq!(
        tree_fingerprint(&scenario.beta),
        before,
        "an unsaved finished draft is dropped without writing"
    );
}

#[gpui_kit::gpui::test]
fn generate_passes_the_example_progresses_and_only_a_validated_draft_is_addable(
    cx: &mut TestAppContext,
) {
    let scenario = scenario();
    let fake = Arc::new(FakeAuthor::new());
    let before = tree_fingerprint(&scenario.beta);
    let (handle, mut cx) = open_host_with(cx, &scenario.snapshot, &scenario.beta, fake.clone());
    let description = "Add a review step after tests";

    select_example(handle, &mut cx, "beta / delivery");
    type_prompt(handle, &mut cx, description);
    click(&mut cx, "flow-compose-generate");

    // Progress is visible, Cancel works, and no draft or Add exists yet.
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Generating);
    assert_selector(&mut cx, "flow-compose-progress");
    assert_selector(&mut cx, "flow-compose-cancel");
    assert_no_selector(&mut cx, "flow-compose-draft");
    assert_no_selector(&mut cx, "flow-compose-add");
    assert_eq!(prompt_text(handle, &mut cx), description);
    assert_eq!(
        selected_label(handle, &mut cx).as_deref(),
        Some("beta / delivery")
    );

    let starts = fake.starts();
    assert_eq!(
        starts.len(),
        1,
        "one explicit Generate reaches the host once"
    );
    let request = &starts[0];
    assert_eq!(request.target, scenario.beta);
    assert_eq!(request.description, description);
    let example = request
        .example
        .as_ref()
        .expect("the selected example is passed to authoring");
    assert_eq!(example.label(), "beta / delivery");
    let example_graph = Workflow::parse(&example.toml).expect("the example TOML parses");
    assert_eq!(example_graph.name, "delivery");
    assert_eq!(example_graph.steps.len(), 12);
    assert!(
        !example.toml.contains("based_on"),
        "based_on stays transient UI state, never part of the example"
    );

    // A second Generate while generating is refused at the UI and never
    // reaches the host.
    click(&mut cx, "flow-compose-generate");
    handle
        .update(&mut cx, |host, _window, cx| {
            host.compose.update(cx, |compose, cx| compose.generate(cx));
        })
        .expect("the host window is open");
    settle(&mut cx);
    assert_eq!(fake.attempts().len(), 1, "one draft at a time");
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Generating);

    // A same-repository refresh keeps the prompt, example and active job.
    refresh(handle, &mut cx, &scenario.snapshot, &scenario.beta);
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Generating);
    assert_eq!(prompt_text(handle, &mut cx), description);
    assert_eq!(
        selected_label(handle, &mut cx).as_deref(),
        Some("beta / delivery")
    );
    assert!(
        fake.cancels().is_empty(),
        "a refresh does not cancel the job"
    );
    assert_eq!(fake.starts().len(), 1);

    // The fake host finishes; the timer poll adopts the draft without any
    // user input.
    fake.finish_done(&scenario.beta, draft_for("reviewcheck"));
    pump_until(&mut cx, "the validated draft card", |cx| {
        cx.debug_bounds(selector("flow-compose-draft")).is_some()
    });
    assert_eq!(compose_state(handle, &mut cx), ComposeState::DraftReady);
    assert_eq!(draft_name(handle, &mut cx).as_deref(), Some("reviewcheck"));
    assert_no_selector(&mut cx, "flow-compose-progress");
    assert_selector(&mut cx, "flow-compose-draft");
    assert_selector(&mut cx, "flow-compose-draft-name");
    assert_no_selector(&mut cx, "flow-compose-draft-id");
    assert_selector(&mut cx, "flow-compose-draft-meta");
    assert_selector(&mut cx, "flow-compose-draft-chain");
    assert_selector(&mut cx, "flow-compose-draft-based-on");
    assert_selector(&mut cx, "flow-compose-add");
    assert_selector(&mut cx, "flow-compose-discard");

    // The draft card's facts come from the validated graph, not from prose.
    assert_label(&mut cx, "reviewcheck");
    assert_no_label(&mut cx, "Id: reviewcheck");
    assert_label(&mut cx, "3 steps · 1 gate");
    assert_label(&mut cx, "plan → test → report");
    assert_label(&mut cx, "Based on beta / delivery");
    assert_eq!(prompt_text(handle, &mut cx), description);
    assert_eq!(
        selected_label(handle, &mut cx).as_deref(),
        Some("beta / delivery")
    );
    assert_no_skill_or_builtin_labels(&mut cx);
    assert_eq!(
        tree_fingerprint(&scenario.beta),
        before,
        "the target repository is untouched until Add"
    );

    // A same-repository refresh keeps a finished draft and the prompt.
    refresh(handle, &mut cx, &scenario.snapshot, &scenario.beta);
    assert_eq!(compose_state(handle, &mut cx), ComposeState::DraftReady);
    assert_eq!(draft_name(handle, &mut cx).as_deref(), Some("reviewcheck"));
    assert_eq!(prompt_text(handle, &mut cx), description);
    assert_selector(&mut cx, "flow-compose-draft");

    // A second Generate with a draft ready is refused too.
    click(&mut cx, "flow-compose-generate");
    handle
        .update(&mut cx, |host, _window, cx| {
            host.compose.update(cx, |compose, cx| compose.generate(cx));
        })
        .expect("the host window is open");
    settle(&mut cx);
    assert_eq!(fake.attempts().len(), 1);
    assert_eq!(compose_state(handle, &mut cx), ComposeState::DraftReady);
    assert_eq!(tree_fingerprint(&scenario.beta), before);
}

#[gpui_kit::gpui::test]
fn add_flow_writes_the_legacy_slot_for_an_empty_repo_at_revision_one(cx: &mut TestAppContext) {
    let scratch = Scratch::new("compose-add-legacy");
    let empty = scratch.repo("empty", &[]);
    let snapshot = store::scan(std::slice::from_ref(&empty));
    let fake = Arc::new(FakeAuthor::new());
    let (handle, mut cx) = open_host_with(cx, &snapshot, &empty, fake.clone());
    let before = tree_fingerprint(&empty);

    set_prompt(handle, &mut cx, "Draft the first flow");
    click(&mut cx, "flow-compose-generate");
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Generating);
    fake.finish_done(&empty, draft_for("firstflow"));
    pump_until(&mut cx, "the first draft card", |cx| {
        cx.debug_bounds(selector("flow-compose-draft")).is_some()
    });
    assert_eq!(compose_state(handle, &mut cx), ComposeState::DraftReady);
    assert_eq!(tree_fingerprint(&empty), before, "drafting writes nothing");

    click(&mut cx, "flow-compose-add");
    pump_until(&mut cx, "the Added event", |cx| {
        events(handle, cx)
            .iter()
            .any(|event| matches!(event, FlowComposeEvent::Added { .. }))
    });

    // The composer clears its transient state after the write.
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Composing);
    assert_eq!(draft_name(handle, &mut cx), None);
    assert_eq!(prompt_text(handle, &mut cx), "");
    assert_no_selector(&mut cx, "flow-compose-draft");
    assert_no_selector(&mut cx, "flow-compose-add");
    assert_no_selector(&mut cx, "flow-compose-progress");
    assert_no_selector(&mut cx, "flow-compose-error");

    // The engine wrote the legacy slot, at revision 1, for the first flow of
    // an empty repository.
    let legacy = flow_path(&empty, &FlowRef::Legacy);
    assert!(legacy.is_file(), "the legacy slot exists after Add");
    let named = flow_path(&empty, &FlowRef::Named("firstflow".to_owned()));
    assert!(
        !named.exists(),
        "an empty repository's first flow uses the legacy slot, not a named file"
    );
    let written = Workflow::parse(&fs::read_to_string(&legacy).expect("read legacy flow"))
        .expect("the written flow parses");
    assert_eq!(written.name, "firstflow");
    assert_eq!(written.revision, 1, "creation is always revision 1");
    assert_eq!(written.steps.len(), 3);
    assert_eq!(
        events(handle, &mut cx),
        vec![FlowComposeEvent::Added {
            repo: empty.clone(),
            id: "firstflow".to_owned(),
            flow: FlowRef::Legacy,
            path: legacy.clone(),
        }]
    );
    assert_ne!(tree_fingerprint(&empty), before, "Add is the write");
    let scanned = store::scan(std::slice::from_ref(&empty));
    let repo = scanned.repo(&empty).expect("the repository scans");
    assert_eq!(repo.flows.len(), 1);
    assert_eq!(repo.flows[0].id.as_deref(), Some("firstflow"));
    assert!(repo.flows[0].is_valid());
}

#[gpui_kit::gpui::test]
fn add_flow_with_harness_steps_writes_its_agent_policy(cx: &mut TestAppContext) {
    let scratch = Scratch::new("compose-policy");
    let empty = scratch.repo("empty", &[]);
    let snapshot = store::scan(std::slice::from_ref(&empty));
    let fake = Arc::new(FakeAuthor::new());
    let (handle, mut cx) = open_host_with(cx, &snapshot, &empty, fake.clone());
    set_prompt(handle, &mut cx, "Draft a flow with an agent");
    click(&mut cx, "flow-compose-generate");
    fake.finish_done(&empty, draft_for("agentflow"));
    pump_until(&mut cx, "the draft card", |cx| {
        cx.debug_bounds(selector("flow-compose-draft")).is_some()
    });
    assert!(
        cx.debug_bounds(selector("flow-compose-isolation"))
            .is_some(),
        "the draft shows the proposed agent before Add"
    );

    click(&mut cx, "flow-compose-add");
    pump_until(&mut cx, "the Added event", |cx| {
        events(handle, cx)
            .iter()
            .any(|event| matches!(event, FlowComposeEvent::Added { .. }))
    });
    let legacy = flow_path(&empty, &FlowRef::Legacy);
    let written = Workflow::read(&legacy).expect("the written flow");
    let agent = written
        .steps
        .iter()
        .find_map(|step| step.agent.clone())
        .expect("the harness steps name an agent");
    assert!(agent.starts_with("warp-flow-"), "{agent}");
    for step in &written.steps {
        if step.kind == warp_flow_core::graph::StepKind::Harness {
            assert_eq!(
                step.agent.as_deref(),
                Some(agent.as_str()),
                "harness step `{}` runs as the flow's agent",
                step.id
            );
        } else {
            assert_eq!(step.agent, None, "gate `{}` carries no agent", step.id);
        }
    }
    let policy_path = warp_flow_core::layout::agent_policy_file(&empty, &agent);
    let policy = warp_flow_core::isolation::Policy::read(&policy_path).expect("the policy file");
    assert_eq!(policy.flow, "agentflow");
    assert_eq!(policy.revision, 1);
    assert_eq!(policy.steps, vec!["plan".to_owned(), "report".to_owned()]);
    assert_eq!(policy.skills, vec!["*".to_owned()]);
    assert!(!policy.capabilities.web);
    assert_no_selector(&mut cx, "flow-compose-notice");
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Composing);

    let _ = std::fs::remove_dir_all(&empty);
}

#[gpui_kit::gpui::test]
fn add_flow_shows_a_notice_when_the_agent_install_fails(cx: &mut TestAppContext) {
    let scratch = Scratch::new("compose-policy-warning");
    let empty = scratch.repo("empty", &[]);
    let snapshot = store::scan(std::slice::from_ref(&empty));
    let fake = Arc::new(FakeAuthor::new());
    let (handle, mut cx) = open_host_with(cx, &snapshot, &empty, fake.clone());
    set_prompt(handle, &mut cx, "Draft a flow whose install fails");
    click(&mut cx, "flow-compose-generate");
    fake.finish_done(&empty, draft_for("warninstall"));
    pump_until(&mut cx, "the draft card", |cx| {
        cx.debug_bounds(selector("flow-compose-draft")).is_some()
    });
    click(&mut cx, "flow-compose-add");
    pump_until(&mut cx, "the Added event", |cx| {
        events(handle, cx)
            .iter()
            .any(|event| matches!(event, FlowComposeEvent::Added { .. }))
    });

    let legacy = flow_path(&empty, &FlowRef::Legacy);
    assert!(
        legacy.is_file(),
        "the flow is added even when its agent is not"
    );
    let written = Workflow::read(&legacy).expect("the written flow");
    let agent = written
        .steps
        .iter()
        .find_map(|step| step.agent.clone())
        .expect("the flow names its agent");
    assert!(
        warp_flow_core::layout::agent_policy_file(&empty, &agent).is_file(),
        "the policy is saved with the flow"
    );
    assert_selector(&mut cx, "flow-compose-notice");
    assert_no_selector(&mut cx, "flow-compose-error");
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Composing);

    let _ = std::fs::remove_dir_all(&empty);
}

#[gpui_kit::gpui::test]
fn add_flow_writes_a_named_file_after_existing_flows_at_revision_one(cx: &mut TestAppContext) {
    let scenario = scenario();
    let fake = Arc::new(FakeAuthor::new());
    let before = tree_fingerprint(&scenario.beta);
    let (handle, mut cx) = open_host_with(cx, &scenario.snapshot, &scenario.beta, fake.clone());
    let legacy = flow_path(&scenario.beta, &FlowRef::Legacy);
    let delivery = flow_path(&scenario.beta, &FlowRef::Named("delivery".to_owned()));
    let legacy_before = fs::read(&legacy).expect("the legacy flow reads");
    let delivery_before = fs::read(&delivery).expect("the named flow reads");

    select_example(handle, &mut cx, "beta / delivery");
    set_prompt(handle, &mut cx, "Add a review flow");
    click(&mut cx, "flow-compose-generate");
    fake.finish_done(&scenario.beta, draft_for("reviewcheck"));
    pump_until(&mut cx, "the named-flow draft", |cx| {
        cx.debug_bounds(selector("flow-compose-draft")).is_some()
    });
    assert_eq!(tree_fingerprint(&scenario.beta), before);

    click(&mut cx, "flow-compose-add");
    pump_until(&mut cx, "the Added event", |cx| {
        events(handle, cx)
            .iter()
            .any(|event| matches!(event, FlowComposeEvent::Added { .. }))
    });

    // Existing flows are byte-identical; the new flow is a named file.
    let added = flow_path(&scenario.beta, &FlowRef::Named("reviewcheck".to_owned()));
    assert!(added.is_file(), "the second flow gets .flow/<id>.toml");
    assert_eq!(fs::read(&legacy).expect("legacy flow"), legacy_before);
    assert_eq!(fs::read(&delivery).expect("delivery flow"), delivery_before);
    let written =
        Workflow::parse(&fs::read_to_string(&added).expect("read added flow")).expect("parses");
    assert_eq!(written.name, "reviewcheck");
    assert_eq!(written.revision, 1);
    assert!(
        !fs::read_to_string(&added)
            .expect("read added flow")
            .contains("based_on"),
        "based_on is transient UI state and is never written to a flow file"
    );
    assert_eq!(
        events(handle, &mut cx),
        vec![
            FlowComposeEvent::ExampleChanged(Some("beta / delivery".to_owned())),
            FlowComposeEvent::ExampleChanged(None),
            FlowComposeEvent::Added {
                repo: scenario.beta.clone(),
                id: "reviewcheck".to_owned(),
                flow: FlowRef::Named("reviewcheck".to_owned()),
                path: added.clone(),
            },
        ]
    );
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Composing);
    assert_eq!(selected_label(handle, &mut cx), None);
    assert_eq!(prompt_text(handle, &mut cx), "");
    assert_no_selector(&mut cx, "flow-compose-draft");
    let scanned = store::scan(std::slice::from_ref(&scenario.beta));
    let repo = scanned.repo(&scenario.beta).expect("the repository scans");
    assert!(
        repo.flows
            .iter()
            .any(|flow| flow.id.as_deref() == Some("reviewcheck") && flow.is_valid()),
        "the store sees the new named flow"
    );
}

#[gpui_kit::gpui::test]
fn a_name_collision_keeps_the_draft_and_discard_retains_the_prompt_and_example(
    cx: &mut TestAppContext,
) {
    let scenario = scenario();
    let fake = Arc::new(FakeAuthor::new());
    let before = tree_fingerprint(&scenario.beta);
    let (handle, mut cx) = open_host_with(cx, &scenario.snapshot, &scenario.beta, fake.clone());
    let description = "Add another delivery flow";

    select_example(handle, &mut cx, "beta / delivery");
    type_prompt(handle, &mut cx, description);
    click(&mut cx, "flow-compose-generate");
    // `delivery` already exists in beta, so the engine refuses the collision.
    fake.finish_done(&scenario.beta, draft_for("delivery"));
    pump_until(&mut cx, "the collision draft", |cx| {
        cx.debug_bounds(selector("flow-compose-draft")).is_some()
    });
    assert_eq!(tree_fingerprint(&scenario.beta), before);

    click(&mut cx, "flow-compose-add");
    pump_until(&mut cx, "the collision error", |cx| {
        cx.debug_bounds(selector("flow-compose-error")).is_some()
    });
    assert_eq!(compose_state(handle, &mut cx), ComposeState::DraftReady);
    assert_eq!(draft_name(handle, &mut cx).as_deref(), Some("delivery"));
    assert_selector(&mut cx, "flow-compose-draft");
    assert_selector(&mut cx, "flow-compose-add");
    assert_selector(&mut cx, "flow-compose-error");
    let error = compose_error(handle, &mut cx).expect("the collision error is inline");
    assert!(error.contains("already exists"), "{error}");
    assert!(
        events(handle, &mut cx)
            .iter()
            .all(|event| !matches!(event, FlowComposeEvent::Added { .. })),
        "a refused Add emits no Added event"
    );
    assert_eq!(
        tree_fingerprint(&scenario.beta),
        before,
        "a failed Add leaves no partial or changed file"
    );

    // Discard drops the draft and its error, keeps the prompt and example.
    click(&mut cx, "flow-compose-discard");
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Composing);
    assert_eq!(draft_name(handle, &mut cx), None);
    assert_no_selector(&mut cx, "flow-compose-draft");
    assert_no_selector(&mut cx, "flow-compose-add");
    assert_no_selector(&mut cx, "flow-compose-error");
    assert_eq!(prompt_text(handle, &mut cx), description);
    assert_eq!(
        selected_label(handle, &mut cx).as_deref(),
        Some("beta / delivery")
    );
    assert_label(&mut cx, "Example workflow: beta / delivery");
    assert_no_selector(&mut cx, "flow-compose-example-based-on");
    assert_no_selector(&mut cx, "flow-compose-draft-based-on");
    assert_eq!(tree_fingerprint(&scenario.beta), before);
}

#[cfg(unix)]
#[gpui_kit::gpui::test]
fn a_disk_write_failure_keeps_the_draft_and_shows_the_error(cx: &mut TestAppContext) {
    let scratch = Scratch::new("compose-add-disk");
    let repo_path = scratch.repo("readonly", &[]);
    let snapshot = store::scan(std::slice::from_ref(&repo_path));
    let fake = Arc::new(FakeAuthor::new());
    let (handle, mut cx) = open_host_with(cx, &snapshot, &repo_path, fake.clone());
    let before = tree_fingerprint(&repo_path);

    set_prompt(handle, &mut cx, "Draft a blocked flow");
    click(&mut cx, "flow-compose-generate");
    fake.finish_done(&repo_path, draft_for("blocked"));
    pump_until(&mut cx, "the blocked draft", |cx| {
        cx.debug_bounds(selector("flow-compose-draft")).is_some()
    });

    // The repository folder cannot be written (no `.flow/` yet), so the
    // engine's create fails without creating a file.
    let read_only = ReadOnlyDir::new(&repo_path);
    click(&mut cx, "flow-compose-add");
    pump_until(&mut cx, "the disk error", |cx| {
        cx.debug_bounds(selector("flow-compose-error")).is_some()
    });
    assert_eq!(compose_state(handle, &mut cx), ComposeState::DraftReady);
    assert_eq!(draft_name(handle, &mut cx).as_deref(), Some("blocked"));
    assert_selector(&mut cx, "flow-compose-draft");
    assert_selector(&mut cx, "flow-compose-add");
    let error = compose_error(handle, &mut cx).expect("the write error is inline");
    assert!(error.contains("Add flow failed"), "{error}");
    assert!(
        error.contains("io error") || error.to_lowercase().contains("permission"),
        "the disk error is surfaced: {error}"
    );
    assert!(
        !flow_path(&repo_path, &FlowRef::Legacy).exists(),
        "a failed write leaves no flow file"
    );
    assert!(
        events(handle, &mut cx)
            .iter()
            .all(|event| !matches!(event, FlowComposeEvent::Added { .. }))
    );
    drop(read_only);
    assert_eq!(tree_fingerprint(&repo_path), before);
}

#[gpui_kit::gpui::test]
fn cancel_and_leaving_cancel_the_job_and_drop_or_ignore_every_late_result(cx: &mut TestAppContext) {
    let scenario = scenario();
    let fake = Arc::new(FakeAuthor::new());
    let before = tree_fingerprint(&scenario.beta);
    let (handle, mut cx) = open_host_with(cx, &scenario.snapshot, &scenario.beta, fake.clone());

    // Cancel while generating cancels the host job, closes the card, clears
    // the transient input and ignores a late Done snapshot.
    select_example(handle, &mut cx, "beta / delivery");
    type_prompt(handle, &mut cx, "Draft a flow then cancel");
    click(&mut cx, "flow-compose-generate");
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Generating);
    assert_eq!(fake.cancels(), Vec::<PathBuf>::new());
    click(&mut cx, "flow-compose-cancel");
    assert_eq!(fake.cancels(), vec![scenario.beta.clone()]);
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Composing);
    assert_eq!(prompt_text(handle, &mut cx), "");
    assert_eq!(selected_label(handle, &mut cx), None);
    assert_no_selector(&mut cx, "flow-compose-progress");
    assert_no_selector(&mut cx, "flow-compose-draft");
    assert_no_selector(&mut cx, "flow-compose-add");
    assert_no_selector(&mut cx, "flow-compose-error");
    assert_eq!(
        events(handle, &mut cx),
        vec![
            FlowComposeEvent::ExampleChanged(Some("beta / delivery".to_owned())),
            FlowComposeEvent::ExampleChanged(None),
            FlowComposeEvent::Closed,
        ]
    );
    fake.finish_done(&scenario.beta, draft_for("late-after-cancel"));
    advance_poll(&mut cx);
    advance_poll(&mut cx);
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Composing);
    assert_eq!(draft_name(handle, &mut cx), None);
    assert_no_selector(&mut cx, "flow-compose-draft");
    assert_no_selector(&mut cx, "flow-compose-add");
    assert_eq!(tree_fingerprint(&scenario.beta), before);

    // The host finished but the poll had not seen it yet: Cancel still closes
    // the card, and the finished result is never shown or addable.
    set_prompt(handle, &mut cx, "Draft a flow that races Cancel");
    click(&mut cx, "flow-compose-generate");
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Generating);
    fake.finish_done(&scenario.beta, draft_for("late-after-race"));
    click(&mut cx, "flow-compose-cancel");
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Composing);
    assert_eq!(draft_name(handle, &mut cx), None);
    assert_no_selector(&mut cx, "flow-compose-draft");
    assert_no_selector(&mut cx, "flow-compose-add");
    advance_poll(&mut cx);
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Composing);
    assert_eq!(draft_name(handle, &mut cx), None);
    assert!(
        fake.cancel_attempts()
            .iter()
            .any(|repo| repo == &scenario.beta),
        "the composer asked the host to cancel"
    );
    assert_eq!(tree_fingerprint(&scenario.beta), before);

    // Reset while generating cancels the job and clears the card.
    set_prompt(handle, &mut cx, "Draft a flow then reset");
    click(&mut cx, "flow-compose-generate");
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Generating);
    let cancels_before_reset = fake.cancels().len();
    handle
        .update(&mut cx, |host, _window, cx| {
            host.compose.update(cx, |compose, cx| compose.reset(cx));
        })
        .expect("the host window is open");
    settle(&mut cx);
    assert_eq!(fake.cancels().len(), cancels_before_reset + 1);
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Composing);
    assert_eq!(prompt_text(handle, &mut cx), "");
    fake.finish_done(&scenario.beta, draft_for("late-after-reset"));
    advance_poll(&mut cx);
    advance_poll(&mut cx);
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Composing);
    assert_eq!(draft_name(handle, &mut cx), None);
    assert_no_selector(&mut cx, "flow-compose-draft");
    assert_no_selector(&mut cx, "flow-compose-add");
    assert_eq!(tree_fingerprint(&scenario.beta), before);

    // Leaving for another repository while generating cancels the job.
    set_prompt(handle, &mut cx, "Draft a flow then leave");
    click(&mut cx, "flow-compose-generate");
    let cancels_before_leave = fake.cancels().len();
    refresh(handle, &mut cx, &scenario.snapshot, &scenario.alpha);
    assert_eq!(fake.cancels().len(), cancels_before_leave + 1);
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Composing);
    assert_eq!(prompt_text(handle, &mut cx), "");
    fake.finish_done(&scenario.beta, draft_for("late-after-leave"));
    advance_poll(&mut cx);
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Composing);
    assert_eq!(draft_name(handle, &mut cx), None);

    // A finished unsaved draft is dropped when the repository is left, and
    // Add is never available after the leave.
    refresh(handle, &mut cx, &scenario.snapshot, &scenario.beta);
    set_prompt(handle, &mut cx, "Draft a flow to drop");
    click(&mut cx, "flow-compose-generate");
    fake.finish_done(&scenario.beta, draft_for("unsaved"));
    pump_until(&mut cx, "the unsaved draft", |cx| {
        cx.debug_bounds(selector("flow-compose-draft")).is_some()
    });
    assert_eq!(compose_state(handle, &mut cx), ComposeState::DraftReady);
    refresh(handle, &mut cx, &scenario.snapshot, &scenario.alpha);
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Composing);
    assert_eq!(draft_name(handle, &mut cx), None);
    assert_eq!(prompt_text(handle, &mut cx), "");
    assert_no_selector(&mut cx, "flow-compose-draft");
    assert_no_selector(&mut cx, "flow-compose-add");
    assert_eq!(tree_fingerprint(&scenario.beta), before);
}

#[gpui_kit::gpui::test]
fn start_failures_failed_snapshots_and_invalid_drafts_keep_the_form_and_never_offer_add(
    cx: &mut TestAppContext,
) {
    let scenario = scenario();
    let fake = Arc::new(FakeAuthor::new());
    let before = tree_fingerprint(&scenario.beta);
    let (handle, mut cx) = open_host_with(cx, &scenario.snapshot, &scenario.beta, fake.clone());
    let description = "Add a release gate";

    select_example(handle, &mut cx, "beta / delivery");
    type_prompt(handle, &mut cx, description);

    // A refused start (the named error) keeps the prompt and example.
    fake.fail_next_start(AuthorStartError::InvalidRepository {
        path: scenario.beta.clone(),
        reason: "it is not a git folder".to_owned(),
    });
    click(&mut cx, "flow-compose-generate");
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Error);
    let error = compose_error(handle, &mut cx).expect("the start error is inline");
    assert!(
        error.contains("cannot be used as the authoring target"),
        "{error}"
    );
    assert!(error.contains("not a git folder"), "{error}");
    assert_eq!(fake.attempts().len(), 1);
    assert_eq!(fake.starts().len(), 0);
    assert_selector(&mut cx, "flow-compose-error");
    assert_no_selector(&mut cx, "flow-compose-draft");
    assert_no_selector(&mut cx, "flow-compose-add");
    assert_no_selector(&mut cx, "flow-compose-progress");
    assert_eq!(prompt_text(handle, &mut cx), description);
    assert_eq!(
        selected_label(handle, &mut cx).as_deref(),
        Some("beta / delivery")
    );
    assert_eq!(tree_fingerprint(&scenario.beta), before);

    // Retry is an explicit Generate again; a Failed snapshot surfaces its
    // error inline and still offers no Add.
    click(&mut cx, "flow-compose-generate");
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Generating);
    assert_eq!(fake.starts().len(), 1);
    fake.finish_failed(
        &scenario.beta,
        "the drafting session failed: model unavailable",
    );
    pump_until(&mut cx, "the failed snapshot error", |cx| {
        cx.debug_bounds(selector("flow-compose-error")).is_some()
    });
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Error);
    let error = compose_error(handle, &mut cx).expect("the snapshot error is inline");
    assert!(error.contains("model unavailable"), "{error}");
    assert_eq!(draft_name(handle, &mut cx), None);
    assert_no_selector(&mut cx, "flow-compose-draft");
    assert_no_selector(&mut cx, "flow-compose-add");
    assert_eq!(prompt_text(handle, &mut cx), description);
    assert_eq!(
        selected_label(handle, &mut cx).as_deref(),
        Some("beta / delivery")
    );
    assert_eq!(tree_fingerprint(&scenario.beta), before);

    // An artifact that is not a validated flow (invalid id) is an error, never
    // an Add button, and nothing is written.
    click(&mut cx, "flow-compose-generate");
    fake.finish_done(&scenario.beta, draft_for("Bad Name"));
    pump_until(&mut cx, "the invalid draft error", |cx| {
        cx.debug_bounds(selector("flow-compose-error")).is_some()
    });
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Error);
    let error = compose_error(handle, &mut cx).expect("the invalid-draft error is inline");
    assert!(error.contains("cannot be added"), "{error}");
    assert_eq!(draft_name(handle, &mut cx), None);
    assert_no_selector(&mut cx, "flow-compose-draft");
    assert_no_selector(&mut cx, "flow-compose-add");
    assert_eq!(prompt_text(handle, &mut cx), description);
    assert_eq!(
        selected_label(handle, &mut cx).as_deref(),
        Some("beta / delivery")
    );
    assert_eq!(tree_fingerprint(&scenario.beta), before);
}

// ---- no live agent, no flow writes -----------------------------------------

#[gpui_kit::gpui::test]
fn the_composer_has_no_live_agent_or_flow_write_path(cx: &mut TestAppContext) {
    let source = include_str!("../src/ui/flow_compose.rs");
    for forbidden in [
        "ensure_started",
        "AuthorHost::new",
        "AuthorHost::with_runner",
        "DoorClient",
        "run-prompt",
        "std::fs",
        "std::process",
        "fs::write",
        "File::create",
        "Command::new",
    ] {
        assert!(
            !source.contains(forbidden),
            "the compose module must not carry {forbidden:?}: the UI never starts a door or \
             a host, never touches the filesystem directly and never uses a forbidden verb"
        );
    }
    assert!(
        source.contains("Authoring") && source.contains("AuthorRequest"),
        "the composer asks the injected authoring host and never a real host"
    );
    assert!(
        source.contains("create_flow"),
        "Add flow goes through the engine's create-if-absent create_flow"
    );
    assert!(
        source.contains("FlowDetail::new_preview"),
        "the preview reuses the shared read-only Flow detail entity"
    );
    assert!(
        !source.contains("flow-workflow-add")
            && !source.contains("flow-workflow-save")
            && !source.contains("flow-flowdetail-"),
        "the preview carries no editor or detail-screen chrome of its own"
    );

    // The only component work here is rendering a scanned store: no flow file
    // is written by opening, previewing, choosing or clearing.
    let scenario = scenario();
    let before = flow_bytes(&scenario.snapshot);
    let (handle, mut cx) = open_host(cx, &scenario.snapshot, &scenario.beta);
    click(&mut cx, "flow-compose-example-trigger");
    let delivery_key = example_key(handle, &mut cx, "beta / delivery");
    click(
        &mut cx,
        &format!("flow-compose-example-view-{delivery_key}"),
    );
    click(&mut cx, "flow-example-preview-node-approve-plan");
    click(&mut cx, "flow-compose-preview-use");
    click(&mut cx, "flow-compose-example-trigger");
    click(&mut cx, "flow-compose-example-none");
    assert_eq!(flow_bytes(&scenario.snapshot), before);
}

// ---- the composer says what Generate does ----------------------------------

#[gpui_kit::gpui::test]
fn the_card_says_generate_asks_warp_agent_for_a_draft_and_writes_nothing(cx: &mut TestAppContext) {
    let scenario = scenario();
    let (handle, mut cx) = open_host(cx, &scenario.snapshot, &scenario.beta);
    offer(handle, &mut cx, Some("delivery"));

    // One muted sentence under the prompt, in the card's own copy.
    assert_selector(&mut cx, "flow-compose-cost");
    assert_label(&mut cx, COST_LINE);
    assert!(
        COST_LINE.contains("Warp Agent") && COST_LINE.contains("Add flow"),
        "the cost line names both what starts and what commits: {COST_LINE:?}"
    );
    assert!(
        COST_LINE.to_lowercase().contains("temporary") && COST_LINE.contains(".flow/"),
        "the sentence says the draft is temporary and .flow/ is not written: {COST_LINE:?}"
    );
    let prompt = cx.debug_bounds(selector("flow-compose-prompt")).unwrap();
    let cost = cx.debug_bounds(selector("flow-compose-cost")).unwrap();
    assert!(
        cost.origin.y >= prompt.origin.y + prompt.size.height,
        "the cost line sits under the prompt field"
    );

    // The field starts empty and Generate is honestly disabled.
    assert_eq!(prompt_text(handle, &mut cx), "");
    assert!(
        !is_disabled(&mut cx, GENERATE_LABEL),
        "an empty description never draws an enabled Generate"
    );

    // The old prefill is a chip, not field text, and one click inserts it.
    let suggestion = suggested_prompt("beta", Some("delivery"));
    assert_selector(&mut cx, "flow-compose-suggestion");
    assert_label(&mut cx, &suggestion_label(&suggestion));
    assert_eq!(
        prompt_text(handle, &mut cx),
        "",
        "the chip is never a value"
    );
    click(&mut cx, "flow-compose-suggestion");
    assert_eq!(prompt_text(handle, &mut cx), suggestion);
    assert_no_selector(&mut cx, "flow-compose-suggestion");

    assert_label(&mut cx, COST_LINE);
}

#[gpui_kit::gpui::test]
fn the_suggestion_can_be_dismissed_without_touching_the_prompt(cx: &mut TestAppContext) {
    let scenario = scenario();
    let (handle, mut cx) = open_host(cx, &scenario.snapshot, &scenario.beta);
    let suggestion = suggested_prompt("beta", Some("delivery"));
    offer_text(handle, &mut cx, &suggestion);
    assert_selector(&mut cx, "flow-compose-suggestion");
    assert_eq!(prompt_text(handle, &mut cx), "");

    // The chip carries its dismiss control, named for the thing it drops.
    assert_label(&mut cx, SUGGESTION_DISMISS_LABEL);
    click(&mut cx, "flow-compose-suggestion-dismiss");
    assert_eq!(prompt_text(handle, &mut cx), "");
}

#[gpui_kit::gpui::test]
fn the_suggestion_names_the_flow_the_repository_already_has(cx: &mut TestAppContext) {
    let scratch = Scratch::new("compose-suggestion");
    let with_flow = scratch.repo(
        "withflow",
        &[(FlowRef::Named("delivery".to_owned()), DELIVERY)],
    );
    let snapshot = store::scan(std::slice::from_ref(&with_flow));
    let (handle, mut cx) = open_host(cx, &snapshot, &with_flow);
    let suggestion = suggested_prompt("withflow", Some("delivery"));
    offer(handle, &mut cx, Some("delivery"));
    assert_label(&mut cx, &suggestion_label(&suggestion));
    click(&mut cx, "flow-compose-suggestion");
    assert_eq!(prompt_text(handle, &mut cx), suggestion);
}

#[gpui_kit::gpui::test]
fn a_repository_with_no_flow_suggests_its_first_flow_by_name(cx: &mut TestAppContext) {
    let scratch = Scratch::new("compose-suggestion-empty");
    let empty = scratch.repo("empty", &[]);
    let snapshot = store::scan(std::slice::from_ref(&empty));
    let (handle, mut cx) = open_host(cx, &snapshot, &empty);
    let suggestion = suggested_prompt("empty", None);
    offer(handle, &mut cx, None);
    assert!(suggestion.contains("empty"), "{suggestion}");
    assert_label(&mut cx, &suggestion_label(&suggestion));
    click(&mut cx, "flow-compose-suggestion");
    assert_eq!(prompt_text(handle, &mut cx), suggestion);
}

#[gpui_kit::gpui::test]
fn typing_in_the_empty_prompt_state_keeps_the_plain_generate_verb(cx: &mut TestAppContext) {
    let scenario = scenario();
    let fake = Arc::new(FakeAuthor::new());
    let (handle, mut cx) = open_host_with(cx, &scenario.snapshot, &scenario.beta, fake.clone());

    click(&mut cx, "flow-compose-generate");
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Error);
    assert!(
        !is_disabled(&mut cx, GENERATE_AGAIN_LABEL),
        "an empty description leaves the retry disarmed too"
    );

    type_prompt(handle, &mut cx, "A flow with a lint gate");
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Composing);
    assert_no_selector(&mut cx, "flow-compose-error");
    assert!(!is_disabled(&mut cx, GENERATE_LABEL));
    assert!(fake.attempts().is_empty());
}

#[gpui_kit::gpui::test]
fn a_failed_generate_says_generate_again_and_that_the_draft_survived(cx: &mut TestAppContext) {
    let scenario = scenario();
    let fake = Arc::new(FakeAuthor::new());
    let before = tree_fingerprint(&scenario.beta);
    let (handle, mut cx) = open_host_with(cx, &scenario.snapshot, &scenario.beta, fake.clone());
    assert_eq!(GENERATE_LABEL, "Generate with Warp Agent");
    assert_eq!(GENERATE_AGAIN_LABEL, "Generate again");

    // A failed start: the primary says retry, and the band says what held.
    type_prompt(handle, &mut cx, "Add a release gate");
    fake.fail_next_start(AuthorStartError::InvalidRepository {
        path: scenario.beta.clone(),
        reason: "it is not a git folder".to_owned(),
    });
    click(&mut cx, "flow-compose-generate");
    assert_eq!(compose_state(handle, &mut cx), ComposeState::Error);
    let error = compose_error(handle, &mut cx).expect("the start error is inline");
    assert!(error.contains("Your draft is still here"), "{error}");
    assert!(
        error.ends_with("it is not a git folder. Your draft is still here; try again."),
        "the retry sentence closes the named error: {error}"
    );
    assert_eq!(prompt_text(handle, &mut cx), "Add a release gate");
    assert_eq!(tree_fingerprint(&scenario.beta), before);
}
