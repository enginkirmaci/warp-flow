//! The workflow screen: the repository's steps and one step's fields.
//!
//! Two readings of the same file. **Repos › Workflow** edits the graph the
//! selected repository's runs carry: the 320 step list, the selected step's
//! fields, and the revisions a save appends. The screen's read-only reading
//! (`read_only`) is the revision a run started on, read without a way to
//! change it; the Runs section reaches that pinned graph through the Run
//! tab's Steps/Workflow rail. The template belongs to the repository, so a
//! running run never reads a file that changes under it.
//!
//! ADR-0010 makes a workflow declarative and revisable, but a run reads its
//! graph **once**: `prepare` reads the file (`prepare.rs`), and `pin_workflow`
//! copies it into the issue folder so a mid-run edit never reaches a run that
//! already started. A save here therefore lands on the runs started after it —
//! the next one, never the one already driving, which keeps reading its pinned
//! copy (ADR-0015). That is why the editor may save while a run is driving —
//! and why it validates first: a graph the engine would refuse must never reach
//! the file. Saving appends a revision and never rewrites an older one.
//!
//! The screen's state and the graph mutations live here. The frame is in
//! `render`, the editable form rows in `fields`, and the small pieces both use
//! in `helpers`.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
    AppContext, Context, Entity, FocusHandle, Focusable as _, ScrollHandle, SharedString, Window,
};
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use warp_flow_core::author::DraftCancel;
use warp_flow_core::flows::{FlowRef, FlowSet, flow_path, flow_policies, validate_id};
use warp_flow_core::graph::{Step, StepKind, Workflow};
use warp_flow_core::isolation::chat::{self, ChatReply, ChatRequest};
use warp_flow_core::isolation::{
    Policy, PolicyDelta, assign_flow_agent, clear_flow_agent, is_valid_agent_id, policy_delta,
    propose_policy, remove_policy_and_flow, save_policy_and_flow, sync_policy_to_flow,
};
use warp_flow_core::layout;
use warp_flow_core::repo_map::RepoMapMode;
use warp_flow_core::worktree::Repo;

use crate::isolation_chat_host::IsolationChat;
use crate::isolation_install;
use crate::store::{self, StepState};
use crate::ui::select::Anchors;

use super::ScreenRun;

mod fields;
mod helpers;
mod render;
mod validate;

mod diff;

use diff::{WorkflowDiff, diff_workflows};
use helpers::{
    log_step_meta, new_graph, rename_step_references, save_repaired_workflow, sibling_index,
    step_meta, time_of_day,
};
use validate::Issue;

/// Stable code for a gate timeout draft whose text is not a positive number.
const TIMEOUT_DRAFT_CODE: &str = "gate-timeout-draft";

/// Where a new step goes, which decides what it waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    /// Before everything: it waits for nothing.
    Front,
    /// After the selection: it waits for that step.
    After,
    /// After everything: it waits for every step above it.
    End,
}

/// The four step fields that are picked from the door's catalog rather than
/// typed. A harness step names the harness it runs on, one of that harness's
/// agents, one of its models and one of that model's efforts; empty means the
/// engine or the harness chooses
/// (`docs/adr/0017-a-step-names-the-harness-it-runs-on.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CatalogField {
    Harness,
    Agent,
    Model,
    Effort,
}

impl CatalogField {
    /// The selector base: the trigger answers to it, a row to
    /// `<base>-<value>`, and the clear row to `<base>-clear`.
    fn id(self) -> &'static str {
        match self {
            CatalogField::Harness => "flow-step-harness",
            CatalogField::Agent => "flow-step-agent",
            CatalogField::Model => "flow-step-model",
            CatalogField::Effort => "flow-step-effort",
        }
    }

    /// The row's label in the form.
    fn label(self) -> &'static str {
        match self {
            CatalogField::Harness => "Harness",
            CatalogField::Agent => "Agent",
            CatalogField::Model => "Model",
            CatalogField::Effort => "Effort",
        }
    }

    /// What an empty value means, in the words the trigger shows and the
    /// clear row offers.
    fn unset(self) -> &'static str {
        match self {
            CatalogField::Harness => "The engine's choice",
            CatalogField::Agent => "The harness's default",
            CatalogField::Model => "The harness's first",
            CatalogField::Effort => "The model's default",
        }
    }
}

/// The four catalog fields, in the form's order. The agent sits under the
/// harness it belongs to; the model and effort follow.
const CATALOG_FIELDS: [CatalogField; 4] = [
    CatalogField::Harness,
    CatalogField::Agent,
    CatalogField::Model,
    CatalogField::Effort,
];

/// What a field says when the headless runtime has never answered a catalog
/// read: the lists are empty, and inventing a harness name would be a value the
/// engine refuses at dispatch.
const NO_CATALOG: &str = "The headless Warp Agent runtime has published no catalog yet. Run `warp-agent-cli start`, \
     or update/reinstall Warp Agent if the companion is missing, then reopen this tab.";

/// The schema every workflow file this editor writes carries.
const SCHEMA: u32 = 3;

/// The diagram column's floor: wide enough for the step head's three actions
/// and for one node beside its loop lane.
const DIAGRAM_MIN_WIDTH: f32 = 360.;

/// The share of the detail body the diagram column may take. The picture is
/// drawn at its own size, so the column grows to it; past this share the
/// inspector beside it would stop being a form, and the diagram scrolls
/// sideways instead. The shipped pipeline is 732 wide with its lanes, a third
/// of the default window's detail, so the second third is what the form can
/// spare.
const DIAGRAM_MAX_SHARE: f32 = 0.68;

/// The inspector's readable minimum. The graph column takes what is left and
/// scrolls sideways when the picture is wider: a form below this width wraps
/// its segment and its fields into the pane's edge instead of its rows.
const INSPECTOR_MIN_WIDTH: f32 = 356.;

/// One extra dependency's quiet chip on a row: small enough for the meta line.
/// The list's head: the step count and the revision.
const LIST_HEAD_HEIGHT: f32 = 40.;

/// One editable field's row: a 36-high field with air above and below.
const FIELD_ROW_HEIGHT: f32 = 48.;

/// The label column of a field or a key/value row.
const LABEL_WIDTH: f32 = 112.;

/// One revision row in the Revisions card.
const REVISION_ROW_HEIGHT: f32 = 38.;

/// One key/value row in the read-only step card.
const VALUE_ROW_HEIGHT: f32 = 34.;

/// The head of a card.
const CARD_HEAD_HEIGHT: f32 = 44.;

/// One revision a save appended, as the Revisions card lists it.
struct Revision {
    /// The revision number the file carries.
    number: u32,
    /// How many steps that revision holds.
    steps: usize,
    /// Who wrote it: this screen, or the file as it was loaded.
    who: &'static str,
    /// The time it landed, `—` for a revision this screen did not write.
    at: String,
    /// The graph that revision held, kept in memory so the Revisions card can
    /// diff it and restore it into the editor. Older history than this session
    /// remains in git; a revision the screen never loaded is not invented here.
    graph: Workflow,
}

/// The context a run's **Template** hand-off gives the repository editor: what
/// the run pinned and which repository flow the editor opened instead.
///
/// The pinned copy is read, never written. A run keeps its own
/// `.scratch/<slug>/workflow.toml`; this context only lets the editor say how
/// the repository flow now differs from the revision that run started on.
#[derive(Clone, Debug, PartialEq, Eq)]
#[doc(hidden)]
pub struct TemplatePin {
    /// `run.md`'s recorded workflow label, such as `build@01`.
    pub run_workflow: String,
    /// The run's recorded flow name, without its revision, when it names one.
    pub run_flow_name: Option<String>,
    /// The revision `run.md` pins, else the pinned graph's own revision.
    pub pinned_revision: Option<u32>,
    /// The pinned graph read from `.scratch/<slug>/workflow.toml`, when that
    /// copy exists and parses.
    pub pinned: Option<Workflow>,
    /// Why the pinned copy could not be read, when it is absent or broken.
    pub pinned_note: Option<String>,
    /// Whether a repository flow matched the run's recorded flow name. `false`
    /// means the flow is gone and the editor is showing the repository default.
    pub matched_flow: bool,
    /// The identity of the repository flow the editor opened.
    pub shown_identity: Option<String>,
}

/// One environment row in the editor: the key and value inputs, with a stable
/// id so a subscription finds its row after a rebuild.
#[derive(Clone)]
struct EnvRow {
    key: Entity<InputState>,
    value: Entity<InputState>,
}

/// The graph-level inputs: `[env]` rows and the `repo_map` fields. They belong
/// to the graph, so they persist while the selected step changes.
struct GraphFields {
    env_rows: Vec<EnvRow>,
    repo_map_cmd: Entity<InputState>,
    repo_map_command: Entity<InputState>,
    repo_map_max_bytes: Entity<InputState>,
    repo_map_timeout: Entity<InputState>,
}

/// The raw TOML editor for a file that exists but does not parse.
///
/// Nothing is written from here: the person edits the text, the parse feedback
/// updates with the TOML error (including its line and column), and **Parse &
/// continue** only takes a graph that parses into the normal editor, still as
/// unsaved work. The broken bytes on disk stay untouched until an explicit Save
/// of a parsed, validated graph.
struct RawRepair {
    input: Option<Entity<TextareaState>>,
    original: String,
    text: String,
    error: Option<String>,
    live_error: Option<String>,
    live_summary: Option<String>,
}

impl RawRepair {
    fn edited(&self) -> bool {
        self.text != self.original
    }

    fn refresh(&mut self) {
        match Workflow::parse(&self.text) {
            Ok(graph) => {
                self.live_error = None;
                self.live_summary = Some(format!(
                    "parses — {} steps, revision {}; Parse & continue opens it in the editor",
                    graph.steps.len(),
                    graph.revision
                ));
            }
            Err(error) => {
                self.live_error = Some(error.to_string());
                self.live_summary = None;
            }
        }
    }
}

/// A repaired file waiting for its explicit Save. Until then the bytes on disk
/// are still the broken ones, and the original text is remembered so an
/// external change is refused instead of overwritten.
struct BrokenRepair {
    original: String,
    initial_error: String,
}

impl Revision {
    /// A revision as the screen loaded it from the file (or the fresh menu).
    fn loaded(graph: &Workflow) -> Self {
        Self {
            number: graph.revision,
            steps: graph.steps.len(),
            who: "the file",
            at: "—".to_owned(),
            graph: graph.clone(),
        }
    }
}

/// One step as a list row and, read-only, as a form of values: the graph's
/// fields with the run's state beside them.
struct StepFacts {
    id: String,
    kind: StepKind,
    /// The row's second line: `harness · once per task · after code`.
    meta: String,
    /// The run's reading of this step, when it has one.
    state: Option<StepState>,
    skill: Option<String>,
    command: Option<String>,
    produces: Option<String>,
    /// What the file says: the steps this one names, or `None` when it names
    /// nothing and waits for every step declared before it (ADR-0018).
    depends_on: Option<Vec<String>>,
    per_task: bool,
    /// Whether the step runs. A disabled step stays in the list, dimmed.
    enabled: bool,
}

/// A flow's committed agent isolation, as the editor's section shows it.
#[derive(Clone)]
struct IsolationInfo {
    /// The valid policy committed for this flow.
    policy: Policy,
    /// Whether this machine approved installing the agent.
    approved: bool,
    /// Whether this machine declined the install; a decline is remembered.
    declined: bool,
    /// Whether the machine's installed definitions match the policy's content.
    current: bool,
    /// Whether the recorded DSH preset came from an older embedded base.
    outdated_dsh: bool,
    /// The last install error recorded on this machine.
    last_error: Option<String>,
    /// Capabilities the installed definitions could not enforce.
    caveats: Vec<String>,
}

/// The open **Edit with Agent** isolation chat panel. One turn runs off the UI
/// thread; its validated proposal waits here until the person applies it.
struct IsolationChatState {
    input: Entity<InputState>,
    messages: Vec<String>,
    history: Vec<String>,
    pending: Option<Policy>,
    summary: Option<String>,
    busy: bool,
    error: Option<String>,
    cancel: Arc<DraftCancel>,
    operation: u64,
    clear_input: bool,
}

/// The isolation chat panel's state, as a probe reads it.
#[doc(hidden)]
pub struct IsolationChatProbe {
    /// Whether a session turn is in flight.
    pub busy: bool,
    /// The last error, if any.
    pub error: Option<String>,
    /// The latest validated proposal, if any.
    pub pending: Option<Policy>,
    /// The latest proposal's one-line change summary.
    pub summary: Option<String>,
}

/// One step's editable fields, in the editor. The entities are reused for
/// whichever step is selected, so a graph of thirty steps still owns a handful
/// of fields.
#[derive(Clone)]
struct Fields {
    id: Entity<InputState>,
    skill: Entity<InputState>,
    command: Entity<InputState>,
    command_windows: Entity<InputState>,
    cwd: Entity<InputState>,
    timeout: Entity<InputState>,
    produces: Entity<InputState>,
    /// One input per declared option of a `select`/`multi` question, in
    /// declaration order. Rebuilt when the shape or option count changes.
    options: Vec<Entity<InputState>>,
    /// The step a merge hands its conflicted branch to (ADR-0020); empty names
    /// none, which is a merge that blocks on a conflict instead.
    on_conflict: Entity<InputState>,
    /// The step a merge hands a failed per-task gate to (ADR-0024); empty
    /// names none, which is a merge that retries the same gate.
    on_gate_failed: Entity<InputState>,
}

/// The workflow editor: the 320 step list and the selected step's editor.
pub struct WorkflowScreen {
    run: Option<ScreenRun>,
    /// The repository whose template this screen edits, when it is the Repos
    /// section's tab. A run's own reading leaves this `None`. The configured
    /// spelling is kept as the screen's identity and for display.
    repo: Option<PathBuf>,
    /// The configured repository's git root, when it opened as a checkout:
    /// the template is read and written at `<root>/.flow/workflow.toml`, not
    /// under a subfolder the repository was configured by.
    repo_root: Option<PathBuf>,
    /// Which repository flow slot this screen edits. The path is resolved
    /// through the engine's `flow-store` rules from the repository and this
    /// slot, never built here; the same-open/reload guard compares it so a
    /// poll of one flow can never be mistaken for the flow on screen. `None`
    /// while reading a run's pinned copy, or when no single repository flow
    /// could be selected for an honest error state.
    flow: Option<FlowRef>,
    /// Whether this is the run's read-only reading (`read_only` in the
    /// payload) rather than the repository's editor.
    read_only: bool,
    /// The working copy: what the inspector edits and Save writes.
    graph: Option<Workflow>,
    /// What the file held when it was loaded, to know whether this is dirty.
    loaded: Option<Workflow>,
    /// The step the inspector edits.
    selected: usize,
    /// The step's inputs, filled from the selection.
    fields: Option<Fields>,
    /// Set when a field changed the graph.
    dirty: bool,
    /// What a step removal rewired, shown until the next edit or save.
    notice: Option<String>,
    /// The last save's clean-tree warning: which live runs a dirty `.flow/`
    /// checkout blocks from Start and Resume until the file is committed.
    save_warning: Option<String>,
    /// The repository's active runs as `title (state)` labels, refreshed from
    /// the window's scan; empty when none are live or none are known yet.
    live_runs: Vec<String>,
    status: Option<String>,
    error: Option<String>,
    /// The workflow files a save is in flight for, so a second Save on the
    /// same path is ignored instead of racing the first.
    saving: HashSet<PathBuf>,
    /// Every revision this screen has seen: the one it loaded, then the ones
    /// its saves appended.
    revisions: Vec<Revision>,
    focus: FocusHandle,
    list_scroll: ScrollHandle,
    /// The door's catalog as last read, for the harness, model and effort
    /// lists. Empty until the first read lands, and empty again when the door
    /// has never answered — a select with nothing to offer says so.
    catalog: Vec<store::CatalogEntry>,
    /// Which catalog list is open, if any. One at a time: the list floats over
    /// the form, so two would overlap.
    open_select: Option<CatalogField>,
    /// Where each trigger was drawn, which is what an open list anchors to.
    select_anchors: Anchors,
    /// One focus handle per trigger: the field box tracks it, so the border
    /// lights on the field that is focused and Escape reaches it.
    select_focus: [FocusHandle; 4],
    /// The flow's committed agent policy and this machine's install state.
    isolation: Option<IsolationInfo>,
    /// Why the flow's committed policy cannot be used, from flow discovery.
    isolation_problem: Option<String>,
    /// The last isolation action's notice (a success or a partial-install
    /// warning).
    isolation_notice: Option<String>,
    /// The last isolation action's error.
    isolation_error: Option<String>,
    /// The graph snapshot for which the person explicitly chose **Update
    /// policy to match flow**. Save writes the graph and its synced policy
    /// together while this still matches the working graph; any later edit
    /// clears the choice.
    isolation_sync: Option<Workflow>,
    /// The injected isolation chat turn: production or a probe fake.
    isolation_chat: IsolationChat,
    /// The open **Edit with Agent** panel, if any.
    isolation_chat_panel: Option<IsolationChatState>,
    /// The repository graph's structured settings: `[env]` rows and
    /// `[repo_map]` fields. Rebuilt whenever the working graph is replaced.
    graph_fields: Option<GraphFields>,
    /// Raw TOML repair, when the file on disk exists but does not parse.
    repair: Option<RawRepair>,
    /// A repaired graph that parsed into the editor but has not been saved over
    /// the broken file yet.
    broken_repair: Option<BrokenRepair>,
    /// Findings whose source is a draft input the graph cannot hold yet (for
    /// example an invalid repo-map number), so live validation names them
    /// before Save would silently fall back to the unset default.
    field_issues: Vec<Issue>,
    /// Snapshots before edits, for in-memory Undo.
    undo_stack: Vec<Workflow>,
    /// Which revision in the Revisions card is being compared with the working
    /// copy, by its index in `revisions`.
    diff_revision: Option<usize>,
    /// The selected step's edge whose link is focused, by index in
    /// `step.edges`.
    focused_edge: Option<usize>,
    /// What the run's **Template** hand-off pinned, while the repository editor
    /// was opened from a run.
    template_pin: Option<TemplatePin>,
}

/// The repository's default flow slot, resolved through the engine's flow set.
///
/// The legacy slot is the default; a repository with no flow files starts from
/// the legacy slot so its first save writes the legacy path. A sole flow is
/// the default even when it is broken — the editor opens that slot so its
/// broken-file guard can report the problem without overwriting it. Multiple
/// named flows with no legacy default have no default: the engine's ambiguity
/// error is returned so the screen shows an honest choice, never an arbitrary
/// flow.
fn repository_default_flow(root: &std::path::Path) -> Result<FlowRef, String> {
    let set = FlowSet::discover(root).map_err(|error| error.to_string())?;
    if set.is_empty() {
        return Ok(FlowRef::Legacy);
    }
    match set.resolve_default() {
        Ok(resolved) => Ok(resolved.source),
        Err(error) => {
            if let Some(legacy) = set.legacy() {
                Ok(legacy.source.clone())
            } else if let [only] = set.entries() {
                Ok(only.source.clone())
            } else {
                Err(error.to_string())
            }
        }
    }
}

impl WorkflowScreen {
    /// A screen with no run.
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            run: None,
            repo: None,
            repo_root: None,
            flow: None,
            read_only: false,
            graph: None,
            loaded: None,
            selected: 0,
            fields: None,
            dirty: false,
            notice: None,
            save_warning: None,
            live_runs: Vec::new(),
            status: None,
            error: None,
            saving: HashSet::new(),
            revisions: Vec::new(),
            focus: cx.focus_handle(),
            list_scroll: ScrollHandle::new(),
            catalog: store::Settings::load().catalog,
            open_select: None,
            select_anchors: Anchors::new(),
            select_focus: [
                cx.focus_handle(),
                cx.focus_handle(),
                cx.focus_handle(),
                cx.focus_handle(),
            ],
            isolation: None,
            isolation_problem: None,
            isolation_notice: None,
            isolation_error: None,
            isolation_sync: None,
            isolation_chat: crate::isolation_chat_host::real_chat(),
            isolation_chat_panel: None,
            graph_fields: None,
            repair: None,
            broken_repair: None,
            field_issues: Vec::new(),
            undo_stack: Vec::new(),
            diff_revision: None,
            focused_edge: None,
            template_pin: None,
        }
    }

    /// Re-read the door's catalog on the background executor and keep it.
    ///
    /// The editor offers the harnesses, models and efforts the door publishes,
    /// so a step's choice is picked from what exists rather than typed from
    /// memory. A headless runtime that is not reachable leaves the cached list
    /// in place: a stale choice is better than an empty one, and the fields
    /// stay free text. The read is passive; only run dispatch starts the CLI.
    fn refresh_catalog(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let catalog = cx
                .background_executor()
                .spawn(async { warp_flow_core::door::read_catalog() })
                .await;
            let Ok(catalog) = catalog else {
                return;
            };
            let entries: Vec<store::CatalogEntry> = catalog
                .into_iter()
                .map(|harness| store::CatalogEntry {
                    id: harness.id,
                    label: harness.label,
                    models: harness
                        .models
                        .into_iter()
                        .map(|model| store::CatalogModelEntry {
                            key: model.key,
                            variants: model.variants,
                        })
                        .collect(),
                    agents: harness
                        .agents
                        .into_iter()
                        .map(|agent| store::CatalogAgentEntry {
                            name: agent.name,
                            mode: agent.mode,
                            hidden: agent.hidden,
                        })
                        .collect(),
                })
                .collect();
            this.update(cx, |this, cx| {
                this.catalog = entries.clone();
                cx.notify();
            })
            .ok();
            // remember it, so the next launch starts with a list
            store::Settings::update(|saved| saved.catalog = entries);
        })
        .detach();
    }

    /// Show `run`: take the scan's graph as the working copy, or as the
    /// revision the run uses when the payload is read-only.
    pub fn show(&mut self, run: ScreenRun, cx: &mut Context<Self>) {
        let same = self.run.as_ref().is_some_and(|shown| {
            shown.run.dir == run.run.dir
                && shown.read_only == run.read_only
                && shown.run.graph == run.run.graph
                && !(self.dirty && !run.read_only)
        });
        self.read_only = run.read_only;
        self.run = Some(run);
        if same {
            return;
        }
        self.close_isolation_chat();
        // A run reads its own pinned copy (`<issue>/workflow.toml`); it is
        // not the repository flow this screen edited a moment ago. Clearing
        // the repository identity makes `path` resolve the pin, never a
        // repository slot.
        self.repo = None;
        self.repo_root = None;
        self.flow = None;
        self.notice = None;
        self.save_warning = None;
        self.live_runs.clear();
        self.repair = None;
        self.broken_repair = None;
        self.graph_fields = None;
        self.field_issues.clear();
        self.undo_stack.clear();
        self.diff_revision = None;
        self.focused_edge = None;
        self.template_pin = None;
        self.isolation = None;
        self.isolation_problem = None;
        self.isolation_notice = None;
        self.isolation_error = None;
        self.load_graph(cx);
    }

    /// Show `repo`'s default flow: the file the repository's runs are cut
    /// from. The engine's flow set resolves the default — the legacy
    /// `.flow/workflow.toml` when it exists, else a sole named flow, else (for
    /// a repository with no flow files) the legacy slot the first save writes.
    /// Multiple named flows with no legacy default are ambiguous: the screen
    /// shows the engine's choice error instead of picking one. A save appends
    /// a revision here, and every run started after it reads that revision; a
    /// run already driving keeps the copy it pinned.
    pub fn show_repository(&mut self, repo: PathBuf, cx: &mut Context<Self>) {
        // An unsaved edit survives the window's two-second poll, and so does a
        // repository already on screen: reloading would throw the edit away.
        // The one case that must reload is a screen that has never read this
        // repository, or one whose file changed under it — and the file is
        // re-read on every open, so a template created after the first visit
        // appears without switching repositories.
        let same_repo = self.run.is_none() && self.repo.as_ref() == Some(&repo);
        // Resolve the git root once: a repository configured by a subfolder
        // keeps its configured spelling as identity, while its flows are the
        // checkout's one `<root>/.flow/` set.
        let root = self.repository_root(&repo, same_repo);
        let root_path = root.as_deref().unwrap_or(repo.as_path());
        match repository_default_flow(root_path) {
            Ok(flow) => self.open_repository_flow(repo, root, flow, same_repo, cx),
            Err(message) => self.show_unavailable(repo, root, message, cx),
        }
    }

    /// Show one repository flow in the editor: a named `.flow/<id>.toml` flow
    /// or the legacy `.flow/workflow.toml` slot. The path is resolved by the
    /// engine from the repository and `flow`; a save writes exactly that file
    /// and never a run pin or another flow.
    ///
    /// The same-open/reload guard includes `flow`, so polling one flow never
    /// preserves or reloads another. A dirty edit survives a poll of the same
    /// flow; switching to a different flow opens that flow's file.
    pub fn show_flow(&mut self, repo: PathBuf, flow: FlowRef, cx: &mut Context<Self>) {
        let same_repo = self.run.is_none() && self.repo.as_ref() == Some(&repo);
        let root = self.repository_root(&repo, same_repo);
        if let Some(id) = flow.named_id()
            && let Err(error) = validate_id(id)
        {
            self.show_unavailable(repo, root, error.to_string(), cx);
            return;
        }
        self.open_repository_flow(repo, root, flow, same_repo, cx);
    }

    /// Show the flow a store [`store::FlowView`] names. The view is the scan's
    /// reading of a repository flow, so its slot is the engine's `FlowRef`;
    /// the editor still resolves the path itself from that identity.
    pub fn show_flow_view(
        &mut self,
        repo: PathBuf,
        flow: &store::FlowView,
        cx: &mut Context<Self>,
    ) {
        let same_repo = self.run.is_none() && self.repo.as_ref() == Some(&repo);
        match flow.flow_ref() {
            Some(flow_ref) => self.show_flow(repo, flow_ref, cx),
            None => {
                let root = self.repository_root(&repo, same_repo);
                self.show_unavailable(
                    repo,
                    root,
                    format!(
                        "flow `{}` at {} has no slot identity; reopen the repository and its \
                         flows",
                        flow.label(),
                        flow.path.display()
                    ),
                    cx,
                );
            }
        }
    }

    /// The checkout root where the repository's `.flow/` folder lives, reused
    /// for a repository already on screen so a poll costs no git child.
    fn repository_root(&self, repo: &std::path::Path, same_repo: bool) -> Option<PathBuf> {
        if same_repo {
            self.repo_root.clone()
        } else {
            Repo::open(repo).ok().map(|opened| opened.root)
        }
    }

    /// Open a resolved repository flow, keeping the same-open and reload
    /// guards keyed by the repository *and* the flow slot.
    fn open_repository_flow(
        &mut self,
        repo: PathBuf,
        repo_root: Option<PathBuf>,
        flow: FlowRef,
        same_repo: bool,
        cx: &mut Context<Self>,
    ) {
        let same = same_repo && self.flow.as_ref() == Some(&flow);
        if same {
            if self.dirty {
                return;
            }
            // A file being repaired in the raw editor keeps its text through a
            // poll: a two-second refresh must never overwrite what the person
            // is typing, exactly like an unsaved graph edit.
            if self.repair.is_some() {
                return;
            }
            // A poll that changed nothing must not rebuild the editor (and
            // drop the selected step, the open fields or the status). Reload
            // only when this flow's file on disk actually differs.
            let on_disk = self.path().map(|path| {
                let read = Workflow::read(&path).ok();
                (read, path)
            });
            let unchanged = match on_disk {
                Some((Some(graph), _)) => self.loaded.as_ref() == Some(&graph),
                Some((None, path)) => self.loaded.is_none() && !path.is_file(),
                None => self.loaded.is_none(),
            };
            if unchanged {
                // Policy files and machine `state.json` can change without the
                // flow TOML changing (Settings uninstall, external edit). Both
                // reads are local file reads only — no host, network or child
                // process — so refresh the isolation card on the poll tick.
                if !self.saving_in_place() {
                    self.reload_isolation();
                    cx.notify();
                }
                return;
            }
        }
        self.close_isolation_chat();
        self.run = None;
        self.read_only = false;
        self.repo_root = repo_root;
        self.repo = Some(repo);
        self.flow = Some(flow);
        self.notice = None;
        self.save_warning = None;
        self.live_runs.clear();
        self.repair = None;
        self.broken_repair = None;
        self.graph_fields = None;
        self.field_issues.clear();
        self.undo_stack.clear();
        self.diff_revision = None;
        self.focused_edge = None;
        self.template_pin = None;
        self.load_graph(cx);
        self.refresh_catalog(cx);
        self.isolation_notice = None;
        self.isolation_error = None;
        self.reload_isolation();
    }

    /// Show an honest error state when no single flow can be opened (an
    /// ambiguous flow set, an unreadable flow set, or an invalid flow id).
    /// There is no working graph and no path to save, so the editor cannot
    /// silently fall back to the legacy slot or overwrite a flow file.
    fn show_unavailable(
        &mut self,
        repo: PathBuf,
        repo_root: Option<PathBuf>,
        message: String,
        cx: &mut Context<Self>,
    ) {
        self.close_isolation_chat();
        self.run = None;
        self.read_only = false;
        self.repo_root = repo_root;
        self.repo = Some(repo);
        self.flow = None;
        self.graph = None;
        self.loaded = None;
        self.selected = 0;
        self.fields = None;
        self.dirty = false;
        self.notice = None;
        self.save_warning = None;
        self.status = None;
        self.error = Some(message);
        self.revisions.clear();
        self.repair = None;
        self.broken_repair = None;
        self.graph_fields = None;
        self.field_issues.clear();
        self.undo_stack.clear();
        self.diff_revision = None;
        self.focused_edge = None;
        self.template_pin = None;
        self.isolation = None;
        self.isolation_problem = None;
        self.isolation_notice = None;
        self.isolation_error = None;
        self.isolation_sync = None;
        cx.notify();
    }

    /// Seed the working copy from the scan (no filesystem read: the scan already
    /// carries the parsed graph).
    fn load_graph(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        self.save_warning = None;
        self.isolation_sync = None;
        self.repair = None;
        self.broken_repair = None;
        self.graph_fields = None;
        self.field_issues.clear();
        self.undo_stack.clear();
        self.diff_revision = None;
        self.focused_edge = None;
        self.template_pin = None;
        let Some(run) = self.run.clone() else {
            self.load_template(cx);
            return;
        };
        // The editor always has a graph to write: a run without a file starts
        // from the shipped shape. The read-only reading does not: a missing
        // revision is a fact the tab states, not a shape it invents.
        let graph = if self.read_only {
            run.run.graph.clone()
        } else {
            Some(run.run.graph.clone().unwrap_or_else(new_graph))
        };
        self.selected = 0;
        self.loaded = run.run.graph.clone();
        self.dirty = !self.read_only && run.run.graph.is_none();
        self.status = None;
        self.error = self
            .read_only
            .then(|| run.run.workflow_note.clone())
            .flatten();
        self.fields = None;
        self.revisions = graph
            .as_ref()
            .map(|graph| vec![Revision::loaded(graph)])
            .unwrap_or_default();
        self.graph = graph;
        cx.notify();
    }

    /// Load the repository's template from its file. A missing or unreadable
    /// file is a note and the shipped shape, never an empty editor: a person
    /// opened this tab to write one.
    fn load_template(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        self.save_warning = None;
        self.isolation_sync = None;
        self.repair = None;
        self.broken_repair = None;
        self.graph_fields = None;
        self.field_issues.clear();
        self.undo_stack.clear();
        self.diff_revision = None;
        self.focused_edge = None;
        let Some(path) = self.path() else {
            return;
        };
        // The legacy slot's first save may create `workflow.toml` from the
        // shipped shape (the existing fresh-repository behavior). A named
        // flow is only ever created through the flow-store creation path, so
        // a missing named file is an honest error, never a new document
        // offered over the name.
        if !path.is_file() && self.flow.as_ref().is_some_and(|flow| !flow.is_legacy()) {
            let label = self
                .flow_identity()
                .unwrap_or_else(|| layout::file_name(&path));
            self.selected = 0;
            self.loaded = None;
            self.dirty = false;
            self.status = None;
            self.error = Some(format!(
                "flow `{label}` does not exist at {}; add a new flow from the repository \
                 instead of writing one here",
                path.display()
            ));
            self.fields = None;
            self.revisions.clear();
            self.graph = None;
            self.repair = None;
            self.broken_repair = None;
            cx.notify();
            return;
        }
        let read = Workflow::read(&path);
        if path.is_file()
            && let Err(error) = &read
        {
            // A file that exists but does not parse opens the raw repair
            // editor instead of a dead end. The default menu is never offered
            // over it: `graph` stays `None`, so neither Save nor Add can write
            // the shipped shape over the graph a person wrote.
            let error = error.to_string();
            let original = std::fs::read_to_string(&path).unwrap_or_default();
            self.selected = 0;
            self.loaded = None;
            self.dirty = false;
            self.status = None;
            self.error = Some(format!(
                "{error}\nThe file is left alone until it parses: repair the TOML below, \
                 or fix it outside Warp Flow and reload."
            ));
            self.repair = Some(RawRepair {
                input: None,
                original: original.clone(),
                text: original,
                error: Some(error.clone()),
                live_error: Some(error),
                live_summary: None,
            });
            self.fields = None;
            self.revisions.clear();
            self.graph = None;
            cx.notify();
            return;
        }
        let error = read.as_ref().err().map(|error| {
            if path.is_file() {
                format!("{error}")
            } else {
                "The repository has no .flow/workflow.toml; the shipped shape is below, and \
                 Save writes the first revision."
                    .to_owned()
            }
        });
        let graph = read.as_ref().ok().cloned();
        self.selected = 0;
        self.loaded = graph.clone();
        self.dirty = graph.is_none();
        self.status = None;
        self.error = error;
        self.fields = None;
        let working = graph.clone().or_else(|| Some(new_graph()));
        self.revisions = working
            .as_ref()
            .map(|graph| vec![Revision::loaded(graph)])
            .unwrap_or_default();
        self.graph = working;
        cx.notify();
    }

    /// Close the isolation chat panel and cancel any session it started.
    fn close_isolation_chat(&mut self) {
        if let Some(panel) = self.isolation_chat_panel.take() {
            panel.cancel.cancel();
        }
    }

    /// Re-read the flow's committed agent policy and this machine's install
    /// state.
    ///
    /// Flow discovery decides whether the policy is valid for the flow's
    /// committed steps; the machine record decides what the isolation section
    /// can offer. A fresh flow with no file yet has no policy.
    fn reload_isolation(&mut self) {
        self.isolation = None;
        self.isolation_problem = None;
        self.isolation_sync = None;
        if self.read_only || self.repo.is_none() {
            return;
        }
        let Some(path) = self.path() else {
            return;
        };
        if !path.is_file() {
            return;
        }
        let Some(flow) = self.flow.clone() else {
            return;
        };
        let root = self
            .repo_root
            .clone()
            .or_else(|| self.repo.clone())
            .unwrap_or_default();
        let Ok(set) = FlowSet::discover(&root) else {
            return;
        };
        let id = match &flow {
            FlowRef::Legacy => self
                .loaded
                .as_ref()
                .map(|graph| graph.name.clone())
                .or_else(|| self.graph.as_ref().map(|graph| graph.name.clone())),
            FlowRef::Named(id) => Some(id.clone()),
        };
        let Some(id) = id else {
            return;
        };
        let Some(entry) = set
            .entries()
            .iter()
            .find(|entry| entry.id.as_deref() == Some(id.as_str()))
        else {
            return;
        };
        self.isolation_problem = entry.policy_problem.clone();
        let Some(policy) = entry.policy.clone() else {
            return;
        };
        let state = isolation_install::state(&policy);
        let approved = state
            .as_ref()
            .is_some_and(|state| state.approved_at.is_some());
        let declined = state
            .as_ref()
            .is_some_and(|state| state.declined_at.is_some() && state.approved_at.is_none());
        let last_error = state.as_ref().and_then(|state| state.last_error.clone());
        let caveats = state
            .as_ref()
            .and_then(|state| state.materialized.as_ref())
            .map(|materialized| materialized.caveats.clone())
            .unwrap_or_default();
        self.isolation = Some(IsolationInfo {
            policy: policy.clone(),
            approved,
            declined,
            current: isolation_install::is_current(&policy),
            outdated_dsh: isolation_install::dsh_outdated(&policy),
            last_error,
            caveats,
        });
    }

    /// Whether the person explicitly chose **Update policy to match flow** for
    /// the graph the editor is still holding.
    fn isolation_sync_active(&self) -> bool {
        let Some(info) = self.isolation.as_ref() else {
            return false;
        };
        let Some(graph) = self.graph.as_ref() else {
            return false;
        };
        self.isolation_sync
            .as_ref()
            .is_some_and(|snapshot| snapshot == graph)
            && sync_policy_to_flow(&info.policy, graph).is_ok()
    }

    /// The committed policy's difference from the working graph, when both
    /// exist.
    fn isolation_delta(&self) -> Option<PolicyDelta> {
        let info = self.isolation.as_ref()?;
        let graph = self.graph.as_ref()?;
        Some(policy_delta(&info.policy, graph))
    }

    /// **Update policy to match flow**: the person's explicit resolution for
    /// the policy delta. It never saves by itself; it assigns the joining
    /// steps to the flow agent in the working graph and remembers the choice,
    /// so the next Save writes the graph and the synced policy together.
    fn sync_isolation_policy(&mut self, cx: &mut Context<Self>) {
        if self.read_only || self.saving_in_place() {
            return;
        }
        self.isolation_error = None;
        self.isolation_notice = None;
        let Some(info) = self.isolation.clone() else {
            return;
        };
        let Some(graph) = self.graph.clone() else {
            return;
        };
        if policy_delta(&info.policy, &graph).is_empty() {
            return;
        }
        match sync_policy_to_flow(&info.policy, &graph) {
            Ok((synced_workflow, _synced_policy)) => {
                if synced_workflow != graph {
                    self.record_undo();
                    self.graph = Some(synced_workflow.clone());
                    self.selected = self
                        .selected
                        .min(synced_workflow.steps.len().saturating_sub(1));
                    self.fields = None;
                    self.graph_fields = None;
                    self.focused_edge = None;
                }
                self.isolation_sync = Some(synced_workflow);
                self.refresh_dirty();
                self.error = None;
                self.status = None;
                self.notice = None;
                self.save_warning = None;
            }
            Err(error) => {
                self.isolation_sync = None;
                self.isolation_error = Some(format!(
                    "Cannot update the flow's agent policy to match this graph: {error}. Add a \
                     harness step to keep on the flow agent, or use Remove isolation."
                ));
            }
        }
        cx.notify();
    }

    /// The file this tab writes: the repository's template, or — on a run's
    /// read-only tab — the copy that run reads.
    fn path(&self) -> Option<PathBuf> {
        if let Some(repo) = &self.repo {
            let root = self.repo_root.as_deref().unwrap_or(repo.as_path());
            let flow = self.flow.as_ref()?;
            return Some(flow_path(root, flow));
        }
        let run = self.run.as_ref()?;
        Some(
            run.run
                .workflow_path
                .clone()
                .unwrap_or_else(|| layout::pinned_workflow(run.issue())),
        )
    }

    /// The flow identity the editor header names: a named flow's id, or the
    /// legacy flow's embedded `Workflow.name` when its graph is loaded.
    fn flow_identity(&self) -> Option<String> {
        match self.flow.as_ref()? {
            FlowRef::Legacy => self
                .graph
                .as_ref()
                .or(self.loaded.as_ref())
                .map(|graph| graph.name.clone()),
            FlowRef::Named(id) => Some(id.clone()),
        }
    }

    /// The revision `run.md` says this run uses, when it names one.
    fn recorded_revision(&self) -> Option<u32> {
        let workflow = &self.run.as_ref()?.run.workflow;
        let (_, revision) = workflow.rsplit_once('@')?;
        revision.trim().parse().ok()
    }

    /// The selected step, when there is one.
    fn step(&self) -> Option<&Step> {
        self.graph.as_ref()?.steps.get(self.selected)
    }

    /// The list's rows: the graph's steps, with the run's state beside them
    /// when there is a run.
    ///
    /// The graph is the source in both modes. `Repos › Workflow` has no run at
    /// all, and it is the screen that edits the template — reading the rows
    /// from the run made the list empty there, so a repository's own steps were
    /// invisible in the one place they are edited.
    fn facts(&self) -> Vec<StepFacts> {
        let state_of = |id: &str| {
            self.run.as_ref().and_then(|run| {
                run.run
                    .steps
                    .iter()
                    .find(|step| step.id == id)
                    .map(|step| step.state)
            })
        };
        if let Some(graph) = &self.graph {
            return graph
                .steps
                .iter()
                .map(|step| StepFacts {
                    id: step.id.clone(),
                    kind: step.kind,
                    meta: step_meta(step),
                    state: state_of(&step.id),
                    skill: step.skill.clone(),
                    command: step.command.clone(),
                    produces: step.produces.clone(),
                    depends_on: step.depends_on.clone(),
                    per_task: step.per_task,
                    enabled: step.enabled,
                })
                .collect();
        }
        // No graph at all: the run names a revision the folder no longer
        // carries, so the log's steps are all there is to draw.
        let Some(run) = self.run.as_ref() else {
            return Vec::new();
        };
        run.run
            .steps
            .iter()
            .map(|step| StepFacts {
                id: step.id.clone(),
                kind: step.kind.unwrap_or(StepKind::Harness),
                meta: log_step_meta(step),
                state: Some(step.state),
                skill: None,
                command: None,
                produces: None,
                depends_on: None,
                per_task: step.per_task,
                enabled: true,
            })
            .collect()
    }

    /// Edit the selected step and mark the graph dirty.
    fn edit_step(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut Step)) {
        self.record_undo();
        self.isolation_sync = None;
        let Some(graph) = self.graph.as_mut() else {
            return;
        };
        let Some(step) = graph.steps.get_mut(self.selected) else {
            return;
        };
        edit(step);
        self.refresh_dirty();
        self.focused_edge = None;
        self.notice = None;
        self.save_warning = None;
        self.status = None;
        self.error = None;
        cx.notify();
    }

    /// Rename step `old_id` to `new_id` and carry every graph reference to it
    /// along in one undoable graph mutation. Dependency modes (`None` for All
    /// above, `Some([])` for root) stay as written.
    fn rename_step(&mut self, old_id: &str, new_id: &str, cx: &mut Context<Self>) {
        if old_id == new_id {
            return;
        }
        let Some(index) = self
            .graph
            .as_ref()
            .and_then(|graph| graph.steps.iter().position(|step| step.id == old_id))
        else {
            return;
        };
        self.record_undo();
        self.isolation_sync = None;
        if let Some(graph) = self.graph.as_mut() {
            rename_step_references(graph, index, new_id);
        }
        self.refresh_dirty();
        self.focused_edge = None;
        self.notice = None;
        self.save_warning = None;
        self.status = None;
        self.error = None;
        cx.notify();
    }

    /// Set the selected gate's `timeout_secs` from its text input. An invalid
    /// draft keeps the graph's previous timeout and records a blocking field
    /// finding instead of silently dropping back to the 900 s default.
    fn set_step_timeout(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(step_id) = self.step().map(|step| step.id.clone()) else {
            return;
        };
        let parsed: Option<Option<u64>> = if text.is_empty() {
            Some(None)
        } else {
            text.parse::<u64>().ok().filter(|secs| *secs > 0).map(Some)
        };
        let Some(new_timeout) = parsed else {
            let issue = Issue {
                step: Some(step_id),
                field: Some("timeout_secs"),
                code: TIMEOUT_DRAFT_CODE,
                blocking: true,
                message: format!("timeout_secs `{text}` is not a positive number of seconds"),
                hint: "enter a positive number of seconds, or leave empty for the default 900"
                    .to_owned(),
            };
            self.field_issues
                .retain(|existing| existing.code != TIMEOUT_DRAFT_CODE);
            self.field_issues.push(issue);
            self.notice = None;
            self.error = None;
            cx.notify();
            return;
        };
        self.field_issues
            .retain(|existing| existing.code != TIMEOUT_DRAFT_CODE);
        let current = self.step().and_then(|step| step.timeout_secs);
        if current != new_timeout {
            self.record_undo();
            if let Some(step) = self
                .graph
                .as_mut()
                .and_then(|graph| graph.steps.get_mut(self.selected))
            {
                step.timeout_secs = new_timeout;
            }
            self.isolation_sync = None;
            self.notice = None;
            self.save_warning = None;
            self.status = None;
            self.error = None;
        }
        self.refresh_dirty();
        cx.notify();
    }

    /// Keep a snapshot of the working graph before a mutation, for Undo.
    fn record_undo(&mut self) {
        if let Some(graph) = self.graph.as_ref() {
            self.undo_stack.push(graph.clone());
            if self.undo_stack.len() > 64 {
                self.undo_stack.remove(0);
            }
        }
    }

    /// Whether the working graph differs from the graph the file holds.
    ///
    /// A fresh repository slot starts from the default menu with no file yet;
    /// anything other than that untouched menu is unsaved work. A run with no
    /// pinned file starts dirty (its shape is still unwritten), as before.
    fn refresh_dirty(&mut self) {
        self.dirty = match &self.loaded {
            Some(saved) => self.graph.as_ref() != Some(saved),
            None if self.broken_repair.is_some() => true,
            None if self.run.is_some() => self.graph.is_some(),
            None => self.graph.as_ref() != Some(&new_graph()),
        };
    }

    /// Undo the last in-memory graph mutation. The restored graph is unsaved
    /// work: Save is still the one way to write it.
    fn undo(&mut self, cx: &mut Context<Self>) {
        if self.read_only || self.saving_in_place() {
            return;
        }
        let Some(previous) = self.undo_stack.pop() else {
            return;
        };
        self.graph = Some(previous);
        self.isolation_sync = None;
        self.selected = self.selected.min(
            self.graph
                .as_ref()
                .map_or(0, |graph| graph.steps.len().saturating_sub(1)),
        );
        self.fields = None;
        self.graph_fields = None;
        self.field_issues.clear();
        self.focused_edge = None;
        self.refresh_dirty();
        self.notice = Some(format!(
            "Undid the last edit{}. The graph is still unsaved until Save.",
            if self.undo_stack.is_empty() {
                String::new()
            } else {
                format!(" ({} more to undo)", self.undo_stack.len())
            }
        ));
        self.error = None;
        self.status = None;
        self.save_warning = None;
        cx.notify();
    }

    /// Whether a save for this screen's file is in flight.
    fn saving_in_place(&self) -> bool {
        self.path().is_some_and(|path| self.saving.contains(&path))
    }

    /// Toggle the selected step's **Enabled** switch. Enabling a gate whose
    /// command is still a `REPLACE:` placeholder is refused with its reason, so
    /// a parked default-menu gate cannot be switched on to a graph Save would
    /// then refuse.
    fn set_step_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let Some(step) = self.step() else {
            return;
        };
        if enabled && step.kind == StepKind::Gate && step.placeholder_command().is_some() {
            self.error = Some(format!(
                "gate step `{}` still has an unfilled REPLACE: placeholder; write the \
                 repository's own command before enabling it",
                step.id
            ));
            cx.notify();
            return;
        }
        self.edit_step(cx, |step| step.enabled = enabled);
        cx.notify();
    }

    /// The inputs for the selected step, created on first need and refilled
    /// whenever the selection moves.
    fn ensure_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Fields> {
        if let Some(fields) = self.fields.clone() {
            return Some(fields);
        }
        let step = self.step()?.clone();
        let make =
            |window: &mut Window, cx: &mut Context<Self>, text: String, hint: &'static str| {
                cx.new(|cx| {
                    InputState::new(window, cx)
                        .default_value(text)
                        .placeholder(hint)
                })
            };
        let id = make(window, cx, step.id.clone(), "a unique step id");
        let skill = make(
            window,
            cx,
            step.skill.clone().unwrap_or_default(),
            "the skill the session reads",
        );
        let command = make(
            window,
            cx,
            step.command.clone().unwrap_or_default(),
            "the shell command a gate step runs",
        );
        let command_windows = make(
            window,
            cx,
            step.command_windows.clone().unwrap_or_default(),
            "the Windows-only replacement command; empty runs the same command",
        );
        let cwd = make(
            window,
            cx,
            step.cwd.clone().unwrap_or_default(),
            "the folder the command runs in; empty is the worktree root",
        );
        let timeout = make(
            window,
            cx,
            step.timeout_secs
                .map(|secs| secs.to_string())
                .unwrap_or_default(),
            "seconds before the gate fails; empty is 900",
        );
        let produces = make(
            window,
            cx,
            step.produces.clone().unwrap_or_default(),
            "an artifact in the run folder",
        );
        let on_conflict = make(
            window,
            cx,
            step.on_conflict.clone().unwrap_or_default(),
            "the step that resolves a conflicted merge; empty names none",
        );
        let on_gate_failed = make(
            window,
            cx,
            step.on_gate_failed.clone().unwrap_or_default(),
            "the step that fixes a failed per-task gate; empty names none",
        );
        let mut options = Vec::new();
        for (index, option) in step
            .options
            .clone()
            .unwrap_or_default()
            .into_iter()
            .enumerate()
        {
            let input = make(window, cx, option, "an answer option");
            let watched = input.clone();
            let read = input.clone();
            cx.subscribe(&watched, move |this, _, event: &InputEvent, cx| {
                if !matches!(event, InputEvent::Change) {
                    return;
                }
                let text = read.read(cx).value().to_string();
                this.edit_step(cx, |step| {
                    let options = step.options.get_or_insert_with(Vec::new);
                    if let Some(slot) = options.get_mut(index) {
                        *slot = text;
                    }
                });
            })
            .detach();
            options.push(input);
        }
        let watched: Vec<(Entity<InputState>, Field)> = vec![
            (id.clone(), Field::Id),
            (skill.clone(), Field::Skill),
            (command.clone(), Field::Command),
            (command_windows.clone(), Field::CommandWindows),
            (cwd.clone(), Field::Cwd),
            (timeout.clone(), Field::Timeout),
            (produces.clone(), Field::Produces),
            (on_conflict.clone(), Field::OnConflict),
            (on_gate_failed.clone(), Field::OnGateFailed),
        ];
        for (input, which) in watched {
            let watched = input.clone();
            cx.subscribe(&watched, move |this, _, event: &InputEvent, cx| {
                if !matches!(event, InputEvent::Change) {
                    return;
                }
                let text = input.read(cx).value().to_string();
                let text = text.trim().to_owned();
                match which {
                    Field::Id => {
                        if let Some(old_id) = this.step().map(|step| step.id.clone()) {
                            this.rename_step(&old_id, &text, cx);
                        }
                    }
                    Field::Timeout => this.set_step_timeout(&text, cx),
                    _ => this.edit_step(cx, |step| match which {
                        Field::Skill => step.skill = (!text.is_empty()).then_some(text),
                        Field::Command => step.command = (!text.is_empty()).then_some(text),
                        Field::CommandWindows => {
                            step.command_windows = (!text.is_empty()).then_some(text)
                        }
                        Field::Cwd => step.cwd = (!text.is_empty()).then_some(text),
                        Field::Produces => step.produces = (!text.is_empty()).then_some(text),
                        Field::OnConflict => step.on_conflict = (!text.is_empty()).then_some(text),
                        Field::OnGateFailed => {
                            step.on_gate_failed = (!text.is_empty()).then_some(text)
                        }
                        Field::Id | Field::Timeout => {}
                    }),
                }
            })
            .detach();
        }
        let fields = Fields {
            id,
            skill,
            command,
            command_windows,
            cwd,
            timeout,
            produces,
            options,
            on_conflict,
            on_gate_failed,
        };
        self.fields = Some(fields.clone());
        Some(fields)
    }

    /// Move the inspector's inputs to the selected step's values.
    fn refill_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(step) = self.step().cloned() else {
            return;
        };
        let option_values = step.options.clone().unwrap_or_default();
        if self
            .fields
            .as_ref()
            .is_some_and(|fields| fields.options.len() != option_values.len())
        {
            // A different question shape or option count needs fresh inputs:
            // rebuilding on the next frame keeps each subscription bound to
            // its own option.
            self.fields = None;
            return;
        }
        let Some(fields) = self.fields.as_ref() else {
            return;
        };
        let values = [
            (fields.id.clone(), step.id.clone()),
            (fields.skill.clone(), step.skill.clone().unwrap_or_default()),
            (
                fields.command.clone(),
                step.command.clone().unwrap_or_default(),
            ),
            (
                fields.command_windows.clone(),
                step.command_windows.clone().unwrap_or_default(),
            ),
            (fields.cwd.clone(), step.cwd.clone().unwrap_or_default()),
            (
                fields.timeout.clone(),
                step.timeout_secs
                    .map(|secs| secs.to_string())
                    .unwrap_or_default(),
            ),
            (
                fields.produces.clone(),
                step.produces.clone().unwrap_or_default(),
            ),
            (
                fields.on_conflict.clone(),
                step.on_conflict.clone().unwrap_or_default(),
            ),
            (
                fields.on_gate_failed.clone(),
                step.on_gate_failed.clone().unwrap_or_default(),
            ),
        ];
        for (input, value) in values {
            input.update(cx, |state, cx| {
                if state.value().as_ref() != value {
                    state.set_value(SharedString::from(value), window, cx);
                }
            });
        }
        for (input, value) in fields.options.iter().zip(option_values) {
            input.update(cx, |state, cx| {
                if state.value().as_ref() != value {
                    state.set_value(SharedString::from(value), window, cx);
                }
            });
        }
    }

    /// Set the selected step's kind, keeping the merge step's fixed shape.
    fn set_kind(&mut self, key: &str, cx: &mut Context<Self>) {
        let kind = match key {
            "gate" => StepKind::Gate,
            "question" => StepKind::Question,
            "merge" => StepKind::Merge,
            "summary" => StepKind::Summary,
            "cleanup" => StepKind::Cleanup,
            _ => StepKind::Harness,
        };
        self.edit_step(cx, |step| {
            step.kind = kind;
            if kind != StepKind::Question {
                // The question shape and its options belong to a question step
                // (ADR-0034).
                step.ask = None;
                step.options = None;
            }
            if kind != StepKind::Merge {
                // `on_conflict` is a merge's field and nobody else's:
                // validation refuses it (or `on_gate_failed`) on another kind,
                // and a cleanup step declares nothing (ADR-0020, ADR-0021,
                // ADR-0024).
                step.on_conflict = None;
                step.on_gate_failed = None;
                step.mode = None;
                step.push = false;
            }
            if kind != StepKind::Gate {
                // A command, folder and timeout are a gate's shape.
                step.command = None;
                step.command_windows = None;
                step.cwd = None;
                step.timeout_secs = None;
            }
            if kind != StepKind::Harness {
                // A skill and a harness/agent/model/effort are a harness's shape.
                step.skill = None;
                step.harness = None;
                step.agent = None;
                step.model = None;
                step.effort = None;
                step.disable_mcp = false;
            }
            if matches!(
                kind,
                StepKind::Merge | StepKind::Summary | StepKind::Cleanup
            ) {
                step.edges.clear();
            } else {
                // A trigger that does not fit the new kind would make Save
                // refuse the graph after a kind switch.
                step.edges.retain(|edge| edge.when.fits(kind));
            }
            if kind == StepKind::Merge {
                step.per_task = true;
                step.skill = None;
                step.command = None;
                step.command_windows = None;
                step.produces = None;
                // A merge either lands or fails: `validate` refuses a reworking
                // merge, and the rework row is off for one, so the edge goes
                // with the rest of the step's fixed shape.
                step.edges.clear();
            }
            if kind == StepKind::Cleanup {
                // A cleanup is the engine's own housekeeping (ADR-0021): it
                // runs once over the tasks the run resolved and carries nothing
                // to run, so the form's other fields go with the kind.
                step.per_task = false;
                step.command = None;
                step.command_windows = None;
                step.cwd = None;
                step.timeout_secs = None;
                step.skill = None;
                step.harness = None;
                step.model = None;
                step.effort = None;
                step.mode = None;
                step.push = false;
                step.produces = None;
                step.edges.clear();
                step.on_conflict = None;
                step.on_gate_failed = None;
            }
            if kind == StepKind::Summary {
                // A summary is the engine's own deterministic report (K11):
                // it runs once, writes an artifact and carries nothing to run.
                step.per_task = false;
                step.command = None;
                step.command_windows = None;
                step.cwd = None;
                step.timeout_secs = None;
                step.skill = None;
                step.harness = None;
                step.model = None;
                step.effort = None;
                step.mode = None;
                step.push = false;
                step.edges.clear();
                step.on_conflict = None;
                step.on_gate_failed = None;
                if step.produces.is_none() {
                    step.produces = Some("summary.md".to_owned());
                }
            }
        });
        if kind != StepKind::Gate {
            self.field_issues
                .retain(|issue| issue.code != TIMEOUT_DRAFT_CODE);
        }
    }

    /// Add a step at the front, after the selection, or at the end.
    ///
    /// Where a step goes decides what it waits for (ADR-0018): at the front it
    /// waits for nothing, after the selection it waits for that step alone, and
    /// at the end it names nothing — which is "every step above it". With no
    /// selected step, "After" falls back to the end.
    fn add_step(&mut self, place: Place, cx: &mut Context<Self>) {
        self.record_undo();
        self.isolation_sync = None;
        let Some(graph) = self.graph.as_mut() else {
            return;
        };
        let mut number = graph.steps.len() + 1;
        let id = loop {
            let candidate = format!("step-{number}");
            if graph.steps.iter().all(|step| step.id != candidate) {
                break candidate;
            }
            number += 1;
        };
        // A zero-step graph has no selected step to insert after: "After"
        // falls back to the end instead of indexing past the empty list. The
        // screen does not offer the link in that state; a direct call stays
        // safe too.
        let after = graph.steps.get(self.selected).map(|step| step.id.clone());
        let depends_on = match place {
            // a root: it says so, so moving it later does not quietly turn it
            // into a step that waits for the pipeline
            Place::Front => Some(Vec::new()),
            Place::After => after.map(|id| vec![id]),
            // the file's own order is the default, so a step at the end waits
            // for everything above it without naming one of them
            Place::End => None,
        };
        let step = Step {
            id,
            kind: StepKind::Harness,
            enabled: true,
            skill: Some("code".to_owned()),
            harness: None,
            model: None,
            effort: None,
            agent: None,
            disable_mcp: false,
            command: None,
            command_windows: None,
            cwd: None,
            timeout_secs: None,
            depends_on,
            produces: None,
            edges: Vec::new(),
            per_task: false,
            ask: None,
            options: None,
            mode: None,
            push: false,
            on_conflict: None,
            on_gate_failed: None,
        };
        let at = match place {
            Place::Front => 0,
            // An empty graph has no index 1 to insert at; clamping to the
            // current length inserts at the end and cannot panic.
            Place::After => self.selected.saturating_add(1).min(graph.steps.len()),
            Place::End => graph.steps.len(),
        };
        graph.steps.insert(at, step);
        self.selected = at.min(graph.steps.len().saturating_sub(1));
        self.fields = None;
        self.dirty = true;
        self.focused_edge = None;
        self.notice = None;
        self.save_warning = None;
        self.error = None;
        self.list_scroll.scroll_to_item(self.selected);
        cx.notify();
    }

    /// Remove the selected step, moving explicit dependents onto the removed
    /// step's resolved dependencies so no dependent silently becomes a root.
    ///
    /// Implicit dependents (`depends_on` omitted) already read downwards from
    /// the file and lose only the removed step. An explicit `depends_on` list
    /// that named the removed step inherits what that step waited for (with
    /// disabled steps flattened by [`Workflow::resolve`]); a removed root's
    /// dependents stay roots, which is what waiting only for that root meant.
    /// The editor names the edges it rewired in a notice; Discard restores the
    /// last saved graph if the person did not want that change.
    fn remove_step(&mut self, cx: &mut Context<Self>) {
        self.record_undo();
        self.isolation_sync = None;
        let Some(graph) = self.graph.as_mut() else {
            return;
        };
        if graph.steps.is_empty() {
            return;
        }
        if graph.steps.len() == 1 {
            self.error = Some("A flow needs at least one step.".to_owned());
            cx.notify();
            return;
        }
        let inherited = graph
            .steps
            .get(self.selected)
            .map(|step| graph.resolve(step))
            .unwrap_or_default();
        let removed = graph.steps.remove(self.selected);
        let mut rewired: Vec<(String, Vec<String>)> = Vec::new();
        for step in &mut graph.steps {
            if let Some(named) = step.depends_on.as_mut() {
                let mut depended = false;
                let mut next: Vec<String> = Vec::with_capacity(named.len() + inherited.len());
                for id in named.drain(..) {
                    if id == removed.id {
                        depended = true;
                        for dependency in &inherited {
                            if dependency != &step.id && !next.contains(dependency) {
                                next.push(dependency.clone());
                            }
                        }
                    } else if id != step.id && !next.contains(&id) {
                        next.push(id);
                    }
                }
                *named = next;
                if depended {
                    rewired.push((step.id.clone(), named.clone()));
                }
            }
            step.edges.retain(|edge| edge.to != removed.id);
            if step.on_conflict.as_deref() == Some(removed.id.as_str()) {
                step.on_conflict = None;
            }
            if step.on_gate_failed.as_deref() == Some(removed.id.as_str()) {
                step.on_gate_failed = None;
            }
        }
        self.notice = Some(removal_notice(&removed.id, &rewired));
        self.selected = self.selected.min(graph.steps.len().saturating_sub(1));
        self.fields = None;
        self.dirty = true;
        self.focused_edge = None;
        self.save_warning = None;
        self.error = None;
        cx.notify();
    }

    /// Move the selected step up or down among its siblings.
    ///
    /// Siblings share a parent — the first step either names, or neither naming
    /// one — so the arrows reorder declaration order inside one branch and
    /// never across branches. The list is drawn from the resolved dependencies,
    /// and trading a step with a cousin changes nothing a person can see, which
    /// is why the buttons are off when there is no sibling to trade places with.
    fn move_step(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.record_undo();
        self.isolation_sync = None;
        let Some(graph) = self.graph.as_mut() else {
            return;
        };
        let from = self.selected;
        let Some(to) = sibling_index(graph, from, delta) else {
            return;
        };
        let step = graph.steps.remove(from);
        graph.steps.insert(to, step);
        self.selected = to;
        self.dirty = true;
        self.focused_edge = None;
        self.notice = None;
        self.save_warning = None;
        self.list_scroll.scroll_to_item(to);
        cx.notify();
    }

    /// Whether the selected step has a sibling `delta` places away, which is
    /// what the arrows' disabled state reads.
    fn can_move(&self, delta: isize) -> bool {
        self.graph
            .as_ref()
            .is_some_and(|graph| sibling_index(graph, self.selected, delta).is_some())
    }

    /// Whether a draft input holds invalid text the graph cannot carry yet.
    fn has_field_draft(&self) -> bool {
        !self.field_issues.is_empty()
    }

    /// Whether the editor holds work a navigation would lose: a real edit
    /// against the loaded file, an unparseable field draft, or a changed
    /// fresh-repository default menu.
    pub(crate) fn has_unsaved_edits(&self) -> bool {
        if let Some(repair) = &self.repair {
            return repair.edited();
        }
        if self.broken_repair.is_some() {
            return true;
        }
        if self.has_field_draft() {
            return true;
        }
        if !self.dirty {
            return false;
        }
        if self.loaded.is_some() {
            return true;
        }
        // A fresh legacy slot starts from the default menu with no file yet.
        // Leaving the untouched menu loses nothing; any edit does.
        self.graph.as_ref() != Some(&new_graph())
    }

    /// Whether Save has something to write: a dirty graph, or the first
    /// revision of a fresh repository slot.
    pub(crate) fn can_save(&self) -> bool {
        if self.repair.is_some() {
            return !self.read_only
                && self.repair.as_ref().is_some_and(RawRepair::edited)
                && !self.saving_in_place();
        }
        self.graph.is_some()
            && !self.read_only
            && self.isolation_problem.is_none()
            && (self.dirty
                || self.has_field_draft()
                || (self.loaded.is_none()
                    && self.repo.is_some()
                    && self.repair.is_none()
                    && self.broken_repair.is_none()))
    }

    /// Whether a save is in flight for this screen.
    pub(crate) fn save_in_flight(&self) -> bool {
        !self.saving.is_empty()
    }

    /// Save from the page-level button or `Ctrl+S`.
    pub(crate) fn save_from_shortcut(&mut self, cx: &mut Context<Self>) {
        if !self.can_save() {
            return;
        }
        self.save(cx);
    }

    /// The repository's active runs as `title (state)` labels, refreshed from
    /// the window's scan; a save's clean-tree warning names them.
    pub(crate) fn set_live_runs(&mut self, runs: Vec<String>, cx: &mut Context<Self>) {
        if self.live_runs != runs {
            self.live_runs = runs;
            cx.notify();
        }
    }

    /// Drop the unsaved graph and return to the loaded file (or the untouched
    /// default menu for a fresh repository slot). Returns whether it restored
    /// anything; used by both the page's Discard and the navigation guard.
    pub(crate) fn discard_changes(&mut self, cx: &mut Context<Self>) -> bool {
        if self.read_only || self.path().is_some_and(|path| self.saving.contains(&path)) {
            return false;
        }
        if let Some(repair) = self.repair.as_mut() {
            if !repair.edited() {
                return false;
            }
            repair.text = repair.original.clone();
            repair.live_error = repair.error.clone();
            repair.live_summary = None;
            // The textarea is rebuilt from `text` on the next frame; dropping
            // its entity keeps the restore independent of a window handle.
            repair.input = None;
            let original_error = repair.error.clone();
            self.error = original_error.map(|error| {
                format!(
                    "{error}\nThe file is left alone until it parses: repair the TOML below, \
                     or fix it outside Warp Flow and reload."
                )
            });
            self.notice = Some(
                "Discarded the unsaved repair edits; the file's raw text is shown again."
                    .to_owned(),
            );
            cx.notify();
            return true;
        }
        if let Some(broken) = self.broken_repair.take() {
            self.graph = None;
            self.loaded = None;
            self.dirty = false;
            self.selected = 0;
            self.fields = None;
            self.graph_fields = None;
            self.field_issues.clear();
            self.focused_edge = None;
            self.undo_stack.clear();
            self.diff_revision = None;
            self.status = None;
            self.save_warning = None;
            self.error = Some(format!(
                "{}\nThe file is left alone until it parses: repair the TOML below, \
                 or fix it outside Warp Flow and reload.",
                broken.initial_error
            ));
            self.repair = Some(RawRepair {
                input: None,
                original: broken.original.clone(),
                text: broken.original,
                error: Some(broken.initial_error.clone()),
                live_error: Some(broken.initial_error),
                live_summary: None,
            });
            self.revisions.clear();
            self.notice = Some(
                "Discarded the repaired graph; the file is still unreadable and was not touched."
                    .to_owned(),
            );
            cx.notify();
            return true;
        }
        if !self.has_unsaved_edits() {
            return false;
        }
        match self.loaded.clone() {
            Some(saved) => {
                let steps = saved.steps.len();
                self.graph = Some(saved);
                self.isolation_sync = None;
                self.selected = self.selected.min(steps.saturating_sub(1));
                self.dirty = false;
                self.notice = Some(
                    "Discarded the unsaved changes; the editor is back to the last saved \
                     revision."
                        .to_owned(),
                );
            }
            None => {
                // A fresh repository slot and a run with no pinned file both
                // start from the shipped default menu. A missing named flow
                // has no document to restore and is left alone.
                if self.flow.as_ref().is_some_and(|flow| !flow.is_legacy()) {
                    return false;
                }
                self.graph = Some(new_graph());
                self.isolation_sync = None;
                self.dirty = true;
                self.selected = self.selected.min(
                    self.graph
                        .as_ref()
                        .map_or(0, |graph| graph.steps.len().saturating_sub(1)),
                );
                self.notice =
                    Some("Discarded the edits; the editor is back to the default menu.".to_owned());
            }
        }
        self.fields = None;
        self.graph_fields = None;
        self.field_issues.clear();
        self.refresh_dirty();
        self.focused_edge = None;
        self.diff_revision = None;
        self.error = None;
        self.status = None;
        self.save_warning = None;
        self.reload_isolation();
        cx.notify();
        true
    }

    /// The clean-tree warning one save states, naming the live runs it will
    /// block from Start and Resume when there are any.
    fn save_warning_text(&self) -> String {
        if self.live_runs.is_empty() {
            "The save is uncommitted: the clean-tree check refuses Start and Resume in this \
             repository until .flow/ is committed."
                .to_owned()
        } else {
            format!(
                "The save is uncommitted: until .flow/ is committed, the clean-tree check \
                 refuses Start and Resume for {}.",
                self.live_runs.join(", ")
            )
        }
    }

    /// Validate and write the graph as the next revision.
    fn save(&mut self, cx: &mut Context<Self>) {
        // Save from the raw repair editor is still explicit: it parses the
        // edited text first, and a parse error keeps the file untouched with
        // the error and its location on screen. A graph that parses proceeds
        // through the same validation and append-only write as Parse &
        // continue followed by Save.
        if self.graph.is_none() && self.repair.is_some() {
            self.parse_repair(cx);
            if self.graph.is_none() {
                return;
            }
        }
        let (Some(mut graph), Some(path)) = (self.graph.clone(), self.path()) else {
            return;
        };
        let base_before = graph.clone();
        // One save per path at a time: a second press while the first write
        // is in flight is ignored, so the editor cannot race itself.
        if self.saving.contains(&path) {
            return;
        }
        self.notice = None;
        self.save_warning = None;
        if self.isolation_problem.is_some() {
            self.error = Some(
                "Fix or remove the broken agent isolation policy before saving the flow; saving \
                 alone would advance the flow revision while leaving a mismatched policy."
                    .to_owned(),
            );
            cx.notify();
            return;
        }
        let root = self.repo_root.clone().or_else(|| self.repo.clone());
        let repair_original = self
            .broken_repair
            .as_ref()
            .map(|broken| broken.original.clone());
        // The first save of a fresh flow auto-provisions its agent: the flow
        // and its policy are written together and the agent is installed on
        // this machine. A run's pinned copy never gets a policy here.
        let first_save = self.loaded.is_none() && self.repo.is_some() && repair_original.is_none();
        let sync_active = self.isolation_sync_active();
        let committed_policy = (!first_save && repair_original.is_none())
            .then(|| self.isolation.as_ref().map(|info| info.policy.clone()))
            .flatten();
        let mut policy = if first_save {
            root.as_deref()
                .and_then(|root| propose_policy(root, &graph))
        } else {
            None
        };
        if let Some(committed) = &committed_policy {
            if sync_active {
                // The person explicitly chose **Update policy to match flow**:
                // write the synced graph and policy together, both revision-
                // bumped. Any edit since the choice cleared the flag, so this
                // only runs for the graph they chose it for.
                match sync_policy_to_flow(committed, &graph) {
                    Ok((synced_graph, synced_policy)) => {
                        graph = synced_graph;
                        policy = Some(synced_policy);
                    }
                    Err(error) => {
                        self.error = Some(format!(
                            "Cannot update the flow's agent policy to match this graph: {error}. \
                             Add a harness step to keep on the flow agent, or use Remove isolation."
                        ));
                        cx.notify();
                        return;
                    }
                }
            } else {
                // Keep a policy-carrying flow's revisions in step even when
                // only non-policy fields changed; validation below refuses any
                // unresolved policy delta before this path is reached.
                policy = Some(committed.clone());
            }
        }
        if let Some(policy) = &policy
            && first_save
        {
            assign_flow_agent(&mut graph, policy);
            // The agent fields live in `graph` (the working_graph handed to the
            // write closure). `self.graph` is only replaced in `finish_save`
            // once the write lands and the working copy was left unchanged.
        }
        // Every blocking finding, not merely the first refusal the engine
        // stops at: the same collection the inspector shows live is the error
        // band Save writes. The authoritative engine checks stay too, so a
        // future rule with no diagnostic still refuses rather than writes.
        let active_policy = policy
            .as_ref()
            .or_else(|| self.isolation.as_ref().map(|info| &info.policy));
        let resolved = first_save || sync_active;
        let mut findings = validate::issues_with_policy(&graph, active_policy, resolved);
        for issue in self.extra_graph_findings(&graph) {
            if !findings.contains(&issue) {
                findings.push(issue);
            }
        }
        let blocking = validate::blockers(&findings);
        let authoritative = graph
            .validate()
            .and_then(|()| graph.validate_no_placeholders())
            .err()
            .map(|error| error.to_string());
        if !blocking.is_empty() || authoritative.is_some() {
            let mut lines: Vec<String> = blocking.iter().map(|finding| finding.line()).collect();
            if lines.is_empty()
                && let Some(error) = authoritative
            {
                lines.push(error);
            }
            self.error = Some(lines.join("\n"));
            cx.notify();
            return;
        }
        self.saving.insert(path.clone());
        cx.notify();
        self.status = None;
        self.isolation_notice = None;
        self.isolation_error = None;
        let saved_from = base_before;
        let saved_path = path.clone();
        let flow = self.flow.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    match (policy, flow, root) {
                        (Some(policy), Some(flow), Some(root)) => {
                            let saved = save_policy_and_flow(&root, &flow, &graph, &policy)?;
                            let outcome = isolation_install::install(&saved.policy, &root);
                            Ok((saved.workflow, outcome.warning))
                        }
                        _ => match repair_original {
                            Some(original) => save_repaired_workflow(&graph, &path, &original)
                                .map(|saved| (saved, None)),
                            None => graph.save(&path).map(|saved| (saved, None)),
                        },
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.finish_save(&saved_path, &saved_from, result, cx);
            });
        })
        .detach();
    }

    /// Take a save's result, whether from the ordinary Save or from **Add
    /// isolation**. A late result for a file the screen left is ignored; a
    /// failure keeps the working graph and shows the error.
    fn finish_save(
        &mut self,
        saved_path: &std::path::Path,
        saved_from: &Workflow,
        result: warp_flow_core::Result<(Workflow, Option<String>)>,
        cx: &mut Context<Self>,
    ) {
        self.saving.remove(saved_path);
        match result {
            Ok((saved, warning)) => {
                if self.path().as_ref() != Some(&saved_path.to_path_buf()) {
                    // The person moved to another repository/run while the
                    // write was in flight; this result belongs to the file
                    // they left, not to the screen now showing.
                    return;
                }
                let appended = self
                    .revisions
                    .last()
                    .is_none_or(|last| last.number != saved.revision);
                if appended {
                    self.revisions.push(Revision {
                        number: saved.revision,
                        steps: saved.steps.len(),
                        who: "you",
                        at: time_of_day(),
                        graph: saved.clone(),
                    });
                }
                let was_repair = self.broken_repair.take().is_some();
                self.diff_revision = None;
                // Draft field issues that exist now were typed while the write
                // ran (save refuses to start with any present), so never wipe
                // them out from under their input on success.
                // A run reads the graph it pinned when it started, so a save
                // reaches the runs started after it and never the one already
                // driving. The second sentence is the other fact a person
                // saving at a desk needs: the queue refuses a dirty checkout
                // at the merge.
                self.status = Some(if appended {
                    format!(
                        "Saved — revision {}{}. A run that is already driving keeps the copy it \
                         pinned; this revision reaches the next run. Commit the file before a run \
                         reaches its merge: the queue refuses a dirty checkout.",
                        saved.revision,
                        if was_repair { " (repaired)" } else { "" }
                    )
                } else {
                    format!(
                        "Saved — revision {} (nothing changed). A run that is already driving                          keeps the copy it pinned; this revision reaches the next run. Commit the                          file before a run reaches its merge: the queue refuses a dirty checkout.",
                        saved.revision
                    )
                });
                self.save_warning = Some(self.save_warning_text());
                self.isolation_notice = warning;
                self.isolation_error = None;
                self.isolation_sync = None;
                self.loaded = Some(saved.clone());
                if self.graph.as_ref() == Some(saved_from) {
                    self.graph = Some(saved);
                }
                self.refresh_dirty();
                self.error = None;
                self.reload_isolation();
                cx.notify();
            }
            Err(error) => {
                if self.path().as_ref() != Some(&saved_path.to_path_buf()) {
                    return;
                }
                self.error = Some(error.to_string());
                cx.notify();
            }
        }
    }

    /// **Add isolation**: give an existing flow the auto-proposed agent, save
    /// the flow and its policy together, and install the agent on this
    /// machine. Unsaved edits are not swept into the isolation write.
    fn add_isolation(&mut self, cx: &mut Context<Self>) {
        self.isolation_error = None;
        self.isolation_notice = None;
        let Some(graph) = self.graph.clone() else {
            return;
        };
        let Some(path) = self.path() else {
            return;
        };
        if self.saving.contains(&path) {
            return;
        }
        if self.dirty || self.has_field_draft() {
            self.isolation_error = Some("Save your changes before adding isolation.".to_owned());
            cx.notify();
            return;
        }
        let (Some(root), Some(flow)) = (
            self.repo_root.clone().or_else(|| self.repo.clone()),
            self.flow.clone(),
        ) else {
            return;
        };
        let Some(policy) = propose_policy(&root, &graph) else {
            self.isolation_error =
                Some("This flow has no harness step to give an agent.".to_owned());
            cx.notify();
            return;
        };
        let base_before = graph.clone();
        let mut working_graph = graph;
        assign_flow_agent(&mut working_graph, &policy);
        self.error = working_graph
            .validate()
            .err()
            .map(|error| error.to_string());
        if let Err(error) = policy.validate(&working_graph, &working_graph.name) {
            self.error = Some(format!("the flow and its agent policy disagree: {error}"));
        }
        if self.error.is_some() {
            cx.notify();
            return;
        }
        // Write the agent-assigned `working_graph` without mutating the
        // editor's graph or dirty flag up front; `finish_save` adopts `saved`
        // only when the working copy was not edited while saving.
        self.saving.insert(path.clone());
        self.status = None;
        self.error = None;
        let saved_path = path.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let saved = save_policy_and_flow(&root, &flow, &working_graph, &policy)?;
                    let outcome = isolation_install::install(&saved.policy, &root);
                    Ok((saved.workflow, outcome.warning))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.finish_save(&saved_path, &base_before, result, cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// **Install**: approve and install the flow's agent on this machine, off
    /// the UI thread. A failure is a notice, never a reason to lose the flow.
    fn install_isolation(&mut self, cx: &mut Context<Self>) {
        self.isolation_error = None;
        let Some(info) = self.isolation.clone() else {
            return;
        };
        let Some(root) = self.repo_root.clone().or_else(|| self.repo.clone()) else {
            return;
        };
        let flow_path = self.path();
        self.isolation_notice = Some("Installing the flow's agent…".to_owned());
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { isolation_install::install(&info.policy, &root) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.reload_isolation();
                // Only report on the flow this install was started from: the
                // person may have opened another flow while it ran.
                if flow_path.is_some() && this.path().as_ref() == flow_path.as_ref() {
                    this.isolation_notice = match (outcome.installed, outcome.warning) {
                        (true, Some(warning)) => Some(warning),
                        (true, None) => {
                            Some("The flow's agent is installed on this machine.".to_owned())
                        }
                        (false, Some(warning)) => Some(warning),
                        (false, None) => {
                            Some("The flow's agent could not be installed.".to_owned())
                        }
                    };
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// **Decline**: remember that this machine will not install the flow's
    /// agent; it is not asked again, and an explicit Install still works.
    fn decline_isolation(&mut self, cx: &mut Context<Self>) {
        self.isolation_error = None;
        let Some(info) = self.isolation.clone() else {
            return;
        };
        let Some(root) = self.repo_root.clone().or_else(|| self.repo.clone()) else {
            return;
        };
        match isolation_install::decline(&info.policy, &root) {
            Ok(()) => {
                self.isolation_notice = Some(
                    "This machine will not install the flow's agent unless you install it                      explicitly."
                        .to_owned(),
                );
                self.reload_isolation();
            }
            Err(error) => self.isolation_error = Some(error),
        }
        cx.notify();
    }

    /// **Remove isolation**: clear the agent from the flow, delete its policy
    /// and remove the machine's definitions. Unsaved edits are not swept in.
    fn remove_isolation(&mut self, cx: &mut Context<Self>) {
        self.isolation_error = None;
        self.isolation_notice = None;
        if self.dirty || self.has_field_draft() {
            self.isolation_error = Some("Save your changes before removing isolation.".to_owned());
            cx.notify();
            return;
        }
        let Some(info) = self.isolation.clone() else {
            if self.isolation_problem.is_some() {
                self.remove_broken_isolation(cx);
            }
            return;
        };
        let Some(graph) = self.graph.clone() else {
            return;
        };
        let Some(path) = self.path() else {
            return;
        };
        if self.saving.contains(&path) {
            return;
        }
        let (Some(root), Some(flow)) = (
            self.repo_root.clone().or_else(|| self.repo.clone()),
            self.flow.clone(),
        ) else {
            return;
        };
        self.saving.insert(path.clone());
        let saved_path = path.clone();
        let agent = info.policy.agent.clone();
        cx.spawn(async move |this, cx| {
            let result: warp_flow_core::Result<(Workflow, Option<String>)> = cx
                .background_executor()
                .spawn(async move {
                    let removed = remove_policy_and_flow(&root, &flow, &graph, &agent)?;
                    let warning = isolation_install::uninstall(&info.policy).err();
                    Ok((removed, warning))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.saving.remove(&saved_path);
                match result {
                    Ok((removed, warning)) => {
                        if this.path().as_ref() != Some(&saved_path.to_path_buf()) {
                            return;
                        }
                        let appended = this
                            .revisions
                            .last()
                            .is_none_or(|last| last.number != removed.revision);
                        if appended {
                            this.revisions.push(Revision {
                                number: removed.revision,
                                steps: removed.steps.len(),
                                who: "you",
                                at: time_of_day(),
                                graph: removed.clone(),
                            });
                        }
                        this.status = Some(format!(
                            "Agent isolation removed — revision {}. The flow now runs as the harness's default agent.",
                            removed.revision
                        ));
                        this.loaded = Some(removed.clone());
                        this.graph = Some(removed);
                        this.dirty = false;
                        this.error = None;
                        this.isolation_notice = warning;
                        this.isolation_error = None;
                        this.isolation_sync = None;
                        this.reload_isolation();
                        cx.notify();
                    }
                    Err(error) => {
                        if this.path().as_ref() != Some(&saved_path.to_path_buf()) {
                            return;
                        }
                        this.isolation_error = Some(error.to_string());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Remove a broken agent policy whose discovery entry has no usable
    /// `Policy` in hand. Resolves the policy files from disk via
    /// `flow_policies` (every `entry.policy_problem` policy parses and names
    /// this flow), deletes them first, clears their agent from the flow, and
    /// restores the policy files if the flow write fails. Machine definitions
    /// are removed best effort afterwards.
    fn remove_broken_isolation(&mut self, cx: &mut Context<Self>) {
        let Some(graph) = self.graph.clone() else {
            return;
        };
        let Some(path) = self.path() else {
            return;
        };
        if self.saving.contains(&path) {
            return;
        }
        let (Some(root), Some(flow)) = (
            self.repo_root.clone().or_else(|| self.repo.clone()),
            self.flow.clone(),
        ) else {
            return;
        };
        let flow_id = match &flow {
            FlowRef::Legacy => self
                .loaded
                .as_ref()
                .map(|loaded| loaded.name.clone())
                .unwrap_or_else(|| graph.name.clone()),
            FlowRef::Named(id) => id.clone(),
        };
        let candidates = match flow_policies(&root, &flow_id) {
            Ok(candidates) => candidates,
            Err(error) => {
                self.isolation_error =
                    Some(format!("Could not read the flow's agent policies: {error}"));
                cx.notify();
                return;
            }
        };
        if candidates.is_empty() {
            self.reload_isolation();
            self.isolation_notice = Some(
                "The broken agent policy is no longer on disk; isolation status was refreshed."
                    .to_owned(),
            );
            cx.notify();
            return;
        }
        self.saving.insert(path.clone());
        self.isolation_error = None;
        self.isolation_notice = None;
        self.error = None;
        let saved_path = path.clone();
        let base_before = self.graph.clone();
        cx.spawn(async move |this, cx| {
            let result: Result<(Workflow, Option<String>), String> = cx
                .background_executor()
                .spawn(async move {
                    let mut backups: Vec<(PathBuf, Vec<u8>)> = Vec::new();
                    for (policy_path, _) in &candidates {
                        let bytes = std::fs::read(policy_path).map_err(|error| {
                            format!("could not read {}: {error}", policy_path.display())
                        })?;
                        backups.push((policy_path.clone(), bytes));
                    }
                    for (policy_path, _) in &backups {
                        if let Err(error) = std::fs::remove_file(policy_path) {
                            for (path, bytes) in &backups {
                                if !path.exists() {
                                    let _ = std::fs::write(path, bytes);
                                }
                            }
                            return Err(format!(
                                "could not remove {}: {error}",
                                policy_path.display()
                            ));
                        }
                    }
                    let mut next = graph.clone();
                    for (_, policy) in &candidates {
                        clear_flow_agent(&mut next, &policy.agent);
                    }
                    let saved = match next.save(&path) {
                        Ok(saved) => saved,
                        Err(error) => {
                            for (policy_path, bytes) in &backups {
                                let _ = std::fs::write(policy_path, bytes);
                            }
                            return Err(format!(
                                "the agent policy was restored because the flow could not be \
                                 saved: {error}"
                            ));
                        }
                    };
                    let mut warnings: Vec<String> = Vec::new();
                    let mut uninstalled: Vec<&str> = Vec::new();
                    for (_, policy) in &candidates {
                        let agent = policy.agent.as_str();
                        if is_valid_agent_id(agent) && !uninstalled.contains(&agent) {
                            uninstalled.push(agent);
                            if let Err(error) = isolation_install::uninstall_agent(agent) {
                                warnings.push(error);
                            }
                        }
                    }
                    let warning = if warnings.is_empty() {
                        None
                    } else {
                        Some(warnings.join("; "))
                    };
                    Ok((saved, warning))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.saving.remove(&saved_path);
                if this.path().as_ref() != Some(&saved_path.to_path_buf()) {
                    return;
                }
                match result {
                    Ok((removed, warning)) => {
                        let appended = this
                            .revisions
                            .last()
                            .is_none_or(|last| last.number != removed.revision);
                        if appended {
                            this.revisions.push(Revision {
                                number: removed.revision,
                                steps: removed.steps.len(),
                                who: "you",
                                at: time_of_day(),
                                graph: removed.clone(),
                            });
                        }
                        this.status = Some(if appended {
                            format!(
                                "Broken agent isolation removed — revision {}. The flow now runs \
                                 as the harness's default agent.",
                                removed.revision
                            )
                        } else {
                            "Broken agent isolation removed. The flow now runs as the harness's \
                             default agent."
                                .to_owned()
                        });
                        this.loaded = Some(removed.clone());
                        if this.graph.as_ref() == base_before.as_ref() {
                            this.graph = Some(removed);
                        }
                        this.refresh_dirty();
                        this.error = None;
                        this.isolation_notice = warning;
                        this.isolation_error = None;
                        this.isolation_sync = None;
                        this.reload_isolation();
                        cx.notify();
                    }
                    Err(error) => {
                        this.isolation_error = Some(error);
                        this.reload_isolation();
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Open the **Edit with Agent** isolation chat panel for this flow.
    fn open_isolation_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.isolation_chat_panel.is_some()
            || self.repo.is_none()
            || self.read_only
            || self.loaded.is_none()
        {
            return;
        }
        let root = self
            .repo_root
            .clone()
            .or_else(|| self.repo.clone())
            .unwrap_or_default();
        let can_edit = self.isolation.is_some()
            || self
                .graph
                .as_ref()
                .is_some_and(|graph| propose_policy(&root, graph).is_some());
        if !can_edit {
            return;
        }
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Tell the agent what to change"));
        cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            if matches!(
                event,
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false
                }
            ) {
                this.send_isolation_chat(cx);
            }
        })
        .detach();
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.isolation_chat_panel = Some(IsolationChatState {
            input,
            messages: Vec::new(),
            history: Vec::new(),
            pending: None,
            summary: None,
            busy: false,
            error: None,
            cancel: Arc::new(DraftCancel::new()),
            operation: 0,
            clear_input: false,
        });
        cx.notify();
    }

    /// Close the chat panel and cancel a session it started.
    fn close_isolation_chat_panel(&mut self, cx: &mut Context<Self>) {
        self.close_isolation_chat();
        cx.notify();
    }

    /// Send one request to the isolation chat. Unsaved graph edits are not
    /// swept into an isolation session or its apply.
    fn send_isolation_chat(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = self.isolation_chat_panel.as_ref() else {
            return;
        };
        if panel.busy {
            return;
        }
        let message = panel.input.read(cx).value().trim().to_owned();
        if message.is_empty() {
            if let Some(panel) = self.isolation_chat_panel.as_mut() {
                panel.error = Some("Describe the change you want the agent to make.".to_owned());
            }
            cx.notify();
            return;
        }
        if self.dirty || self.has_field_draft() {
            if let Some(panel) = self.isolation_chat_panel.as_mut() {
                panel.error =
                    Some("Save your changes before editing isolation with the agent.".to_owned());
            }
            cx.notify();
            return;
        }
        let Some(graph) = self.graph.clone() else {
            return;
        };
        let Some(flow) = self.flow.clone() else {
            return;
        };
        let Some(root) = self.repo_root.clone().or_else(|| self.repo.clone()) else {
            return;
        };
        if self.isolation_problem.is_some() {
            if let Some(panel) = self.isolation_chat_panel.as_mut() {
                panel.error = Some(
                    "Fix or remove the flow's broken agent policy before editing it with the \
                     agent."
                        .to_owned(),
                );
            }
            cx.notify();
            return;
        }
        let policy = self
            .isolation_chat_panel
            .as_ref()
            .and_then(|panel| panel.pending.clone())
            .or_else(|| self.isolation.as_ref().map(|info| info.policy.clone()))
            .or_else(|| propose_policy(&root, &graph));
        let Some(policy) = policy else {
            if let Some(panel) = self.isolation_chat_panel.as_mut() {
                panel.error = Some("This flow has no harness step to give an agent.".to_owned());
            }
            cx.notify();
            return;
        };
        let flow_id = match flow {
            FlowRef::Legacy => graph.name.clone(),
            FlowRef::Named(id) => id,
        };
        let history = self
            .isolation_chat_panel
            .as_ref()
            .map(|panel| panel.history.clone())
            .unwrap_or_default();
        let request = ChatRequest {
            repo_root: root,
            flow: flow_id,
            workflow: graph,
            policy,
            message: message.clone(),
            history,
        };
        let cancel = Arc::new(DraftCancel::new());
        let chat = self.isolation_chat.clone();
        let operation = {
            let Some(panel) = self.isolation_chat_panel.as_mut() else {
                return;
            };
            panel.busy = true;
            panel.error = None;
            panel.operation = panel.operation.wrapping_add(1);
            panel.cancel = cancel.clone();
            panel.clear_input = true;
            panel.messages.push(format!("You: {message}"));
            panel.operation
        };
        cx.spawn(async move |this, cx| {
            let reply = cx
                .background_executor()
                .spawn(async move { chat(&request, &cancel) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.finish_isolation_chat(operation, message, reply, cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// Take one isolation chat reply. A late reply from a cancelled or
    /// superseded operation is ignored.
    fn finish_isolation_chat(
        &mut self,
        operation: u64,
        message: String,
        reply: Result<ChatReply, String>,
        cx: &mut Context<Self>,
    ) {
        let base = self
            .isolation_chat_panel
            .as_ref()
            .and_then(|panel| panel.pending.clone())
            .or_else(|| self.isolation.as_ref().map(|info| info.policy.clone()));
        let Some(panel) = self.isolation_chat_panel.as_mut() else {
            return;
        };
        if panel.operation != operation || !panel.busy {
            return;
        }
        panel.busy = false;
        match reply {
            Ok(reply) => {
                let summary = base.as_ref().map_or_else(
                    || "Proposed a new policy.".to_owned(),
                    |base| policy_change_summary(base, &reply.policy),
                );
                panel.history.push(message);
                panel.pending = Some(reply.policy.clone());
                panel.summary = Some(summary.clone());
                panel.messages.push(format!("Agent: {summary}"));
                panel.error = None;
            }
            Err(error) => {
                panel.error = Some(error.clone());
                panel.messages.push(format!("Agent: {error}"));
            }
        }
        cx.notify();
    }

    /// **Cancel** the running isolation session; the panel stays open for
    /// another request.
    fn cancel_isolation_chat(&mut self, cx: &mut Context<Self>) {
        if let Some(panel) = self.isolation_chat_panel.as_mut()
            && panel.busy
        {
            panel.cancel.cancel();
            panel.error = None;
            panel
                .messages
                .push("Cancelling the agent session…".to_owned());
        }
        cx.notify();
    }

    /// **Apply to flow**: save the pending proposal with the flow (one revision
    /// for both) and install the agent on this machine.
    fn apply_isolation_proposal(&mut self, cx: &mut Context<Self>) {
        if self
            .isolation_chat_panel
            .as_ref()
            .is_none_or(|panel| panel.busy)
        {
            return;
        }
        let Some(policy) = self
            .isolation_chat_panel
            .as_ref()
            .and_then(|panel| panel.pending.clone())
        else {
            return;
        };
        if self.dirty || self.has_field_draft() {
            if let Some(panel) = self.isolation_chat_panel.as_mut() {
                panel.error =
                    Some("Save your changes before applying an isolation proposal.".to_owned());
            }
            cx.notify();
            return;
        }
        let Some(graph) = self.graph.clone() else {
            return;
        };
        let Some(flow) = self.flow.clone() else {
            return;
        };
        let Some(path) = self.path() else {
            return;
        };
        let Some(root) = self.repo_root.clone().or_else(|| self.repo.clone()) else {
            return;
        };
        if self.saving.contains(&path) {
            return;
        }
        let flow_id = match &flow {
            FlowRef::Legacy => graph.name.clone(),
            FlowRef::Named(id) => id.clone(),
        };
        let current_agent = self
            .isolation
            .as_ref()
            .map(|info| info.policy.agent.clone());
        let adjusted = chat::workflow_for_policy(&graph, current_agent.as_deref(), &policy);
        let mut problem = adjusted.validate().err().map(|error| error.to_string());
        if let Err(error) = policy.validate(&adjusted, &flow_id) {
            problem = Some(format!("the flow and its agent policy disagree: {error}"));
        }
        if let Some(problem) = problem {
            if let Some(panel) = self.isolation_chat_panel.as_mut() {
                panel.error = Some(problem);
            }
            cx.notify();
            return;
        }
        self.saving.insert(path.clone());
        self.status = None;
        self.error = None;
        self.isolation_notice = None;
        self.isolation_error = None;
        // Keep `self.graph` untouched until the write succeeds; `finish_save`
        // adopts the saved graph only if `self.graph` still matches `graph`.
        let saved_from = graph.clone();
        let saved_path = path.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let saved = save_policy_and_flow(&root, &flow, &adjusted, &policy)?;
                    let outcome = isolation_install::install(&saved.policy, &root);
                    Ok((saved.workflow, outcome.warning))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.finish_save(&saved_path, &saved_from, result, cx);
            });
        })
        .detach();
        cx.notify();
    }

    // ---- live validation, pin context, revisions, repair, graph settings ----

    /// The findings the inspector and the Save guard show right now.
    ///
    /// The engine's collected diagnostics own the rules; the flow's committed
    /// policy is checked beside them because it lives in another file. Draft
    /// input the graph cannot hold yet, a graph with no enabled step and skills
    /// this build does not ship are appended so Save never silently falls back
    /// to the unset default or disagrees with Start's preflight.
    fn validation_issues(&self) -> Vec<Issue> {
        let Some(graph) = &self.graph else {
            return self.field_issues.clone();
        };
        let mut issues = match &self.isolation {
            Some(info) if self.isolation_sync_active() => {
                match sync_policy_to_flow(&info.policy, graph) {
                    Ok((synced_graph, synced_policy)) => {
                        validate::issues_with_policy(&synced_graph, Some(&synced_policy), true)
                    }
                    Err(_) => validate::issues_with_policy(graph, Some(&info.policy), false),
                }
            }
            Some(info) => validate::issues_with_policy(graph, Some(&info.policy), false),
            None => validate::issues(graph, None),
        };
        for issue in self.extra_graph_findings(graph) {
            if !issues.contains(&issue) {
                issues.push(issue);
            }
        }
        issues.sort_by_key(|issue| !issue.blocking);
        issues
    }

    /// Findings beyond `validate::issues_with_policy`: invalid draft text held
    /// in inputs, a non-empty graph with every step disabled, and enabled
    /// steps naming a skill this build does not ship. Shared by
    /// `validation_issues()` and `save()` so panel and Save cannot drift.
    fn extra_graph_findings(&self, graph: &Workflow) -> Vec<Issue> {
        let mut extra = self.field_issues.clone();
        if !graph.steps.is_empty() && !graph.has_enabled_step() {
            extra.push(Issue {
                step: None,
                field: Some("steps"),
                code: "no-enabled-step",
                blocking: false,
                message: "Flow has no enabled step; enable at least one step before starting a run"
                    .to_owned(),
                hint: "switch on at least one step before Start run or Create run (saving the draft is allowed)"
                    .to_owned(),
            });
        }
        for (step_id, skill_name) in warp_flow_core::prepare::missing_skills(graph) {
            extra.push(Issue {
                step: Some(step_id.clone()),
                field: Some("skill"),
                code: "skill-missing",
                blocking: true,
                message: format!(
                    "step `{step_id}` names the skill `{skill_name}`, which this build does not \
                     ship"
                ),
                hint: format!(
                    "choose a skill shipped by this build ({}) or clear the Skill field",
                    warp_flow_core::skill::shipped()
                ),
            });
        }
        extra
    }

    /// The flow-scoped editor opened from a run's **Template** hand-off: keep
    /// the run's pinned revision in view while the repository flow is edited.
    /// The pinned copy itself is never written.
    pub(crate) fn set_template_pin(&mut self, pin: Option<TemplatePin>, cx: &mut Context<Self>) {
        if self.template_pin != pin {
            self.template_pin = pin;
            cx.notify();
        }
    }

    /// The pinned-run banner, when the repository flow no longer matches what
    /// the run pinned. Returns the title, the execution-affecting diff lines
    /// and the metadata-only lines.
    fn pin_banner(&self) -> Option<(String, Vec<String>, Vec<String>)> {
        let pin = self.template_pin.as_ref()?;
        let graph = self.loaded.as_ref().or(self.graph.as_ref());
        let repo_rev = graph.map(|graph| graph.revision);
        let pinned_rev = pin
            .pinned_revision
            .or_else(|| pin.pinned.as_ref().map(|graph| graph.revision));
        let run_name = pin
            .run_flow_name
            .clone()
            .or_else(|| {
                pin.run_workflow
                    .rsplit_once('@')
                    .map(|(name, _)| name.trim().to_owned())
            })
            .filter(|name| !name.is_empty() && name != "—");
        let shown = self
            .flow_identity()
            .or_else(|| pin.shown_identity.clone())
            .unwrap_or_else(|| "the repository default".to_owned());

        let diff = match (&pin.pinned, graph) {
            (Some(pinned), Some(current)) => Some(diff_workflows(pinned, current)),
            _ => None,
        };
        let dirty_content = diff.as_ref().is_some_and(WorkflowDiff::affects_execution)
            || diff.as_ref().is_some_and(|diff| !diff.metadata.is_empty());
        if pin.matched_flow && pinned_rev == repo_rev && !dirty_content && pin.pinned_note.is_none()
        {
            return None;
        }

        let rev_text = |revision: Option<u32>| {
            revision.map_or_else(
                || "an unknown revision".to_owned(),
                |rev| format!("rev {rev}"),
            )
        };
        let repo_text = repo_rev.map_or_else(
            || "the repository flow is not readable".to_owned(),
            |rev| format!("repository flow now rev {rev}"),
        );
        let title = if !pin.matched_flow {
            let target = run_name.as_deref().unwrap_or("its recorded flow");
            format!(
                "this run pinned flow `{target}` ({}), which is no longer in the repository · \
                 showing repository flow `{shown}` ({})",
                rev_text(pinned_rev),
                repo_rev.map_or_else(|| "unreadable".to_owned(), |rev| format!("rev {rev}"))
            )
        } else if pinned_rev != repo_rev {
            format!("this run pinned {} · {}", rev_text(pinned_rev), repo_text)
        } else if let Some(note) = &pin.pinned_note {
            format!(
                "this run pinned {} · its pinned copy is unavailable ({note}) · {}",
                rev_text(pinned_rev),
                repo_text
            )
        } else {
            format!(
                "this run pinned {} at the same revision as the repository flow, but the graph \
                 differs",
                rev_text(pinned_rev)
            )
        };
        let (execution, metadata) = diff
            .map(|diff| (diff.execution, diff.metadata))
            .unwrap_or_default();
        Some((title, execution, metadata))
    }

    /// The revision row being compared with the working copy, and the diff.
    fn revision_diff(&self) -> Option<(u32, WorkflowDiff)> {
        let index = self.diff_revision?;
        let revision = self.revisions.get(index)?;
        let working = self.graph.as_ref()?;
        Some((revision.number, diff_workflows(&revision.graph, working)))
    }

    fn toggle_revision_diff(&mut self, index: usize, cx: &mut Context<Self>) {
        self.diff_revision = (self.diff_revision != Some(index)).then_some(index);
        cx.notify();
    }

    /// Restore an earlier saved revision into the working copy as unsaved
    /// work. The revision number becomes the file's current revision so the
    /// next Save appends the next revision; history is never rewritten.
    fn restore_revision(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(snapshot) = self
            .revisions
            .get(index)
            .map(|revision| (revision.number, revision.graph.clone()))
        else {
            return;
        };
        let (number, mut restored) = snapshot;
        self.record_undo();
        self.isolation_sync = None;
        if let Some(loaded) = &self.loaded {
            restored.revision = loaded.revision;
        }
        let changed = match &self.loaded {
            Some(saved) => &restored != saved,
            None => self.graph.as_ref() != Some(&restored),
        };
        self.graph = Some(restored);
        self.selected = self.selected.min(
            self.graph
                .as_ref()
                .map_or(0, |graph| graph.steps.len().saturating_sub(1)),
        );
        self.fields = None;
        self.graph_fields = None;
        self.field_issues.clear();
        self.focused_edge = None;
        self.diff_revision = None;
        self.refresh_dirty();
        self.notice = Some(if changed {
            format!(
                "Restored revision {number} into the editor as unsaved changes; Save appends \
                 the next revision."
            )
        } else {
            format!("The editor already matches revision {number}.")
        });
        self.error = None;
        self.status = None;
        self.save_warning = None;
        self.reload_isolation();
        cx.notify();
    }

    /// The textarea for the raw repair editor, created on first render (the
    /// screen can be opened without a window).
    fn ensure_repair_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<TextareaState>> {
        let repair = self.repair.as_mut()?;
        if let Some(input) = &repair.input {
            return Some(input.clone());
        }
        let text = repair.text.clone();
        let input = cx.new(|cx| TextareaState::new(window, cx).rows(16).default_value(text));
        let watched = input.clone();
        let on_change = watched.clone();
        cx.subscribe(&on_change, move |this, _, event: &InputEvent, cx| {
            if !matches!(event, InputEvent::Change) {
                return;
            }
            let text = watched.read(cx).value().to_string();
            let Some(repair) = this.repair.as_mut() else {
                return;
            };
            repair.text = text;
            repair.refresh();
            let live = repair.live_error.clone();
            let summary = repair.live_summary.clone();
            this.error = live
                .as_ref()
                .map(|error| format!("{error}\nThe file was not changed."));
            if live.is_none() {
                this.notice = summary;
            }
            cx.notify();
        })
        .detach();
        if let Some(repair) = self.repair.as_mut() {
            repair.input = Some(input.clone());
        }
        Some(input)
    }

    /// **Parse & continue** in the raw repair editor: parse only, never write.
    /// A graph that parses opens in the normal editor as unsaved work over the
    /// broken file; an error keeps the raw text and points at its line.
    fn parse_repair(&mut self, cx: &mut Context<Self>) {
        let Some(repair) = self.repair.as_ref() else {
            return;
        };
        let text = repair.text.clone();
        let original = repair.original.clone();
        let initial_error = repair.error.clone().unwrap_or_default();
        match Workflow::parse(&text) {
            Ok(graph) => {
                let steps = graph.steps.len();
                self.repair = None;
                self.broken_repair = Some(BrokenRepair {
                    original,
                    initial_error,
                });
                self.graph = Some(graph.clone());
                self.loaded = None;
                self.selected = 0;
                self.fields = None;
                self.graph_fields = None;
                self.field_issues.clear();
                self.focused_edge = None;
                self.undo_stack.clear();
                self.diff_revision = None;
                self.revisions = vec![Revision {
                    number: graph.revision,
                    steps,
                    who: "the repaired file",
                    at: "—".to_owned(),
                    graph,
                }];
                self.refresh_dirty();
                self.notice = Some(format!(
                    "The repaired TOML parses ({steps} steps). Review the graph, then Save to \
                     write it over the broken file."
                ));
                self.error = None;
                self.status = None;
                self.save_warning = None;
                self.reload_isolation();
                cx.notify();
            }
            Err(error) => {
                let error = error.to_string();
                if let Some(repair) = self.repair.as_mut() {
                    repair.live_error = Some(error.clone());
                    repair.live_summary = None;
                }
                self.error = Some(format!("{error}\nThe file was not changed."));
                cx.notify();
            }
        }
    }

    /// Reload the raw file for a broken graph. If an external fix made it
    /// parse, the normal editor opens it; otherwise the textarea follows the
    /// file's current bytes.
    fn reload_repair(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.path() else {
            return;
        };
        match Workflow::read(&path) {
            Ok(_) => {
                self.repair = None;
                self.load_template(cx);
                self.reload_isolation();
            }
            Err(error) => {
                let error = error.to_string();
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                if let Some(repair) = self.repair.as_mut() {
                    repair.input = None;
                    repair.original = text.clone();
                    repair.text = text;
                    repair.error = Some(error.clone());
                    repair.live_error = Some(error.clone());
                    repair.live_summary = None;
                }
                self.error = Some(format!(
                    "{error}\nThe file is left alone until it parses: repair the TOML below, \
                     or fix it outside Warp Flow and reload."
                ));
                self.notice = Some("Reloaded the file's current raw text.".to_owned());
                cx.notify();
            }
        }
    }

    /// The graph-level inputs: `[env]` rows and `repo_map` fields. Built once
    /// per working graph and rebuilt whenever the graph is replaced.
    fn ensure_graph_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.graph_fields.is_some() {
            return;
        }
        let Some(graph) = self.graph.clone() else {
            return;
        };
        let make =
            |window: &mut Window, cx: &mut Context<Self>, text: String, hint: &'static str| {
                cx.new(|cx| {
                    InputState::new(window, cx)
                        .default_value(text)
                        .placeholder(hint)
                })
            };
        let repo_map_cmd = make(
            window,
            cx,
            graph.repo_map_cmd.clone().unwrap_or_default(),
            "the repository's own symbol-map command; empty unset",
        );
        let repo_map_command = make(
            window,
            cx,
            graph.repo_map.command.clone().unwrap_or_default(),
            "the [repo_map] command; empty unset",
        );
        let repo_map_max_bytes = make(
            window,
            cx,
            graph
                .repo_map
                .max_bytes
                .map(|value| value.to_string())
                .unwrap_or_default(),
            "bytes the injected map may take; empty is 16384",
        );
        let repo_map_timeout = make(
            window,
            cx,
            graph
                .repo_map
                .timeout_secs
                .map(|value| value.to_string())
                .unwrap_or_default(),
            "seconds a map command may run; empty is 60",
        );
        let mut env_rows = Vec::new();
        for (key, value) in &graph.env {
            let key_input = make(window, cx, key.clone(), "variable name");
            let value_input = make(window, cx, value.clone(), "value");
            let watched_key = key_input.clone();
            cx.subscribe(&watched_key, move |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.env_row_changed(cx);
                }
            })
            .detach();
            let watched_value = value_input.clone();
            cx.subscribe(&watched_value, move |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.env_row_changed(cx);
                }
            })
            .detach();
            env_rows.push(EnvRow {
                key: key_input,
                value: value_input,
            });
        }
        let watched = repo_map_cmd.clone();
        let on_change = watched.clone();
        cx.subscribe(&on_change, move |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let text = watched.read(cx).value().trim().to_owned();
                this.set_repo_map_textfield(RepoMapField::Cmd, text, cx);
            }
        })
        .detach();
        let watched = repo_map_command.clone();
        let on_change = watched.clone();
        cx.subscribe(&on_change, move |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let text = watched.read(cx).value().trim().to_owned();
                this.set_repo_map_textfield(RepoMapField::Command, text, cx);
            }
        })
        .detach();
        let watched = repo_map_max_bytes.clone();
        let on_change = watched.clone();
        cx.subscribe(&on_change, move |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let text = watched.read(cx).value().trim().to_owned();
                this.set_repo_map_number(RepoMapNumber::MaxBytes, text, cx);
            }
        })
        .detach();
        let watched = repo_map_timeout.clone();
        let on_change = watched.clone();
        cx.subscribe(&on_change, move |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let text = watched.read(cx).value().trim().to_owned();
                this.set_repo_map_number(RepoMapNumber::Timeout, text, cx);
            }
        })
        .detach();
        self.graph_fields = Some(GraphFields {
            env_rows,
            repo_map_cmd,
            repo_map_command,
            repo_map_max_bytes,
            repo_map_timeout,
        });
    }

    /// One environment row's key or value changed: rebuild `[env]` from every
    /// row so adding, renaming and removing keys all stay in one map.
    fn env_row_changed(&mut self, cx: &mut Context<Self>) {
        let Some(fields) = self.graph_fields.as_ref() else {
            return;
        };
        let rows = fields.env_rows.clone();
        let mut env: BTreeMap<String, String> = BTreeMap::new();
        for row in rows {
            let key = row.key.read(cx).value().to_string();
            let value = row.value.read(cx).value().to_string();
            env.insert(key, value);
        }
        if self.graph.as_ref().is_some_and(|graph| graph.env == env) {
            return;
        }
        self.record_undo();
        if let Some(graph) = self.graph.as_mut() {
            graph.env = env;
        }
        self.refresh_dirty();
        self.notice = None;
        self.save_warning = None;
        self.status = None;
        self.error = None;
        cx.notify();
    }

    /// **Add variable**: one empty `[env]` row. An existing empty name is
    /// finished or removed first so two rows cannot collapse into one key.
    fn add_env_row(&mut self, cx: &mut Context<Self>) {
        let Some(graph) = self.graph.as_ref() else {
            return;
        };
        if graph.env.contains_key("") {
            self.error = Some(
                "Finish or remove the empty environment variable before adding another.".to_owned(),
            );
            cx.notify();
            return;
        }
        self.record_undo();
        if let Some(graph) = self.graph.as_mut() {
            graph.env.insert(String::new(), String::new());
        }
        self.graph_fields = None;
        self.field_issues.clear();
        self.dirty = true;
        self.notice = None;
        self.save_warning = None;
        self.status = None;
        self.error = None;
        cx.notify();
    }

    /// Remove the `[env]` row whose key is `key` (the row's remove chip passes
    /// the key the map is keyed by).
    fn remove_env_row(&mut self, key: String, cx: &mut Context<Self>) {
        let Some(graph) = self.graph.as_ref() else {
            return;
        };
        if !graph.env.contains_key(&key) {
            return;
        }
        self.record_undo();
        if let Some(graph) = self.graph.as_mut() {
            graph.env.remove(&key);
        }
        self.graph_fields = None;
        self.field_issues.clear();
        self.dirty = true;
        self.notice = None;
        self.save_warning = None;
        self.status = None;
        self.error = None;
        cx.notify();
    }

    /// A repo-map text field changed (`repo_map_cmd` or `[repo_map] command`).
    fn set_repo_map_textfield(
        &mut self,
        which: RepoMapField,
        text: String,
        cx: &mut Context<Self>,
    ) {
        let value = (!text.is_empty()).then_some(text);
        let already_same = self.graph.as_ref().is_some_and(|graph| match which {
            RepoMapField::Cmd => graph.repo_map_cmd == value,
            RepoMapField::Command => graph.repo_map.command == value,
        });
        if already_same {
            return;
        }
        self.record_undo();
        if let Some(graph) = self.graph.as_mut() {
            match which {
                RepoMapField::Cmd => graph.repo_map_cmd = value,
                RepoMapField::Command => graph.repo_map.command = value,
            }
        }
        self.refresh_dirty();
        self.notice = None;
        self.save_warning = None;
        self.status = None;
        self.error = None;
        cx.notify();
    }

    /// A repo-map numeric field changed. Invalid text stays in the field with
    /// a blocking finding; the graph keeps its previous value until the text
    /// parses or is cleared, so Save never silently drops the number.
    fn set_repo_map_number(&mut self, which: RepoMapNumber, text: String, cx: &mut Context<Self>) {
        let (code, field, label) = match which {
            RepoMapNumber::MaxBytes => ("repo-map-max-bytes-draft", "repo_map", "max_bytes"),
            RepoMapNumber::Timeout => ("repo-map-timeout-draft", "repo_map", "timeout_secs"),
        };
        // Empty text is the schema's default (field omitted); otherwise the
        // whole number is the new value, or the draft is made a blocking
        // finding without touching the graph.
        let new_value: Option<Option<u64>> = if text.is_empty() {
            Some(None)
        } else {
            let parsed = text.parse::<u64>().ok().and_then(|value| match which {
                RepoMapNumber::MaxBytes => usize::try_from(value).ok().map(|_| value),
                RepoMapNumber::Timeout => Some(value),
            });
            parsed.map(Some)
        };
        if new_value.is_none() {
            let message = format!("repo_map.{label} `{text}` is not a whole number");
            let issue = Issue {
                step: None,
                field: Some(field),
                code,
                blocking: true,
                message,
                hint: "enter a positive whole number, or leave the field empty for the default"
                    .to_owned(),
            };
            self.field_issues.retain(|existing| existing.code != code);
            self.field_issues.push(issue);
            self.error = None;
            self.notice = None;
            cx.notify();
            return;
        }
        self.field_issues.retain(|existing| existing.code != code);
        let Some(new_value) = new_value else {
            return;
        };
        let already_same = self.graph.as_ref().is_some_and(|graph| match which {
            RepoMapNumber::MaxBytes => {
                graph.repo_map.max_bytes == new_value.and_then(|value| usize::try_from(value).ok())
            }
            RepoMapNumber::Timeout => graph.repo_map.timeout_secs == new_value,
        });
        if already_same {
            self.refresh_dirty();
            if !self.has_field_draft() {
                self.error = None;
            }
            cx.notify();
            return;
        }
        self.record_undo();
        if let Some(graph) = self.graph.as_mut() {
            match which {
                RepoMapNumber::MaxBytes => {
                    graph.repo_map.max_bytes =
                        new_value.and_then(|value| usize::try_from(value).ok());
                }
                RepoMapNumber::Timeout => graph.repo_map.timeout_secs = new_value,
            }
        }
        self.refresh_dirty();
        self.notice = None;
        self.save_warning = None;
        self.status = None;
        self.error = None;
        cx.notify();
    }

    /// Set `repo_map.enabled` (`None` restores the schema default).
    fn set_repo_map_enabled(&mut self, value: Option<bool>, cx: &mut Context<Self>) {
        if self
            .graph
            .as_ref()
            .is_some_and(|graph| graph.repo_map.enabled == value)
        {
            return;
        }
        self.record_undo();
        if let Some(graph) = self.graph.as_mut() {
            graph.repo_map.enabled = value;
        }
        self.refresh_dirty();
        self.notice = None;
        self.save_warning = None;
        self.status = None;
        self.error = None;
        cx.notify();
    }

    /// Set `repo_map.mode` (`None` restores the schema default `auto`).
    fn set_repo_map_mode(&mut self, value: Option<RepoMapMode>, cx: &mut Context<Self>) {
        if self
            .graph
            .as_ref()
            .is_some_and(|graph| graph.repo_map.mode == value)
        {
            return;
        }
        self.record_undo();
        if let Some(graph) = self.graph.as_mut() {
            graph.repo_map.mode = value;
        }
        self.refresh_dirty();
        self.notice = None;
        self.save_warning = None;
        self.status = None;
        self.error = None;
        cx.notify();
    }

    /// Focus or unfocus one of the selected step's loop edges in the diagram.
    fn toggle_edge_focus(&mut self, index: usize, cx: &mut Context<Self>) {
        self.focused_edge = (self.focused_edge != Some(index)).then_some(index);
        cx.notify();
    }
}

impl Drop for WorkflowScreen {
    fn drop(&mut self) {
        if let Some(panel) = &self.isolation_chat_panel {
            panel.cancel.cancel();
        }
    }
}

/// What one step removal did to the graph, as the editor's notice states.
fn removal_notice(removed: &str, rewired: &[(String, Vec<String>)]) -> String {
    if rewired.is_empty() {
        return format!("Removed `{removed}`; no step named it in an explicit depends_on.");
    }
    let edges: Vec<String> = rewired
        .iter()
        .map(|(id, deps)| {
            if deps.is_empty() {
                format!("`{id}` waits for nothing (a root)")
            } else {
                let list = deps
                    .iter()
                    .map(|dep| format!("`{dep}`"))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("`{id}` now waits for {list}")
            }
        })
        .collect();
    format!(
        "Removed `{removed}`. Rewired dependents: {}.",
        edges.join("; ")
    )
}

/// A one-line account of what a proposed policy changes against its base.
fn policy_change_summary(base: &Policy, proposed: &Policy) -> String {
    let mut parts: Vec<String> = Vec::new();
    let capabilities = [
        ("web", base.capabilities.web, proposed.capabilities.web),
        (
            "subagents",
            base.capabilities.subagents,
            proposed.capabilities.subagents,
        ),
        (
            "workflow",
            base.capabilities.workflow,
            proposed.capabilities.workflow,
        ),
        (
            "plan_mode",
            base.capabilities.plan_mode,
            proposed.capabilities.plan_mode,
        ),
        (
            "plugins",
            base.capabilities.plugins,
            proposed.capabilities.plugins,
        ),
        (
            "present",
            base.capabilities.present,
            proposed.capabilities.present,
        ),
    ];
    for (name, before, after) in capabilities {
        if before != after {
            parts.push(format!("{name} → {}", if after { "on" } else { "off" }));
        }
    }
    if base.steps != proposed.steps {
        parts.push(format!("steps: {}", proposed.steps.join(", ")));
    }
    if base.skills != proposed.skills {
        parts.push(format!("skills: {}", skills_summary(&proposed.skills)));
    }
    if parts.is_empty() {
        "No policy change.".to_owned()
    } else {
        parts.join("; ")
    }
}

/// The words the isolation summary uses for an allowlist: `*` is every
/// installed skill, an empty list is none.
fn skills_summary(skills: &[String]) -> String {
    if skills.len() == 1 && skills[0] == "*" {
        "all installed".to_owned()
    } else if skills.is_empty() {
        "none".to_owned()
    } else {
        skills.join(", ")
    }
}

/// The inspector's field identity, so one subscription knows which one changed.
#[derive(Clone, Copy)]
enum Field {
    Id,
    Skill,
    Command,
    CommandWindows,
    Cwd,
    Timeout,
    Produces,
    OnConflict,
    OnGateFailed,
}

/// Which repo-map text field changed.
#[derive(Clone, Copy)]
enum RepoMapField {
    Cmd,
    Command,
}

/// Which repo-map numeric field changed.
#[derive(Clone, Copy)]
enum RepoMapNumber {
    MaxBytes,
    Timeout,
}

/// One declared graph link as the diagram-focus probe reads it: `(from, to,
/// trigger, drawn_as_loop, touches_selected_step, is_focused_edge)`.
#[doc(hidden)]
pub type DiagramLinkFocus = (String, String, Option<&'static str>, bool, bool, bool);

/// One live finding as the validation probe reads it: `(step, field, blocking,
/// message, fix hint)`.
#[doc(hidden)]
pub type ValidationFinding = (Option<String>, Option<&'static str>, bool, String, String);

impl WorkflowScreen {
    /// The working graph, for a probe that drives the editor without typing.
    #[doc(hidden)]
    pub fn graph_for_probe(&self) -> Option<&Workflow> {
        self.graph.as_ref()
    }

    /// Replace the working graph, as a probe's field edit would.
    #[doc(hidden)]
    pub fn set_graph_for_probe(&mut self, graph: Workflow, cx: &mut Context<Self>) {
        self.graph = Some(graph);
        self.isolation_sync = None;
        self.fields = None;
        self.graph_fields = None;
        self.field_issues.clear();
        self.focused_edge = None;
        self.error = None;
        self.dirty = true;
        self.selected = self.selected.min(
            self.graph
                .as_ref()
                .map(|graph| graph.steps.len().saturating_sub(1))
                .unwrap_or(0),
        );
        cx.notify();
    }

    /// Replace the in-memory catalog, as a live door read would. Probes use
    /// this because the catalog's agents are never written to settings.
    #[doc(hidden)]
    pub fn set_catalog_for_probe(
        &mut self,
        catalog: Vec<store::CatalogEntry>,
        cx: &mut Context<Self>,
    ) {
        self.catalog = catalog;
        cx.notify();
    }

    /// Save, as the toolbar's button does.
    #[doc(hidden)]
    pub fn save_for_probe(&mut self, cx: &mut Context<Self>) {
        self.save(cx);
    }

    /// The error line the screen shows, for a probe that checks a refusal.
    #[doc(hidden)]
    pub fn error_for_probe(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Add a step at `place`, as the head's three links do.
    #[doc(hidden)]
    pub fn add_step_for_probe(&mut self, place: &str, cx: &mut Context<Self>) {
        let place = match place {
            "front" => Place::Front,
            "end" => Place::End,
            _ => Place::After,
        };
        self.add_step(place, cx);
    }

    /// Select a step by index, as clicking its row does.
    #[doc(hidden)]
    pub fn select_for_probe(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.selected != index {
            self.field_issues
                .retain(|issue| issue.code != TIMEOUT_DRAFT_CODE);
        }
        self.selected = index;
        self.fields = None;
        self.focused_edge = None;
        cx.notify();
    }

    /// Toggle the selected step's `enabled`, as the switch does.
    #[doc(hidden)]
    pub fn toggle_enabled_for_probe(&mut self, cx: &mut Context<Self>) {
        let Some(enabled) = self.step().map(|step| step.enabled) else {
            return;
        };
        self.set_step_enabled(!enabled, cx);
    }

    /// The revisions the card lists, newest last, for a probe.
    #[doc(hidden)]
    pub fn revisions_for_probe(&self) -> Vec<(u32, usize, &'static str)> {
        self.revisions
            .iter()
            .map(|revision| (revision.number, revision.steps, revision.who))
            .collect()
    }

    /// One row's meta line, in the list's declaration order, for a probe that
    /// checks what a row says without selecting it.
    #[doc(hidden)]
    pub fn meta_for_probe(&self, index: usize) -> Option<String> {
        self.facts().get(index).map(|facts| facts.meta.clone())
    }

    /// Which catalog list is open, by its selector base, for a probe that
    /// checks the trigger without reading the frame.
    #[doc(hidden)]
    pub fn open_select_for_probe(&self) -> Option<&'static str> {
        self.open_select.map(CatalogField::id)
    }

    /// Which repository flow slot the editor is showing, for a probe that
    /// checks the flow-scoped identity.
    #[doc(hidden)]
    pub fn flow_for_probe(&self) -> Option<FlowRef> {
        self.flow.clone()
    }

    /// The flow's isolation state, for a probe: the agent id, whether this
    /// machine approved it, whether it was declined and whether the installed
    /// definitions match the policy.
    #[doc(hidden)]
    pub fn isolation_for_probe(&self) -> Option<(String, bool, bool, bool)> {
        self.isolation.as_ref().map(|info| {
            (
                info.policy.agent.clone(),
                info.approved,
                info.declined,
                info.current,
            )
        })
    }

    /// The committed policy the isolation section shows, for probes that check
    /// its agent, steps, skills and capabilities.
    #[doc(hidden)]
    pub fn isolation_policy_for_probe(&self) -> Option<Policy> {
        self.isolation.as_ref().map(|info| info.policy.clone())
    }

    /// The policy delta between the committed policy and the working graph.
    #[doc(hidden)]
    pub fn isolation_delta_for_probe(&self) -> Option<PolicyDelta> {
        self.isolation_delta()
    }

    /// Whether the person's explicit **Update policy to match flow** choice is
    /// active for the current graph.
    #[doc(hidden)]
    pub fn isolation_sync_active_for_probe(&self) -> bool {
        self.isolation_sync_active()
    }

    /// Replace the isolation chat turn with a probe fake.
    #[doc(hidden)]
    pub fn set_isolation_chat_for_probe(&mut self, chat: IsolationChat) {
        self.isolation_chat = chat;
    }

    /// Set the isolation chat input's text, as typing would.
    #[doc(hidden)]
    pub fn set_isolation_chat_input_for_probe(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(panel) = self.isolation_chat_panel.as_mut() {
            panel
                .input
                .update(cx, |state, cx| state.set_value(text.to_owned(), window, cx));
        }
    }

    /// The isolation chat panel state, for a probe: busy, error, pending
    /// policy and its summary; `None` when the panel is closed.
    #[doc(hidden)]
    pub fn isolation_chat_for_probe(&self) -> Option<IsolationChatProbe> {
        self.isolation_chat_panel
            .as_ref()
            .map(|panel| IsolationChatProbe {
                busy: panel.busy,
                error: panel.error.clone(),
                pending: panel.pending.clone(),
                summary: panel.summary.clone(),
            })
    }

    /// The exact file the editor reads and saves, resolved through the
    /// engine's flow rules, for a probe that checks the path.
    #[doc(hidden)]
    pub fn flow_path_for_probe(&self) -> Option<PathBuf> {
        self.path()
    }

    /// The flow identity the header names, for a probe that checks it.
    #[doc(hidden)]
    pub fn flow_identity_for_probe(&self) -> Option<String> {
        self.flow_identity()
    }

    /// The last save's clean-tree warning, for probes that check it names the
    /// blocked live runs.
    #[doc(hidden)]
    pub fn save_warning_for_probe(&self) -> Option<&str> {
        self.save_warning.as_deref()
    }

    /// The notice a step removal or discard set, for probes.
    #[doc(hidden)]
    pub fn notice_for_probe(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// The last save's status line, for probes that check a repaired save.
    #[doc(hidden)]
    pub fn status_for_probe(&self) -> Option<&str> {
        self.status.as_deref()
    }

    /// Seed the active-run labels a save warns about, as the window does.
    #[doc(hidden)]
    pub fn set_live_runs_for_probe(&mut self, runs: Vec<String>, cx: &mut Context<Self>) {
        self.set_live_runs(runs, cx);
    }

    /// Live findings as `(step, field, blocking, message, hint)`.
    #[doc(hidden)]
    pub fn validation_for_probe(&self) -> Vec<ValidationFinding> {
        self.validation_issues()
            .into_iter()
            .map(|issue| {
                (
                    issue.step,
                    issue.field,
                    issue.blocking,
                    issue.message,
                    issue.hint,
                )
            })
            .collect()
    }

    /// Seed the run's pinned context, as the window's Template hand-off does.
    #[doc(hidden)]
    pub fn set_template_pin_for_probe(&mut self, pin: Option<TemplatePin>, cx: &mut Context<Self>) {
        self.set_template_pin(pin, cx);
    }

    /// The pinned-run banner: title, execution-affecting diff lines and
    /// metadata-only diff lines.
    #[doc(hidden)]
    pub fn pin_banner_for_probe(&self) -> Option<(String, Vec<String>, Vec<String>)> {
        self.pin_banner()
    }

    /// The diff between revision `number` and the working copy.
    #[doc(hidden)]
    pub fn revision_diff_for_probe(&self, number: u32) -> Option<(Vec<String>, Vec<String>)> {
        let revision = self
            .revisions
            .iter()
            .find(|revision| revision.number == number)?;
        let working = self.graph.as_ref()?;
        let diff = diff_workflows(&revision.graph, working);
        Some((diff.execution, diff.metadata))
    }

    /// How many edits the Undo stack holds.
    #[doc(hidden)]
    pub fn undo_depth_for_probe(&self) -> usize {
        self.undo_stack.len()
    }

    /// Raw repair state: the textarea text, the current parse error and the
    /// parse summary when the text parses.
    #[doc(hidden)]
    pub fn repair_for_probe(&self) -> Option<(String, Option<String>, Option<String>)> {
        let repair = self.repair.as_ref()?;
        Some((
            repair.text.clone(),
            repair.live_error.clone(),
            repair.live_summary.clone(),
        ))
    }

    /// Replace the raw repair text, as typing into the textarea does.
    #[doc(hidden)]
    pub fn set_repair_text_for_probe(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(repair) = self.repair.as_mut() else {
            return;
        };
        repair.text = text.to_owned();
        repair.input = None;
        repair.refresh();
        let live = repair.live_error.clone();
        let summary = repair.live_summary.clone();
        self.error = live
            .as_ref()
            .map(|error| format!("{error}\nThe file was not changed."));
        if live.is_none() {
            self.notice = summary;
        }
        cx.notify();
    }

    /// Whether the editor holds a parsed repair waiting for Save.
    #[doc(hidden)]
    pub fn broken_repair_for_probe(&self) -> bool {
        self.broken_repair.is_some()
    }

    /// The declared graph links with their focus state: `(from, to, trigger,
    /// back, incident_to_selected, focused_edge)`.
    #[doc(hidden)]
    pub fn diagram_focus_for_probe(&self) -> Vec<DiagramLinkFocus> {
        let Some(graph) = self.graph.as_ref() else {
            return Vec::new();
        };
        let layout = crate::ui::graph::live_layout(graph);
        let selected = self.step().map(|step| step.id.as_str());
        let selected_edge = self.step().and_then(|step| {
            self.focused_edge
                .and_then(|index| step.edges.get(index))
                .map(|edge| (step.id.as_str(), edge.to.as_str(), edge.when))
        });
        layout
            .links
            .iter()
            .map(|link| {
                let from = layout
                    .nodes
                    .get(link.from)
                    .map(|node| node.id.clone())
                    .unwrap_or_default();
                let to = layout
                    .nodes
                    .get(link.to)
                    .map(|node| node.id.clone())
                    .unwrap_or_default();
                let incident = selected.is_some_and(|id| id == from || id == to);
                let focused = selected_edge.is_some_and(|(wanted_from, wanted_to, when)| {
                    wanted_from == from && wanted_to == to && link.trigger == Some(when)
                });
                (
                    from,
                    to,
                    link.trigger.map(|trigger| trigger.as_str()),
                    link.back,
                    incident,
                    focused,
                )
            })
            .collect()
    }
}
