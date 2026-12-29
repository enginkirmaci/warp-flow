//! The New run page: the Runs list stays beside it and a request, local files
//! and real repository documents become the issue folder the board scans.
//!
//! The issue folder is the protocol (ADR-0009), so creating a run is creating
//! `.scratch/<slug>/spec.md` plus every source under `attachments/`. The page
//! only decides what is shown and collects the real sources; the pure creation
//! layer in [`crate::run_create`] decides readiness, title, slug, the source
//! brief, attachment naming and the atomic write. A prompt alone or a source
//! alone is enough, and after a successful Create the page inserts no fake run:
//! the next scan reads the new folder and opens it in Triage.
//!
//! Sources live in the right column as tabs with a large preview. Repository
//! documents are discovered from the chosen repository's real `README.md` and
//! `docs/**/*.md` and opened with the family picker; local files keep the OS
//! picker, drag/drop and image paste. Preview classification and rendering live
//! in [`crate::ui::source_preview`].

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, FocusHandle, Focusable, FontWeight, KeyDownEvent, SharedString,
    WeakEntity, Window, div, px, relative,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use warp_flow_core::doctor::DoctorReport;
use warp_flow_core::graph::Workflow;
use warpui_kit_core::tooltip::tooltip_text;
use warpui_kit_core::{A11y as _, FontTokens, controls, field, fonts, icon, shell};
use warpui_kit_markdown::LiveEditorState;
use warpui_kit_picker::{
    FilteredPicker, OverlayAnchor, PanelChrome, PickerBody, PickerData, PickerIcons, PickerItem,
    PickerRow, PickerSpec, PickerTarget, Selection, TriggerScale,
};

use crate::run_create::{
    Attachment, FlowChoices, FlowOption, MAX_ATTACHMENT_BYTES, RunEffort, RunNaming, Source,
    create_issue_with_naming, flow_choices, ready, repository_documents, resolve_identity,
    scratch_folder, title_for_request_or_sources, unique_attachment_name,
};
use crate::run_effort::{self, EffortPlan, EffortRow, EffortUnavailable, NotListed};
use crate::store;
use crate::theme;
use crate::ui::plural;
use crate::ui::run_help::{self, ChecklistState};
use crate::ui::source_preview::{self, PreviewKind};
use crate::ui::window::{FlowApp, Section, repo_label};

/// The history overlay key while the New run page is the detail route.
pub(crate) const NEW_RUN_OVERLAY: &str = "new-run";

/// The honest empty state when the repository has no flow files at all: the
/// engine refuses a Start without a flow, so the page never offers an unpinned
/// run.
const NO_FLOW_MESSAGE: &str =
    "No flows in this repository. A run needs a flow to start; create one first.";

/// The step-id column of the Breakdown: wide enough for the longest shipped
/// step id, narrow enough to leave the model room.
const EFFORT_STEP_WIDTH: f32 = 108.;

/// One effort column ("Flow" or "Run") of the Breakdown.
const EFFORT_COLUMN_WIDTH: f32 = 92.;

/// The message shown when no flow is resolved to preview its effort for.
const NO_FLOW_EFFORT_MESSAGE: &str = "Choose a flow to set its effort.";

/// The kit picker's asset paths; the family ships the glyphs the shell paints.
const PICKER_ICONS: PickerIcons = PickerIcons {
    check: "icons/icon-check.svg",
    chevron_down: "icons/icon-chevron-down.svg",
    trash: "icons/icon-close.svg",
    refresh: "icons/icon-refresh.svg",
};

/// One selected source: its real origin (local file or repository document)
/// when it has a path, its already-read bytes under a unique attachment name,
/// and the one identity a remove button uses.
pub(crate) struct NewRunSource {
    /// `None` is a pasted image: bytes with no path, still copied durably.
    pub(crate) source: Option<Source>,
    /// The bytes read when the source was selected — never re-read for a
    /// preview, so the preview shows exactly what Create will copy.
    pub(crate) attachment: Attachment,
    /// Unique among this page's selected sources, for preview keys.
    pub(crate) id: u64,
}

impl NewRunSource {
    /// What the tab and preview header call it: the relative path for a
    /// repository document, the file name otherwise.
    fn label(&self) -> &str {
        self.source
            .as_ref()
            .map_or(self.attachment.name.as_str(), Source::label)
    }

    fn is_pasted(&self) -> bool {
        self.source.is_none()
    }
}

/// One row of the repository-document picker, refreshed from the form's real
/// discovered documents and selected sources.
#[derive(Clone)]
struct NewRunDocumentRow {
    label: String,
    title: String,
    selected: bool,
}

/// The Markdown editor the current source preview renders, keyed by the
/// selection it was built from so a tab switch rebuilds it and a repaint does
/// not.
struct PreviewDoc {
    key: String,
    editor: Entity<LiveEditorState>,
}

/// The Flow choice while the New run page is open: follow the selected
/// repository's default, or an explicitly picked flow id. Changing the
/// repository resets it to the default.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NewRunFlowChoice {
    Default,
    Selected(String),
}

impl NewRunFlowChoice {
    /// The flow id a person explicitly picked, or `None` while the choice
    /// follows the repository default.
    fn id(&self) -> Option<&str> {
        match self {
            Self::Default => None,
            Self::Selected(id) => Some(id.as_str()),
        }
    }
}

/// What the Run Setting section shows for the current repository, flow and
/// catalog.
enum RunSetting {
    /// No usable flow is resolved: there is no graph to preview.
    NoFlow,
    /// A flow is resolved but its effort ladder cannot be used.
    Unavailable(EffortUnavailable),
    /// The Max effort control and Breakdown have a plan.
    Ready(Box<EffortPlan>),
}

impl RunSetting {
    /// The one-line message for a disabled section, or `None` when ready.
    fn note(&self) -> Option<String> {
        match self {
            Self::NoFlow => Some(NO_FLOW_EFFORT_MESSAGE.to_owned()),
            Self::Unavailable(reason) => Some(reason.to_string()),
            Self::Ready(_) => None,
        }
    }

    /// Whether the message warns about a problem instead of merely explaining
    /// why there is nothing to adjust.
    fn warns(&self) -> bool {
        match self {
            Self::Unavailable(reason) => !matches!(
                reason,
                EffortUnavailable::NoHarnessSteps | EffortUnavailable::NoExplicitEffort
            ),
            _ => false,
        }
    }
}

/// The page a New run is filled in: the repository it lands in, the request,
/// the selected sources and their preview, the document picker and the folder
/// the form currently resolves to.
pub(crate) struct NewRunForm {
    /// Which open page this is; an attachment read started for a closed page
    /// must not land in a later one.
    pub(crate) id: u64,
    /// The configured repository the run is filed under: its spelling is the
    /// run's identity and what the board's pending-run lookup matches.
    pub(crate) repo: PathBuf,
    /// The `.scratch/` folder the issue folder lands in: the configured
    /// repository's git root, resolved when the page opens or the pick changes.
    pub(crate) scratch: PathBuf,
    /// The request itself: its first line becomes `spec.md`'s heading and the
    /// rest of the document its body when it is non-empty.
    pub(crate) request: Entity<TextareaState>,
    /// The optional title field, seeded from the derived request/first-source
    /// title until a person edits it.
    pub(crate) title_field: Entity<InputState>,
    /// The optional slug field, seeded from the effective title's slug until a
    /// person edits it.
    pub(crate) slug_field: Entity<InputState>,
    /// Whether the title field has been edited by a person; while false,
    /// changes to the request or sources keep re-seeding it.
    pub(crate) title_edited: bool,
    /// Whether the slug field has been edited by a person; while false,
    /// changes to the effective title keep re-seeding it.
    pub(crate) slug_edited: bool,
    /// Whether the Flow + Run Setting disclosure is open. The compact summary
    /// row is always visible; the controls live behind its **Change** action.
    pub(crate) settings_open: bool,
    /// The keyboard focus stop for the summary row's **Change** action.
    pub(crate) settings_focus: FocusHandle,
    /// The repository flow to pin at creation: follow the default until a
    /// person picks another flow, and reset when the repository changes.
    pub(crate) flow_choice: NewRunFlowChoice,
    /// The tier chosen in Run Setting's Max effort control, or `None` to
    /// follow the flow's own highest explicit effort. Reset when the
    /// repository or flow changes.
    pub(crate) effort_choice: Option<String>,
    /// Whether the Run Setting's Breakdown disclosure is open.
    pub(crate) breakdown_open: bool,
    /// The selected sources in selection order. Each holds its bytes, so the
    /// source may move or vanish before Create attempts the copy.
    pub(crate) sources: Vec<NewRunSource>,
    /// The tab whose preview is shown; `None` is the empty state.
    pub(crate) selected: Option<usize>,
    /// The folder name the current request/sources resolve to.
    pub(crate) slug: String,
    /// Whether the pure creation layer sees a request or source.
    pub(crate) ready: bool,
    /// Why the last attach, source read or create did not land.
    pub(crate) error: Option<String>,
    /// How many images have been pasted, so removing one does not reuse its
    /// name on the next paste.
    pub(crate) paste_count: u32,
    /// The repository's real Markdown documents, discovered from `README.md`
    /// and `docs/**/*.md`.
    pub(crate) documents: Vec<Source>,
    /// The kit picker the Document control renders; its data is refreshed from
    /// `document_rows` every frame.
    pub(crate) document_picker: Entity<FilteredPicker>,
    /// The row data the picker's data closure reads, kept in step with the
    /// form's documents and selected sources.
    document_rows: Rc<RefCell<Vec<NewRunDocumentRow>>>,
    /// The Markdown editor for the selected source's preview.
    preview: Option<PreviewDoc>,
    /// Source ids are unique for this page's lifetime, so a re-read after a
    /// remove never reuses a preview key.
    next_source_id: u64,
    /// The read-only doctor report for the repository and selected flow, and
    /// the key it was computed for. The preflight band reads the cached report.
    preflight: Option<warp_flow_core::doctor::DoctorReport>,
    preflight_key: Option<crate::ui::preflight::NewRunPreflightKey>,
}

impl NewRunForm {
    /// The path-backed sources, in selection order, as the pure layer wants
    /// them for title, slug, source brief and attachment copies.
    fn path_sources(&self) -> Vec<Source> {
        self.sources
            .iter()
            .filter_map(|source| source.source.clone())
            .collect()
    }

    /// Pasted images have no path source; they travel as pre-read attachments
    /// beside the path-backed sources.
    fn pasted_attachments(&self) -> Vec<Attachment> {
        self.sources
            .iter()
            .filter(|source| source.is_pasted())
            .map(|source| source.attachment.clone())
            .collect()
    }

    fn selected_source(&self) -> Option<&NewRunSource> {
        self.selected.and_then(|index| self.sources.get(index))
    }

    /// Append one source under a unique attachment name and select it.
    fn push_source(&mut self, source: Option<Source>, mut attachment: Attachment) {
        let taken: Vec<String> = self
            .sources
            .iter()
            .map(|existing| existing.attachment.name.clone())
            .collect();
        attachment.name = unique_attachment_name(&taken, &attachment.name);
        let id = self.next_source_id;
        self.next_source_id += 1;
        self.sources.push(NewRunSource {
            source,
            attachment,
            id,
        });
        self.selected = Some(self.sources.len() - 1);
    }
}

fn next_form_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Why a resolved graph cannot be pinned by `prepare` at Start: unfilled
/// `REPLACE:` gate placeholders, zero enabled steps, an unshipped skill on an
/// enabled step (the shared `prepare::missing_skills` rule), or a blocking
/// `validate_runtime_readiness` diagnostic that `Workflow::validate` alone
/// leaves as a lint. One pure gate shared by Create and the flow UI.
fn flow_pin_problem(graph: &Workflow) -> Option<String> {
    if let Err(error) = graph.validate_no_placeholders() {
        return Some(format!(
            "The selected flow still has an unfilled REPLACE: gate command ({error}). Edit the \
             flow and write its own commands"
        ));
    }
    if !graph.has_enabled_step() {
        return Some(format!(
            "Flow `{}` has no enabled step; enable at least one step in the flow editor",
            graph.name
        ));
    }
    let missing = warp_flow_core::prepare::missing_skills(graph);
    if !missing.is_empty() {
        let named = missing
            .iter()
            .take(3)
            .map(|(step, skill)| format!("step `{step}` names `{skill}`"))
            .collect::<Vec<_>>()
            .join(", ");
        return Some(format!(
            "Flow `{}` uses skills this build does not ship ({named}); set a shipped skill or \
             disable the step in the flow editor",
            graph.name
        ));
    }
    let blocking: Vec<String> = graph
        .diagnostics()
        .into_iter()
        .filter(|finding| {
            finding.severity.is_blocking()
                && matches!(
                    finding.code,
                    "produces-collision"
                        | "produces-reserved"
                        | "gate-timeout-zero"
                        | "disable-mcp-unsupported-harness"
                )
        })
        .map(|finding| finding.message)
        .collect();
    (!blocking.is_empty()).then(|| blocking.join("; "))
}

/// The checkout branch line on New run. Reads the doctor report's real branch
/// rather than assuming `main`; never claims `main` before a report exists.
fn new_run_branch_label(report: Option<&DoctorReport>) -> String {
    let Some(report) = report else {
        return "Branch: checking…".to_owned();
    };
    if report.detached {
        return "Branch: detached HEAD".to_owned();
    }
    match report.branch.as_deref() {
        Some(branch) if !branch.is_empty() => format!("Base branch: {branch}"),
        _ => "Branch: checking…".to_owned(),
    }
}

/// The git root whose `README.md` and `docs/**/*.md` the document picker
/// offers; a repository configured by a subfolder still reads the checkout's
/// documents, like it writes the checkout's `.scratch/`.
fn document_root(repo: &Path) -> PathBuf {
    warp_flow_core::worktree::Repo::open(repo)
        .map(|opened| opened.root)
        .unwrap_or_else(|_| repo.to_path_buf())
}

impl FlowApp {
    /// The repository a New run opens on: the one the runs list is scoped to,
    /// else the first configured one. Over every repository the page itself
    /// offers the pick, so the list's one primary is never parked.
    pub(crate) fn new_run_target(&self) -> Option<PathBuf> {
        self.selected_repo
            .clone()
            .or_else(|| self.settings.repos.first().cloned())
    }

    /// Move the open page to `repo`: the folder it will write, the slug it
    /// shows and the repository documents its picker lists follow.
    fn pick_new_run_repository(
        &mut self,
        repo: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scratch = scratch_folder(&repo);
        let documents = repository_documents(&document_root(&repo));
        if let Some(form) = self.new_run.as_mut() {
            form.repo = repo;
            form.scratch = scratch;
            form.documents = documents;
            // A flow belongs to its repository: the choice resets to the new
            // repository's default rather than carrying the old flow id.
            form.flow_choice = NewRunFlowChoice::Default;
            form.effort_choice = None;
            form.breakdown_open = false;
            form.error = None;
            form.preflight = None;
            form.preflight_key = None;
        }
        self.update_new_run_document_rows();
        self.refresh_new_run_identity(window, cx);
        cx.notify();
    }

    /// The repository line of the page: one chip per configured repository
    /// with the picked one filled, or the one repository's path when there is
    /// only it to name.
    fn new_run_repositories(&self, picked: &Path, cx: &mut Context<Self>) -> AnyElement {
        if self.settings.repos.len() < 2 {
            return div()
                .debug_selector(|| "flow-new-run-repo".into())
                .min_w_0()
                .truncate()
                .text_size(px(theme::font_sub()))
                .text_color(theme::text_dim())
                .child(store::display_path(picked))
                .into_any_element();
        }
        let mut row = div()
            .debug_selector(|| "flow-new-run-repos".into())
            .flex()
            .flex_wrap()
            .gap(px(6.));
        for repo in &self.settings.repos {
            let is_picked = repo.as_path() == picked;
            let path = repo.clone();
            let name = repo_label(repo);
            row = row.child(
                div()
                    .debug_selector({
                        let selector = format!("flow-new-run-repo-{name}");
                        move || selector.clone()
                    })
                    .child(controls::button(
                        SharedString::from(format!("flow-new-run-repo-pick-{name}")),
                        name,
                        if is_picked {
                            controls::BtnKind::Primary(theme::on_accent())
                        } else {
                            controls::BtnKind::Chip
                        },
                        theme::accent(),
                        theme::font_control(),
                        true,
                        cx.listener(move |this, _, window, cx| {
                            this.pick_new_run_repository(path.clone(), window, cx)
                        }),
                    )),
            );
        }
        row.into_any_element()
    }

    /// Open the New run page for `repo`, on the request, pushing the view the
    /// page replaces so Back/Cancel/Esc restore exactly that view.
    pub(crate) fn open_new_run(
        &mut self,
        repo: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.new_run.is_some() {
            return;
        }
        // Snapshot the view being left (Settings, Repos or another detail)
        // before switching to Runs, so Cancel/Back restore it exactly.
        self.push_history();
        self.section = Section::Runs;
        self.screen = None;
        self.flow_route = None;
        self.add_repo = None;
        self.status.open = false;
        let request =
            cx.new(|cx| TextareaState::new(window, cx).placeholder("What should the run do?"));
        // a keystroke changes the derived folder and arms Create
        cx.subscribe_in(
            &request,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.refresh_new_run_identity(window, cx);
                }
                cx.notify();
            },
        )
        .detach();
        let title_field = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Defaults to the request's first line")
        });
        let slug_field =
            cx.new(|cx| InputState::new(window, cx).placeholder("Generated from the title"));
        // Editing a name stops the field from following the request again; a
        // programmatic `set_value` emits no Change, so seeding never counts as
        // a person's edit.
        cx.subscribe_in(
            &title_field,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    if let Some(form) = this.new_run.as_mut() {
                        form.title_edited = true;
                    }
                    this.refresh_new_run_identity(window, cx);
                    cx.notify();
                }
            },
        )
        .detach();
        cx.subscribe_in(
            &slug_field,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    if let Some(form) = this.new_run.as_mut() {
                        form.slug_edited = true;
                    }
                    this.refresh_new_run_identity(window, cx);
                    cx.notify();
                }
            },
        )
        .detach();
        let request_focus = request.read(cx).focus_handle(cx);
        let settings_focus = cx.focus_handle().tab_stop(true);
        let scratch = scratch_folder(&repo);
        let id = next_form_id();
        let documents = repository_documents(&document_root(&repo));
        let document_rows: Rc<RefCell<Vec<NewRunDocumentRow>>> = Rc::new(RefCell::new(
            documents
                .iter()
                .map(|document| NewRunDocumentRow {
                    label: document.label().to_owned(),
                    title: document.title().to_owned(),
                    selected: false,
                })
                .collect(),
        ));
        let document_picker = build_document_picker(
            document_rows.clone(),
            request_focus.clone(),
            cx.entity().downgrade(),
            window,
            cx,
        );
        self.new_run = Some(NewRunForm {
            id,
            repo,
            scratch,
            request: request.clone(),
            title_field,
            slug_field,
            title_edited: false,
            slug_edited: false,
            settings_open: false,
            settings_focus,
            flow_choice: NewRunFlowChoice::Default,
            effort_choice: None,
            breakdown_open: false,
            sources: Vec::new(),
            selected: None,
            slug: String::new(),
            ready: false,
            error: None,
            paste_count: 0,
            documents,
            document_picker,
            document_rows,
            preview: None,
            next_source_id: 1,
            preflight: None,
            preflight_key: None,
        });
        // The workflow editor caches the door's catalog; pick up the file's
        // copy so a refresh that happened after this window loaded is visible,
        // then ask the door again for the effort ladders. The read is passive:
        // only run dispatch starts a harness.
        let cached_catalog = store::Settings::load().catalog;
        if !cached_catalog.is_empty() {
            self.settings.catalog = cached_catalog;
        }
        self.refresh_new_run_catalog(cx);
        window.focus(&request_focus, cx);
        cx.notify();
    }

    /// Leave the page and restore the view it was opened over through history.
    /// Back, Cancel and a second Esc all take this one path, so they cannot
    /// disagree about what the previous view was.
    pub(crate) fn close_new_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.new_run.take().is_none() {
            return;
        }
        if self.history.is_empty() {
            window.focus(&self.board_focus, cx);
        } else {
            self.go_back(window, cx);
        }
        cx.notify();
    }

    /// The scanned view of `repo`, matching the configured spelling the page
    /// holds; a repository added by a subfolder keeps that spelling.
    fn new_run_repo_view(&self, repo: &Path) -> Option<&store::RepoView> {
        self.snapshot.repo(repo).or_else(|| {
            self.snapshot
                .repos
                .iter()
                .find(|view| store::same_path(&view.path, repo))
        })
    }

    /// The Flow choice data for `repo` from the scanned store, or `None` while
    /// the repository has not been read yet.
    fn new_run_flow_choices(&self, repo: &Path) -> Option<FlowChoices> {
        self.new_run_repo_view(repo)
            .map(|view| flow_choices(&view.flows, view.flows_problem.as_deref()))
    }

    /// The flow the page would pin if Create ran now.
    ///
    /// Only a flow the current scan offers as usable and that `prepare` would
    /// pin resolves: the default when one exists, or an explicitly picked flow
    /// that is still in the options and has placeholders, enabled steps and
    /// shipped skills sorted out. A repository with no flows, an unreadable
    /// flow set, a broken default or multiple named flows with no choice
    /// resolved `None`, and Create stays off: the engine refuses an unpinned
    /// Start, so creating one would only turn a disabled button into a failed
    /// Start.
    fn new_run_flow_for_create(&self, form: &NewRunForm) -> Option<String> {
        let choices = self.new_run_flow_choices(&form.repo)?;
        let id = self.effective_new_run_flow(form, &choices)?;
        let graph = self.new_run_flow_graph(&form.repo, &id)?;
        flow_pin_problem(graph).is_none().then_some(id)
    }

    /// Why the resolved flow cannot be pinned yet: an enabled gate still
    /// carries a `REPLACE:` placeholder, every step is disabled, or an enabled
    /// step names an unshipped skill — the engine's own Start refusals. `None`
    /// when no flow resolves or the resolved graph can be pinned.
    fn new_run_flow_problem(&self, form: &NewRunForm) -> Option<String> {
        let choices = self.new_run_flow_choices(&form.repo)?;
        let id = self.effective_new_run_flow(form, &choices)?;
        let graph = self.new_run_flow_graph(&form.repo, &id)?;
        flow_pin_problem(graph)
    }

    /// The flow currently shown as picked: the default while following it, or
    /// the picked flow while the scan still offers it.
    fn effective_new_run_flow(&self, form: &NewRunForm, choices: &FlowChoices) -> Option<String> {
        match &form.flow_choice {
            NewRunFlowChoice::Default => choices.default.clone(),
            NewRunFlowChoice::Selected(id) => choices
                .options
                .iter()
                .any(|option| &option.id == id)
                .then(|| id.clone()),
        }
    }

    /// The validated graph of `flow_id` in `repo`, from the scanned store.
    fn new_run_flow_graph(&self, repo: &Path, flow_id: &str) -> Option<&Workflow> {
        self.new_run_repo_view(repo)?
            .flows
            .iter()
            .find(|flow| flow.id.as_deref() == Some(flow_id) && flow.is_valid())
            .and_then(|flow| flow.graph.as_ref())
    }

    /// Re-read the door's catalog on the background executor for Run Setting.
    ///
    /// The effort ladders come from the same catalog the workflow editor uses.
    /// A headless runtime that is not reachable leaves the cached list in
    /// place; the read is passive and never starts a harness.
    fn refresh_new_run_catalog(&mut self, cx: &mut Context<Self>) {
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
                this.settings.catalog = entries.clone();
                cx.notify();
            })
            .ok();
            store::Settings::update(|saved| saved.catalog = entries);
        })
        .detach();
    }

    /// The Run Setting state for the page's current repository, selected flow
    /// and cached catalog.
    fn new_run_run_setting(&self, form: &NewRunForm) -> RunSetting {
        let Some(choices) = self.new_run_flow_choices(&form.repo) else {
            return RunSetting::NoFlow;
        };
        let Some(flow_id) = self.effective_new_run_flow(form, &choices) else {
            return RunSetting::NoFlow;
        };
        let Some(graph) = self.new_run_flow_graph(&form.repo, &flow_id) else {
            return RunSetting::NoFlow;
        };
        match run_effort::plan(graph, &self.settings.catalog, form.effort_choice.as_deref()) {
            Ok(plan) => RunSetting::Ready(Box::new(plan)),
            Err(reason) => RunSetting::Unavailable(reason),
        }
    }

    /// Pick the published tier as this run's Max effort. Picking the flow's
    /// own maximum returns to following the flow.
    fn select_new_run_effort(&mut self, tier: &str, cx: &mut Context<Self>) {
        let Some(form) = self.new_run.as_ref() else {
            return;
        };
        let RunSetting::Ready(plan) = self.new_run_run_setting(form) else {
            return;
        };
        if !plan.ladder.iter().any(|option| option == tier) {
            return;
        }
        let follow_default = tier == plan.default_tier;
        let Some(form) = self.new_run.as_mut() else {
            return;
        };
        form.effort_choice = if follow_default {
            None
        } else {
            Some(tier.to_owned())
        };
        cx.notify();
    }

    /// Open or close the Breakdown disclosure.
    fn toggle_new_run_breakdown(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.new_run.as_mut() else {
            return;
        };
        form.breakdown_open = !form.breakdown_open;
        cx.notify();
    }

    /// Open or close the Flow + Run Setting disclosure behind the compact
    /// summary row.
    fn toggle_new_run_settings(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.new_run.as_mut() else {
            return;
        };
        form.settings_open = !form.settings_open;
        cx.notify();
    }

    /// Open the Flow + Run Setting controls without collapsing them when they
    /// are already open.
    fn expand_new_run_settings(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.new_run.as_mut() else {
            return;
        };
        if !form.settings_open {
            form.settings_open = true;
            cx.notify();
        }
    }

    /// The compact one-line summary above the Flow and Run Setting controls:
    /// the resolved flow and the chosen effort, with the defaults named as
    /// `flow max` rather than a value the person has to understand.
    fn new_run_settings_summary(&self, form: &NewRunForm) -> String {
        let flow = match self.new_run_flow_choices(&form.repo) {
            None => "reading flows…".to_owned(),
            Some(choices) if choices.unavailable_message().is_some() => "unavailable".to_owned(),
            Some(choices) if !choices.has_flows => "no flow".to_owned(),
            Some(choices) => self
                .effective_new_run_flow(form, &choices)
                .unwrap_or_else(|| "choose a flow".to_owned()),
        };
        let effort = match self.new_run_run_setting(form) {
            RunSetting::Ready(plan) => {
                if plan.shift == 0 {
                    "flow max".to_owned()
                } else {
                    plan.tier.clone()
                }
            }
            RunSetting::Unavailable(reason) => match reason {
                EffortUnavailable::NoExplicitEffort => "model default".to_owned(),
                EffortUnavailable::NoHarnessSteps => "no harness steps".to_owned(),
                _ => "unavailable".to_owned(),
            },
            RunSetting::NoFlow => "—".to_owned(),
        };
        format!("Flow: {flow} · Max effort: {effort}")
    }

    /// Pick the usable flow `id` for the page's repository.
    fn select_new_run_flow(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(repo) = self.new_run.as_ref().map(|form| form.repo.clone()) else {
            return;
        };
        // Only a flow the current scan offers as usable is selectable; a stale
        // click after the flow broke or vanished changes nothing.
        let usable = self
            .new_run_flow_choices(&repo)
            .is_some_and(|choices| choices.options.iter().any(|option| option.id == id));
        if !usable {
            return;
        }
        let Some(form) = self.new_run.as_mut() else {
            return;
        };
        if form.flow_choice.id() == Some(id) {
            return;
        }
        form.flow_choice = NewRunFlowChoice::Selected(id.to_owned());
        form.effort_choice = None;
        form.breakdown_open = false;
        form.error = None;
        cx.notify();
    }

    /// The Flow choice: only this repository's valid flows, the default
    /// preselected, with broken or unavailable flows reported honestly.
    fn render_new_run_flow(&self, form: &NewRunForm, cx: &mut Context<Self>) -> AnyElement {
        let mut section = div()
            .debug_selector(|| "flow-new-run-flow".into())
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .debug_selector(|| "flow-new-run-flow-label".into())
                    .text_size(px(theme::font_label()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text_dim())
                    .child("Flow"),
            );
        let Some(choices) = self.new_run_flow_choices(&form.repo) else {
            return section
                .child(flow_message(
                    "flow-new-run-flow-scanning",
                    "Reading this repository's flows…".to_owned(),
                    theme::text_muted(),
                ))
                .into_any_element();
        };
        if let Some(message) = choices.unavailable_message() {
            let repo = form.repo.clone();
            return section
                .child(flow_message(
                    "flow-new-run-flow-unavailable",
                    message,
                    theme::WARN,
                ))
                .child(flow_message(
                    "flow-new-run-flow-refusal",
                    "Create run is off until this repository has a usable flow. Open flows to \
                     fix or create one first."
                        .to_owned(),
                    theme::text_muted(),
                ))
                .child(
                    div()
                        .debug_selector(|| "flow-new-run-open-flows".into())
                        .child(controls::button(
                            "flow-new-run-open-flows-button",
                            "Open flows",
                            controls::BtnKind::Primary(theme::on_accent()),
                            theme::accent(),
                            theme::font_control(),
                            true,
                            cx.listener(move |this, _, window, cx| {
                                this.open_flows_from_new_run(repo.clone(), window, cx);
                            }),
                        )),
                )
                .into_any_element();
        }
        if !choices.has_flows {
            let repo = form.repo.clone();
            let reopen_repo = repo.clone();
            let flows_repo = repo.clone();
            return section
                .child(flow_message(
                    "flow-new-run-flow-empty",
                    NO_FLOW_MESSAGE.to_owned(),
                    theme::text_muted(),
                ))
                .child(flow_message(
                    "flow-new-run-flow-refusal",
                    "Create run is off until this repository has a flow; a run without a flow \
                     cannot start."
                        .to_owned(),
                    theme::text_muted(),
                ))
                .child(
                    div()
                        .debug_selector(|| "flow-new-run-flow-actions".into())
                        .flex()
                        .flex_wrap()
                        .gap(px(6.))
                        .child(
                            div()
                                .debug_selector(|| "flow-new-run-example-flow".into())
                                .child(controls::button(
                                    "flow-new-run-example-flow-button",
                                    "Set up the example flow",
                                    controls::BtnKind::Primary(theme::on_accent()),
                                    theme::accent(),
                                    theme::font_control(),
                                    true,
                                    cx.listener(move |this, _, window, cx| {
                                        this.open_example_flow_from_new_run(
                                            reopen_repo.clone(),
                                            window,
                                            cx,
                                        );
                                    }),
                                )),
                        )
                        .child(
                            div()
                                .debug_selector(|| "flow-new-run-create-flow".into())
                                .child(controls::button(
                                    "flow-new-run-create-flow-button",
                                    "Create a flow first",
                                    controls::BtnKind::Chip,
                                    theme::accent(),
                                    theme::font_control(),
                                    true,
                                    cx.listener(move |this, _, window, cx| {
                                        this.open_flows_from_new_run(
                                            flows_repo.clone(),
                                            window,
                                            cx,
                                        );
                                    }),
                                )),
                        ),
                )
                .into_any_element();
        }
        let selected = self.effective_new_run_flow(form, &choices);
        let mut options = div()
            .debug_selector(|| "flow-new-run-flow-options".into())
            .flex()
            .flex_wrap()
            .gap(px(6.));
        for option in &choices.options {
            let is_default = choices.default.as_deref() == Some(option.id.as_str());
            let picked = selected.as_deref() == Some(option.id.as_str());
            let flow_ready = self
                .new_run_flow_graph(&form.repo, &option.id)
                .is_some_and(|graph| flow_pin_problem(graph).is_none());
            options = options
                .child(self.render_new_run_flow_option(option, is_default, picked, flow_ready, cx));
        }
        section = section.child(options);
        if let Some(note) = choices.note(form.flow_choice.id()) {
            let note = note.replace("; or leave the run unpinned.", ".");
            let note = note.replace(", or leave the run unpinned.", ".");
            section = section.child(flow_message(
                "flow-new-run-flow-note",
                note,
                theme::text_muted(),
            ));
        }
        if let Some(problem) = self.new_run_flow_problem(form) {
            let repo = form.repo.clone();
            let problem = problem.trim_end_matches('.');
            section = section
                .child(flow_message(
                    "flow-new-run-flow-unready",
                    format!("{problem}; Create run is off until the flow is fixed."),
                    theme::WARN,
                ))
                .child(
                    div()
                        .debug_selector(|| "flow-new-run-open-flows".into())
                        .child(controls::button(
                            "flow-new-run-open-flows-button",
                            "Open flows",
                            controls::BtnKind::Primary(theme::on_accent()),
                            theme::accent(),
                            theme::font_control(),
                            true,
                            cx.listener(move |this, _, window, cx| {
                                this.open_flows_from_new_run(repo.clone(), window, cx);
                            }),
                        )),
                );
        } else if selected.is_none() {
            section = section.child(flow_message(
                "flow-new-run-flow-required",
                "Choose one of the flows above to pin it. Create run is off until a flow is \
                 selected."
                    .to_owned(),
                theme::text_muted(),
            ));
        }
        section.into_any_element()
    }

    /// The compact Flow + Run Setting summary row: the resolved flow and the
    /// chosen effort in one line, with a **Change** action that opens the
    /// controls on demand. The default flow and effort stay zero-config.
    fn render_new_run_settings_summary(
        &self,
        form: &NewRunForm,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let summary = self.new_run_settings_summary(form);
        let open = form.settings_open;
        let accessible = if open {
            format!("{summary}. Hide flow and run setting")
        } else {
            format!("{summary}. Change")
        };
        let change_label = if open { "Done" } else { "Change" };
        let change_focus = form.settings_focus.clone();
        div()
            .id("flow-new-run-settings-summary")
            .debug_selector(|| "flow-new-run-settings-summary".into())
            .role(gpui::Role::Status)
            .aria_label(accessible)
            .test_support()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme::hairline())
            .bg(theme::well())
            .px(px(10.))
            .py(px(6.))
            .child(
                div()
                    .debug_selector(|| "flow-new-run-settings-summary-text".into())
                    .flex_1()
                    .min_w_0()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_dim())
                    .child(summary),
            )
            .child(
                div()
                    .id("flow-new-run-settings-change")
                    .debug_selector(|| "flow-new-run-settings-change".into())
                    .track_focus(&form.settings_focus)
                    .a11y_button(change_label)
                    .aria_expanded(open)
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_shrink_0()
                    .h(shell::control_height())
                    .px(px(10.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(theme::line_strong())
                    .bg(theme::panel())
                    .text_size(px(theme::font_control()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text())
                    .cursor_pointer()
                    .tab_index(0)
                    .hover(|style| style.bg(theme::raised()))
                    .focus_visible(|style| style.bg(theme::raised()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.focus(&change_focus, cx);
                        this.toggle_new_run_settings(cx);
                    }))
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                            this.toggle_new_run_settings(cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child(change_label),
            )
            .into_any_element()
    }

    /// The optional Title and Slug fields. Both start empty and are seeded from
    /// the request/first source as it changes; with nothing to derive yet they
    /// show their placeholders. They are optional: Create stays off until a
    /// request or a source exists, regardless of what is typed here.
    fn render_new_run_identity_fields(
        &self,
        form: &NewRunForm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .debug_selector(|| "flow-new-run-name-row".into())
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(12.))
            .w_full()
            .min_w_0()
            .child(
                div()
                    .debug_selector(|| "flow-new-run-name-title".into())
                    .flex_1()
                    .min_w(px(220.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(label("Title (optional)"))
                    .child(
                        field::text("flow-new-run-title-field", &form.title_field, window, cx)
                            .aria_label("Run title"),
                    )
                    .child(
                        div()
                            .text_size(px(theme::font_micro()))
                            .text_color(theme::text_muted())
                            .child("Defaults to the request's first line"),
                    ),
            )
            .child(
                div()
                    .debug_selector(|| "flow-new-run-name-slug".into())
                    .flex_1()
                    .min_w(px(220.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(label("Slug (optional)"))
                    .child(
                        field::mono("flow-new-run-slug-field", &form.slug_field, window, cx)
                            .aria_label("Run folder slug"),
                    )
                    .child(
                        div()
                            .text_size(px(theme::font_micro()))
                            .text_color(theme::text_muted())
                            .child("The folder under .scratch/; made unique if taken"),
                    ),
            )
            .into_any_element()
    }

    /// The compact blocking-flow callout shown while the Flow + Run Setting
    /// controls are collapsed. It keeps the fix and its actions in reach — a
    /// no-flow repository offers the one-click example flow without making the
    /// person find **Change** first — and disappears once the controls open.
    fn render_new_run_flow_callout(
        &self,
        form: &NewRunForm,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let choices = self.new_run_flow_choices(&form.repo)?;
        let section = div()
            .debug_selector(|| "flow-new-run-flow".into())
            .flex()
            .flex_col()
            .gap(px(6.));
        let body = div()
            .debug_selector(|| "flow-new-run-flow-callout".into())
            .flex()
            .flex_col()
            .gap(px(6.));
        if let Some(message) = choices.unavailable_message() {
            let repo = form.repo.clone();
            return Some(
                section
                    .child(
                        body.child(flow_message(
                            "flow-new-run-flow-unavailable",
                            message,
                            theme::WARN,
                        ))
                        .child(flow_message(
                            "flow-new-run-flow-refusal",
                            "Create run is off until this repository has a usable flow. Open flows \
                             to fix or create one first."
                                .to_owned(),
                            theme::text_muted(),
                        ))
                        .child(
                            div()
                                .debug_selector(|| "flow-new-run-open-flows".into())
                                .child(controls::button(
                                    "flow-new-run-open-flows-button",
                                    "Open flows",
                                    controls::BtnKind::Primary(theme::on_accent()),
                                    theme::accent(),
                                    theme::font_control(),
                                    true,
                                    cx.listener(move |this, _, window, cx| {
                                        this.open_flows_from_new_run(repo.clone(), window, cx);
                                    }),
                                )),
                        ),
                    )
                    .into_any_element(),
            );
        }
        if !choices.has_flows {
            let reopen_repo = form.repo.clone();
            let flows_repo = form.repo.clone();
            return Some(
                section
                    .child(
                        body.child(flow_message(
                            "flow-new-run-flow-empty",
                            NO_FLOW_MESSAGE.to_owned(),
                            theme::text_muted(),
                        ))
                        .child(flow_message(
                            "flow-new-run-flow-refusal",
                            "Create run is off until this repository has a flow; a run without a \
                             flow cannot start."
                                .to_owned(),
                            theme::text_muted(),
                        ))
                        .child(
                            div()
                                .debug_selector(|| "flow-new-run-flow-actions".into())
                                .flex()
                                .flex_wrap()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .debug_selector(|| "flow-new-run-example-flow".into())
                                        .child(controls::button(
                                            "flow-new-run-example-flow-button",
                                            "Set up the example flow",
                                            controls::BtnKind::Primary(theme::on_accent()),
                                            theme::accent(),
                                            theme::font_control(),
                                            true,
                                            cx.listener(move |this, _, window, cx| {
                                                this.open_example_flow_from_new_run(
                                                    reopen_repo.clone(),
                                                    window,
                                                    cx,
                                                );
                                            }),
                                        )),
                                )
                                .child(
                                    div()
                                        .debug_selector(|| "flow-new-run-create-flow".into())
                                        .child(controls::button(
                                            "flow-new-run-create-flow-button",
                                            "Create a flow first",
                                            controls::BtnKind::Chip,
                                            theme::accent(),
                                            theme::font_control(),
                                            true,
                                            cx.listener(move |this, _, window, cx| {
                                                this.open_flows_from_new_run(
                                                    flows_repo.clone(),
                                                    window,
                                                    cx,
                                                );
                                            }),
                                        )),
                                ),
                        ),
                    )
                    .into_any_element(),
            );
        }
        let selected = self.effective_new_run_flow(form, &choices);
        if let Some(problem) = self.new_run_flow_problem(form) {
            let repo = form.repo.clone();
            let problem = problem.trim_end_matches('.');
            return Some(
                section
                    .child(
                        body.child(flow_message(
                            "flow-new-run-flow-unready",
                            format!("{problem}; Create run is off until the flow is fixed."),
                            theme::WARN,
                        ))
                        .child(
                            div()
                                .debug_selector(|| "flow-new-run-open-flows".into())
                                .child(controls::button(
                                    "flow-new-run-open-flows-button",
                                    "Open flows",
                                    controls::BtnKind::Primary(theme::on_accent()),
                                    theme::accent(),
                                    theme::font_control(),
                                    true,
                                    cx.listener(move |this, _, window, cx| {
                                        this.open_flows_from_new_run(repo.clone(), window, cx);
                                    }),
                                )),
                        ),
                    )
                    .into_any_element(),
            );
        }
        if selected.is_none() && !choices.options.is_empty() {
            return Some(
                section
                    .child(
                        body.child(flow_message(
                            "flow-new-run-flow-required",
                            "Choose one of the flows above to pin it. Create run is off until a \
                             flow is selected."
                                .to_owned(),
                            theme::text_muted(),
                        ))
                        .child(
                            div()
                                .debug_selector(|| "flow-new-run-flow-choose".into())
                                .child(controls::button(
                                    "flow-new-run-flow-choose-button",
                                    "Choose a flow",
                                    controls::BtnKind::Chip,
                                    theme::accent(),
                                    theme::font_control(),
                                    true,
                                    cx.listener(|this, _, _, cx| {
                                        this.expand_new_run_settings(cx);
                                    }),
                                )),
                        ),
                    )
                    .into_any_element(),
            );
        }
        None
    }

    /// One usable flow in the Flow choice.
    fn render_new_run_flow_option(
        &self,
        option: &FlowOption,
        is_default: bool,
        picked: bool,
        flow_ready: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = option.id.clone();
        let click_id = id.clone();
        let key_id = id.clone();
        let selector = format!("flow-new-run-flow-{id}");
        let debug = selector.clone();
        let meta_debug = format!("flow-new-run-flow-{id}-meta");
        let mut meta = format!(
            "{} · {}",
            plural(option.steps, "step"),
            plural(option.gates, "gate")
        );
        if is_default {
            meta.push_str(" · default");
        }
        if !flow_ready {
            meta.push_str(" · not ready");
        }
        div()
            .id(SharedString::from(selector))
            .debug_selector(move || debug.clone())
            .a11y_toggle(format!("Flow {id}"), picked)
            .flex()
            .flex_col()
            .gap(px(1.))
            .min_w_0()
            .px(px(10.))
            .py(px(6.))
            .rounded(px(6.))
            .border_1()
            .border_color(if picked {
                theme::accent()
            } else {
                theme::hairline()
            })
            .bg(if picked {
                theme::accent_soft()
            } else {
                theme::well()
            })
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(move |style| {
                if picked {
                    style.bg(theme::raised())
                } else {
                    style.border_color(theme::accent()).bg(theme::raised())
                }
            })
            .hover(move |style| {
                if picked {
                    style.bg(theme::accent_soft())
                } else {
                    style.bg(theme::raised())
                }
            })
            .on_click(cx.listener(move |this, _, _, cx| this.select_new_run_flow(&click_id, cx)))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                    this.select_new_run_flow(&key_id, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .text_size(px(theme::font_control()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text())
                    .child(id),
            )
            .child(
                div()
                    .debug_selector(move || meta_debug.clone())
                    .text_size(px(theme::font_micro()))
                    .text_color(if flow_ready {
                        theme::text_muted()
                    } else {
                        theme::WARN
                    })
                    .child(meta),
            )
            .test_support()
            .into_any_element()
    }

    /// The Run Setting section: one Max effort control, its effect summary and
    /// the collapsible Breakdown of every enabled harness step.
    fn render_new_run_run_setting(&self, form: &NewRunForm, cx: &mut Context<Self>) -> AnyElement {
        let setting = self.new_run_run_setting(form);
        let mut section = div()
            .debug_selector(|| "flow-new-run-run-setting".into())
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .debug_selector(|| "flow-new-run-run-setting-label".into())
                    .text_size(px(theme::font_label()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text_dim())
                    .child("Run Setting"),
            );
        let plan = match setting {
            RunSetting::Ready(plan) => plan,
            other => {
                let color = if other.warns() {
                    theme::WARN
                } else {
                    theme::text_muted()
                };
                return section
                    .child(flow_message(
                        "flow-new-run-run-setting-note",
                        other.note().unwrap_or_default(),
                        color,
                    ))
                    .into_any_element();
            }
        };
        let mut options = div()
            .debug_selector(|| "flow-new-run-effort-options".into())
            .flex()
            .flex_wrap()
            .gap(px(6.));
        for tier in &plan.ladder {
            options = options.child(self.render_new_run_effort_option(&plan, tier, cx));
        }
        section = section
            .child(
                div()
                    .debug_selector(|| "flow-new-run-effort-label".into())
                    .text_size(px(theme::font_label()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text_dim())
                    .child("Max effort"),
            )
            .child(options)
            .child(
                div()
                    .debug_selector(|| "flow-new-run-effort-summary".into())
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_dim())
                    .child(effort_summary(&plan)),
            )
            .child(
                div()
                    .debug_selector(|| "flow-new-run-effort-help".into())
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_muted())
                    .child(
                        "Shifts every enabled harness step by the same number of levels in its \
                         own model's ladder.",
                    ),
            )
            .child(self.render_new_run_breakdown_toggle(form, &plan, cx));
        if form.breakdown_open {
            section = section.child(breakdown_panel(&plan));
        }
        section.into_any_element()
    }

    /// One Max effort tier as a toggle chip, the same pattern as the Flow
    /// choice.
    fn render_new_run_effort_option(
        &self,
        plan: &EffortPlan,
        tier: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let picked = plan.tier == tier;
        let is_default = plan.default_tier == tier;
        let click_tier = tier.to_owned();
        let key_tier = tier.to_owned();
        let selector = format!("flow-new-run-effort-{tier}");
        let debug = selector.clone();
        let label = tier.to_owned();
        let accessible = if is_default {
            format!("Max effort {tier} (flow max)")
        } else {
            format!("Max effort {tier}")
        };
        div()
            .id(SharedString::from(selector))
            .debug_selector(move || debug.clone())
            .a11y_toggle(accessible, picked)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.))
            .px(px(10.))
            .py(px(5.))
            .rounded(px(6.))
            .border_1()
            .border_color(if picked {
                theme::accent()
            } else {
                theme::hairline()
            })
            .bg(if picked {
                theme::accent_soft()
            } else {
                theme::well()
            })
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(move |style| {
                if picked {
                    style.bg(theme::raised())
                } else {
                    style.border_color(theme::accent()).bg(theme::raised())
                }
            })
            .hover(move |style| {
                if picked {
                    style.bg(theme::accent_soft())
                } else {
                    style.bg(theme::raised())
                }
            })
            .on_click(
                cx.listener(move |this, _, _, cx| this.select_new_run_effort(&click_tier, cx)),
            )
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                    this.select_new_run_effort(&key_tier, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_control()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text())
                    .child(label),
            )
            .when(is_default, |chip| {
                chip.child(
                    div()
                        .text_size(px(theme::font_micro()))
                        .text_color(theme::text_muted())
                        .child("flow max"),
                )
            })
            .test_support()
            .into_any_element()
    }

    /// The Breakdown disclosure row: its state, count and chevron.
    fn render_new_run_breakdown_toggle(
        &self,
        form: &NewRunForm,
        plan: &EffortPlan,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = form.breakdown_open;
        div()
            .child(
                div()
                    .id("flow-new-run-breakdown")
                    .debug_selector(|| "flow-new-run-breakdown".into())
                    .a11y_button("Breakdown")
                    .aria_expanded(open)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .tab_index(0)
                    .py(px(2.))
                    .rounded(px(4.))
                    .focus_visible(|style| style.bg(theme::well()))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_new_run_breakdown(cx)))
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                            this.toggle_new_run_breakdown(cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child(icon(
                        if open {
                            "icons/icon-chevron-up.svg"
                        } else {
                            "icons/icon-chevron-down.svg"
                        },
                        px(theme::icon_small()),
                        theme::text_muted(),
                    ))
                    .child(
                        div()
                            .text_size(px(theme::font_control()))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::text_dim())
                            .child("Breakdown"),
                    )
                    .child(
                        div()
                            .text_size(px(theme::font_micro()))
                            .text_color(theme::text_muted())
                            .child(plural(plan.rows.len(), "harness step")),
                    )
                    .test_support(),
            )
            .into_any_element()
    }

    /// Keep the seeded title/slug fields, the shown folder and readiness in
    /// step with the request and the selected path-backed sources.
    ///
    /// A field a person has not edited follows the derivation again on every
    /// change; once edited, it keeps what they typed and the preview resolves
    /// it through the same blank/unsafe fallback Create uses. Programmatic
    /// seeding uses `set_value`, which emits no Change, so it never marks a
    /// field as edited.
    fn refresh_new_run_identity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.new_run.as_ref() else {
            return;
        };
        let request_entity = form.request.clone();
        let title_entity = form.title_field.clone();
        let slug_entity = form.slug_field.clone();
        let scratch = form.scratch.clone();
        let title_edited = form.title_edited;
        let slug_edited = form.slug_edited;
        let request = request_entity.read(cx).value().to_string();
        let sources = form.path_sources();
        let ready = ready(&request, &sources);
        let derived_title = if ready {
            title_for_request_or_sources(&request, &sources)
        } else {
            String::new()
        };

        // Seed the title field while it still follows the request/source.
        if !title_edited {
            let current = title_entity.read(cx).value().to_string();
            if current != derived_title {
                title_entity.update(cx, |state, cx| {
                    state.set_value(derived_title.clone(), window, cx);
                });
            }
        }
        let title_text = title_entity.read(cx).value().to_string();
        let title_naming = title_edited.then_some(title_text.as_str());

        // Seed the slug field from the effective title while it follows it.
        if !slug_edited {
            let desired_slug = if ready {
                resolve_identity(
                    &scratch,
                    &request,
                    &sources,
                    RunNaming {
                        title: title_naming,
                        slug: None,
                    },
                )
                .slug
            } else {
                String::new()
            };
            let current = slug_entity.read(cx).value().to_string();
            if current != desired_slug {
                slug_entity.update(cx, |state, cx| {
                    state.set_value(desired_slug.clone(), window, cx);
                });
            }
        }
        let slug_text = slug_entity.read(cx).value().to_string();
        let slug_naming = slug_edited.then_some(slug_text.as_str());
        let slug = if ready {
            resolve_identity(
                &scratch,
                &request,
                &sources,
                RunNaming {
                    title: title_naming,
                    slug: slug_naming,
                },
            )
            .slug
        } else {
            String::new()
        };
        if let Some(form) = self.new_run.as_mut() {
            form.ready = ready;
            form.slug = slug;
        }
    }

    /// Attach `paths` to the open request, reading each one off the UI thread.
    ///
    /// The names already on the page go into the read, so two files with the
    /// same base name land as `shot.png` and `shot-2.png` in attach order. A
    /// 10 MiB file must not stall a frame, so the reads run on the background
    /// executor and only the outcomes come back to the page; the page may have
    /// closed by then, and then nothing is adopted.
    pub(crate) fn attach_new_run_paths(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = self.new_run.as_ref() else {
            return;
        };
        let form_id = form.id;
        let taken: Vec<String> = form
            .sources
            .iter()
            .map(|source| source.attachment.name.clone())
            .collect();
        cx.spawn_in(window, async move |this, cx| {
            let outcomes = cx
                .background_executor()
                .spawn(async move {
                    let mut outcomes = Vec::with_capacity(paths.len());
                    let mut taken = taken;
                    for path in paths {
                        let outcome = Source::local(&path).and_then(|source| {
                            let attachment = source.read(&taken)?;
                            Ok((source, attachment))
                        });
                        if let Ok((_, attachment)) = &outcome {
                            taken.push(attachment.name.clone());
                        }
                        outcomes.push(outcome);
                    }
                    outcomes
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.adopt_new_run_sources(form_id, outcomes, window, cx)
            });
        })
        .detach();
    }

    /// Take the reads [`attach_new_run_paths`] finished: the files that landed
    /// join the sources in order, duplicates are ignored, and the refusals
    /// become the page's message.
    fn adopt_new_run_sources(
        &mut self,
        form_id: u64,
        outcomes: Vec<Result<(Source, Attachment), String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = self.new_run.as_mut() else {
            return;
        };
        if form.id != form_id {
            // The read belonged to a page that has since closed or been
            // replaced; a new request must not receive another one's files.
            return;
        }
        let mut refusals = Vec::new();
        for outcome in outcomes {
            match outcome {
                Ok((source, attachment)) => {
                    if form.sources.iter().any(|existing| {
                        existing.source.as_ref().is_some_and(|s| s.same_as(&source))
                    }) {
                        continue;
                    }
                    form.push_source(Some(source), attachment);
                }
                Err(refusal) => refusals.push(refusal),
            }
        }
        form.error = (!refusals.is_empty()).then(|| refusals.join(" "));
        self.refresh_new_run_identity(window, cx);
        cx.notify();
    }

    /// Open the platform's file picker and attach what it returns.
    pub(crate) fn pick_new_run_attachments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach files".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = task.await {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.attach_new_run_paths(paths, window, cx)
                });
            }
        })
        .detach();
    }

    /// Attach an image pasted into the request.
    ///
    /// The bytes are kept as they arrived — a pasted PNG is written into the
    /// issue folder exactly as the clipboard held it — and the name counts the
    /// page, so a second paste lands as `paste-2.png` even after one was
    /// removed. A closed page adopts nothing: the paste was for a request that
    /// no longer exists.
    fn attach_new_run_image(
        &mut self,
        bytes: Vec<u8>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if bytes.len() > MAX_ATTACHMENT_BYTES as usize {
            if let Some(form) = self.new_run.as_mut() {
                form.error =
                    Some("The pasted image is over 10 MB, so it was not attached.".to_owned());
                cx.notify();
            }
            return;
        }
        let Some(form) = self.new_run.as_mut() else {
            return;
        };
        let taken: Vec<String> = form
            .sources
            .iter()
            .map(|source| source.attachment.name.clone())
            .collect();
        form.paste_count = form.paste_count.saturating_add(1);
        let name = unique_attachment_name(&taken, &format!("paste-{}.png", form.paste_count));
        let image = warpui_kit_core::decode_png_render(&bytes);
        form.push_source(
            None,
            Attachment {
                name,
                mime: "image/png",
                bytes: Arc::new(bytes),
                image,
            },
        );
        form.error = None;
        self.refresh_new_run_identity(window, cx);
        cx.notify();
    }

    /// Take one source back out; removing the selected tab picks a remaining
    /// source, or the empty state when none is left.
    fn remove_new_run_source(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.new_run.as_mut() else {
            return;
        };
        let Some(index) = form
            .sources
            .iter()
            .position(|source| source.attachment.name == name)
        else {
            return;
        };
        form.sources.remove(index);
        form.selected = if form.sources.is_empty() {
            None
        } else {
            match form.selected {
                None => Some(0),
                Some(selected) if selected == index => Some(index.min(form.sources.len() - 1)),
                Some(selected) if selected > index => Some(selected - 1),
                Some(selected) => Some(selected.min(form.sources.len() - 1)),
            }
        };
        self.refresh_new_run_identity(window, cx);
        cx.notify();
    }

    fn select_new_run_source(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(form) = self.new_run.as_mut() else {
            return;
        };
        let Some(index) = form
            .sources
            .iter()
            .position(|source| source.attachment.name == name)
        else {
            return;
        };
        if form.selected != Some(index) {
            form.selected = Some(index);
            cx.notify();
        }
    }

    /// Add the repository document `label` from the current repository, once.
    fn add_new_run_document(&mut self, label: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.new_run.as_ref() else {
            return;
        };
        let Some(source) = form
            .documents
            .iter()
            .find(|document| document.label() == label)
            .cloned()
        else {
            return;
        };
        if let Some(index) = form.sources.iter().position(|existing| {
            existing
                .source
                .as_ref()
                .is_some_and(|selected| selected.same_as(&source))
        }) {
            if let Some(form) = self.new_run.as_mut() {
                form.selected = Some(index);
                form.error = None;
            }
            cx.notify();
            return;
        }
        let taken: Vec<String> = form
            .sources
            .iter()
            .map(|existing| existing.attachment.name.clone())
            .collect();
        match source.read(&taken) {
            Ok(attachment) => {
                if let Some(form) = self.new_run.as_mut() {
                    form.push_source(Some(source), attachment);
                    form.error = None;
                }
                self.refresh_new_run_identity(window, cx);
                cx.notify();
            }
            Err(error) => {
                if let Some(form) = self.new_run.as_mut() {
                    form.error = Some(error);
                }
                cx.notify();
            }
        }
    }

    /// Whether the form can create: a configured repository and a prompt or a
    /// path-backed source, the very rule the pure layer applies, plus a flow
    /// the scan resolves to pin. A run without a flow cannot start.
    fn new_run_can_create(&self, request: &str) -> bool {
        let Some(form) = self.new_run.as_ref() else {
            return false;
        };
        let configured = self
            .settings
            .repos
            .iter()
            .any(|repo| store::same_path(repo, &form.repo));
        configured
            && ready(request, &form.path_sources())
            && self.new_run_flow_for_create(form).is_some()
            && crate::ui::preflight::new_run_create_preflight_blocker(form.preflight.as_ref())
                .is_none()
    }

    /// Leave the New run page for `repo`'s flow view, where the manual
    /// **Create from default menu** route and the New flow composer live. The
    /// page already pushed the view it replaced, so closing it consumes that
    /// entry and opening the repository adds the Repos stop on top.
    fn open_flows_from_new_run(
        &mut self,
        repo: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.new_run.is_some() {
            self.close_new_run(window, cx);
        }
        self.open_repo_flows(repo, window, cx);
    }

    /// Leave the New run page for the existing manual first-flow path: the
    /// flow-scoped editor on the legacy slot carrying the shipped default
    /// menu. No Agent session is involved and nothing is written until Save.
    fn open_example_flow_from_new_run(
        &mut self,
        repo: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.new_run.is_some() {
            self.close_new_run(window, cx);
        }
        self.open_default_menu_editor(repo, window, cx);
    }

    /// Close the open document picker without leaving the page; returns false
    /// when no picker was open.
    fn close_new_run_document_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(form) = self.new_run.as_ref() else {
            return false;
        };
        let picker = form.document_picker.clone();
        if !picker.read(cx).is_open() {
            return false;
        }
        picker.update(cx, |picker, cx| {
            picker.dismiss(cx);
        });
        if let Some(form) = self.new_run.as_ref() {
            let focus = form.request.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
        cx.notify();
        true
    }

    /// Keep the document picker's row data in step with this frame's form.
    fn update_new_run_document_rows(&self) {
        let Some(form) = self.new_run.as_ref() else {
            return;
        };
        let rows: Vec<NewRunDocumentRow> = form
            .documents
            .iter()
            .map(|document| NewRunDocumentRow {
                label: document.label().to_owned(),
                title: document.title().to_owned(),
                selected: form.sources.iter().any(|source| {
                    source
                        .source
                        .as_ref()
                        .is_some_and(|selected| selected.same_as(document))
                }),
            })
            .collect();
        *form.document_rows.borrow_mut() = rows;
    }

    /// Build and keep the Markdown preview editor for the selected source.
    fn ensure_new_run_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.new_run.as_ref() else {
            return;
        };
        let Some(source) = form.selected_source() else {
            if let Some(form) = self.new_run.as_mut() {
                form.preview = None;
            }
            return;
        };
        let kind = source_preview::preview_kind(&source.attachment);
        if kind != PreviewKind::Markdown {
            if let Some(form) = self.new_run.as_mut() {
                form.preview = None;
            }
            return;
        }
        let Some(text) = source_preview::markdown_text(&source.attachment) else {
            if let Some(form) = self.new_run.as_mut() {
                form.preview = None;
            }
            return;
        };
        let key = format!("{}:{}:{}", source.id, kind.key(), text.len());
        // A Markdown source may link images relative to where it came from;
        // resolve them from that folder while it is previewed here.
        let base_dir = source
            .source
            .as_ref()
            .and_then(|origin| origin.path().parent())
            .map(Path::to_path_buf);
        let needs_new = form
            .preview
            .as_ref()
            .is_none_or(|preview| preview.key != key);
        if !needs_new {
            return;
        }
        let editor = warpui_kit_markdown::read_only_document(SharedString::from(text), window, cx);
        if let Some(dir) = base_dir {
            editor.update(cx, |state, cx| state.set_base_dir(Some(dir), cx));
        }
        if let Some(form) = self.new_run.as_mut() {
            form.preview = Some(PreviewDoc { key, editor });
        }
    }

    /// Write the issue folder, then ask for the scan that lands it on the
    /// board. The window opens the new run when that scan adopts it, so the
    /// person sees the row and its Start run rather than a page that vanished.
    pub(crate) fn create_new_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.new_run.as_ref() else {
            return;
        };
        let repo = form.repo.clone();
        let request = form.request.read(cx).value().to_string();
        let sources = form.path_sources();
        let attachments = form.pasted_attachments();
        let title_text = form.title_field.read(cx).value().to_string();
        let slug_text = form.slug_field.read(cx).value().to_string();
        let naming = RunNaming {
            title: form.title_edited.then_some(title_text.as_str()),
            slug: form.slug_edited.then_some(slug_text.as_str()),
        };
        if !self.new_run_can_create(&request) {
            return;
        }
        let flow = self.new_run_flow_for_create(form);
        debug_assert!(
            flow.is_some(),
            "create is armed only when a flow resolves to pin"
        );
        match create_issue_with_naming(
            &repo,
            &request,
            &attachments,
            &sources,
            flow.as_deref(),
            RunEffort {
                tier: form.effort_choice.as_deref(),
                catalog: &self.settings.catalog,
            },
            naming,
        ) {
            Ok(key) => {
                self.pending_run = Some(key);
                self.new_run = None;
                // a new run is always in Triage; a filter that hides it would
                // hide the thing the person just asked for
                self.filter = crate::store::RunFilter::All;
                self.refresh_now(cx);
                window.focus(&self.board_focus, cx);
                cx.notify();
            }
            Err(error) => {
                if let Some(form) = self.new_run.as_mut() {
                    form.error = Some(error);
                }
                cx.notify();
            }
        }
    }

    /// Refresh the page's read-only preflight when the repository, the
    /// selected flow or the scanned flow set moved. The report is the same
    /// collected doctor the CLI prints. `doctor` runs git subprocesses, so the
    /// compute goes to the background executor; render keeps the last
    /// completed report and never waits on git, and GPUI's test executor drives
    /// this task to completion under `run_until_parked`.
    fn refresh_new_run_preflight(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.new_run.as_ref() else {
            return;
        };
        let form_id = form.id;
        let repo = form.repo.clone();
        let flow = self
            .new_run_flow_choices(&repo)
            .and_then(|choices| match &form.flow_choice {
                NewRunFlowChoice::Default => choices.default.clone(),
                NewRunFlowChoice::Selected(id) => choices
                    .options
                    .iter()
                    .any(|o| &o.id == id)
                    .then(|| id.clone()),
            });
        let view = self.new_run_repo_view(&repo);
        let dirty = view.is_some_and(|view| view.dirty);
        let driver = view.and_then(|view| view.driver.clone());
        let flows: Vec<crate::ui::preflight::FlowSignature> = view
            .map(|view| {
                view.flows
                    .iter()
                    .map(|flow| {
                        (
                            flow.id.clone(),
                            flow.revision,
                            flow.is_valid(),
                            flow.problem.clone(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let key =
            crate::ui::preflight::new_run_preflight_key(&repo, flow.clone(), dirty, driver, flows);
        if form.preflight_key.as_ref() == Some(&key) {
            return;
        }
        if let Some(form) = self.new_run.as_mut() {
            // Claim this key before spawning so repeated renders do not queue
            // duplicate doctor runs; a newer key supersedes the result.
            form.preflight_key = Some(key.clone());
        }
        let background_repo = key.repo.clone();
        let background_flow = key.flow.clone();
        cx.spawn(async move |this, cx| {
            let report = cx
                .background_executor()
                .spawn(async move {
                    warp_flow_core::doctor::doctor_with_flow(
                        &background_repo,
                        background_flow.as_deref(),
                    )
                })
                .await;
            this.update(cx, |this, cx| {
                if let Some(form) = this.new_run.as_mut()
                    && form.id == form_id
                    && form.preflight_key.as_ref() == Some(&key)
                {
                    form.preflight = Some(report);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// The page itself: header with Back to runs, title/subtitle, Cancel and
    /// Create run; the request and context on the left and the Sources tabs
    /// with the large preview on the right.
    pub(crate) fn render_new_run(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.ensure_new_run_preview(window, cx);
        self.update_new_run_document_rows();
        self.refresh_new_run_preflight(cx);
        let Some(form) = self.new_run.as_ref() else {
            return div().into_any_element();
        };
        let request = form.request.clone();
        let request_value = request.read(cx).value().to_string();
        let path_sources = form.path_sources();
        let armed = self.new_run_can_create(&request_value);
        let request_ready = ready(&request_value, &path_sources);
        let flow_ready = self.new_run_flow_for_create(form).is_some();
        let folder = if !request_ready {
            ".scratch/…".to_owned()
        } else {
            format!(".scratch/{}", form.slug)
        };
        let repo_configured = self
            .settings
            .repos
            .iter()
            .any(|repo| store::same_path(repo, &form.repo));
        let checkout_dirty = self
            .new_run_repo_view(&form.repo)
            .is_some_and(|view| view.dirty);
        let settings_open = form.settings_open;
        let flow_section = if settings_open {
            Some((
                self.render_new_run_flow(form, cx),
                self.render_new_run_run_setting(form, cx),
            ))
        } else {
            None
        };
        let flow_callout = if settings_open {
            None
        } else {
            self.render_new_run_flow_callout(form, cx)
        };
        let settings_summary = self.render_new_run_settings_summary(form, cx);
        let identity_fields = self.render_new_run_identity_fields(form, window, cx);
        let preflight_band = form.preflight.as_ref().and_then(|report| {
            crate::ui::preflight::render_band(
                report,
                "flow-new-run-preflight",
                "Preflight",
                crate::ui::preflight::NEW_RUN_SKIP,
            )
        });
        let checklist = (!armed).then(|| {
            run_help::first_run_checklist(ChecklistState {
                repo_configured,
                request_ready,
                flow_ready,
            })
        });

        let header = div()
            .debug_selector(|| "flow-new-run-head".into())
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(2.))
            .px(px(theme::scaled(shell::DETAIL_PADDING)))
            .pt(px(16.))
            .pb(px(12.))
            .border_b_1()
            .border_color(theme::hairline())
            .bg(theme::panel())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .child(div().debug_selector(|| "flow-new-run-back".into()).child(
                        controls::button(
                            "flow-new-run-back-btn",
                            "Back to runs",
                            controls::BtnKind::Chip,
                            theme::accent(),
                            theme::font_control(),
                            true,
                            cx.listener(|this, _, window, cx| this.close_new_run(window, cx)),
                        ),
                    ))
                    .child(
                        div()
                            .debug_selector(|| "flow-new-run-title".into())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(theme::font_screen_title()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child("New run"),
                    )
                    .child(div().debug_selector(|| "flow-new-run-cancel".into()).child(
                        controls::button(
                            "flow-new-run-cancel-btn",
                            "Cancel",
                            controls::BtnKind::Chip,
                            theme::accent(),
                            theme::font_control(),
                            true,
                            cx.listener(|this, _, window, cx| this.close_new_run(window, cx)),
                        ),
                    ))
                    .child(div().debug_selector(|| "flow-new-run-create".into()).child(
                        controls::button(
                            "flow-new-run-create-btn",
                            "Create run",
                            controls::BtnKind::Primary(theme::on_accent()),
                            theme::accent(),
                            theme::font_control(),
                            armed,
                            cx.listener(|this, _, window, cx| this.create_new_run(window, cx)),
                        ),
                    )),
            )
            .child(
                div()
                    .debug_selector(|| "flow-new-run-subtitle".into())
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(
                        "Describe what the run should do; attach files or repository documents \
                         as context.",
                    ),
            );

        let request_focus = form.request.read(cx).focus_handle(cx);
        let flow = cx.entity();
        let request_area = field::boxed(
            "flow-new-run-request",
            &request_focus,
            window,
            px(theme::scaled(140.)),
        )
        .min_h(px(0.))
        .flex_col()
        .pt(px(theme::scaled(9.)))
        .pb(px(theme::scaled(9.)))
        .px(px(theme::scaled(6.)))
        .child(
            // `field::area` exposes no paste hook, so the request is the same
            // public pieces: the design's box and the chrome-less editor.
            field::bare_area(&request).h_full().on_paste(
                move |item: &gpui::ClipboardItem, window, cx| {
                    for entry in item.entries() {
                        match entry {
                            gpui::ClipboardEntry::Image(image) => {
                                let bytes = image.bytes.clone();
                                flow.update(cx, |this, cx| {
                                    this.attach_new_run_image(bytes, window, cx);
                                });
                                return true;
                            }
                            gpui::ClipboardEntry::ExternalPaths(paths) => {
                                let paths = paths.paths().to_vec();
                                flow.update(cx, |this, cx| {
                                    this.attach_new_run_paths(paths, window, cx);
                                });
                                return true;
                            }
                            gpui::ClipboardEntry::String(_) => {}
                        }
                    }
                    false
                },
            ),
        );

        let picker_element = form.document_picker.clone().into_any_element();
        let mut left_content = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .flex_shrink_0()
            .w_full()
            .min_w_0()
            .child(label("Request"))
            .child(request_area)
            .child(identity_fields)
            .child(label("Repository"))
            .child(self.new_run_repositories(&form.repo, cx))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(
                        div()
                            .debug_selector(|| "flow-new-run-branch".into())
                            .font_family(theme::code_font())
                            .child(new_run_branch_label(form.preflight.as_ref())),
                    )
                    .when(!repo_configured, |row| {
                        row.child(
                            div()
                                .text_color(theme::DANGER)
                                .child("Add a repository first."),
                        )
                    }),
            )
            .when(checkout_dirty, |column| {
                column.child(
                    div()
                        .id("flow-new-run-dirty")
                        .debug_selector(|| "flow-new-run-dirty".into())
                        .role(gpui::Role::Status)
                        .aria_label(
                            "Uncommitted changes in this checkout: Start and Resume refuse a \
                             dirty tree outside .scratch/ until they are committed or stashed.",
                        )
                        .test_support()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .rounded(px(6.))
                        .bg(theme::well())
                        .border_1()
                        .border_color(theme::hairline())
                        .px(px(8.))
                        .py(px(6.))
                        .text_size(px(theme::font_sub()))
                        .text_color(theme::WARN)
                        .whitespace_normal()
                        .child(
                            "Uncommitted changes in this checkout: Start and Resume refuse a \
                             dirty tree outside .scratch/ until they are committed or stashed.",
                        ),
                )
            })
            .child(settings_summary)
            .when_some(flow_section, |column, (flow, run_setting)| {
                column.child(flow).child(run_setting)
            })
            .when_some(flow_callout, |column, callout| column.child(callout))
            .when_some(preflight_band, |column, band| column.child(band))
            .child(label("Context"))
            .child(
                div()
                    .debug_selector(|| "flow-new-run-context".into())
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(div().debug_selector(|| "flow-new-run-attach".into()).child(
                        controls::button(
                            "flow-new-run-attach-btn",
                            "Attach file",
                            controls::BtnKind::Chip,
                            theme::accent(),
                            theme::font_control(),
                            true,
                            cx.listener(|this, _, window, cx| {
                                this.pick_new_run_attachments(window, cx)
                            }),
                        ),
                    ))
                    .child(
                        div()
                            .w(px(theme::scaled(240.)))
                            .min_w_0()
                            .child(picker_element),
                    ),
            )
            .child(
                div()
                    .debug_selector(|| "flow-new-run-triage-note".into())
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(6.))
                    .bg(theme::well())
                    .border_1()
                    .border_color(theme::hairline())
                    .px(px(8.))
                    .py(px(6.))
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_dim())
                    .child(icon(
                        "icons/icon-info.svg",
                        px(theme::icon_tiny()),
                        theme::text_muted(),
                    ))
                    .child("The run starts in Triage. Nothing executes until you press Start"),
            )
            .child(
                div()
                    .debug_selector(|| "flow-new-run-folder".into())
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .text_color(theme::text_muted())
                    .child(folder),
            );
        if let Some(error) = form.error.clone() {
            left_content = left_content.child(
                div()
                    .debug_selector(|| "flow-new-run-error".into())
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::DANGER)
                    .child(error),
            );
        }
        let left = div()
            .id("flow-new-run-left-scroll")
            .debug_selector(|| "flow-new-run-left".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(theme::scaled(shell::DETAIL_PADDING)))
            .child(left_content);

        let mut right = div()
            .debug_selector(|| "flow-new-run-sources".into())
            .flex()
            .flex_col()
            .gap(px(10.))
            .flex_1()
            .min_w_0()
            .min_h_0()
            .border_l_1()
            .border_color(theme::hairline())
            .bg(theme::panel())
            .p(px(theme::scaled(shell::DETAIL_PADDING)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(label("Sources"))
                    .child(
                        div()
                            .debug_selector(|| "flow-new-run-source-count".into())
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_muted())
                            .child(plural(form.sources.len(), "source")),
                    ),
            );

        if form.sources.is_empty() {
            right = right.child(
                div()
                    .id("flow-new-run-sources-empty")
                    .debug_selector(|| "flow-new-run-sources-empty".into())
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .flex_1()
                    .min_h_0()
                    .justify_center()
                    .items_center()
                    .overflow_y_scroll()
                    .p(px(24.))
                    .child(
                        div()
                            .text_size(px(theme::font_heading()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child("No sources yet"),
                    )
                    .child(
                        div()
                            .max_w(px(360.))
                            .text_center()
                            .text_size(px(theme::font_body()))
                            .text_color(theme::text_dim())
                            .child(
                                "Pick a file or repository document to preview it here. A typed \
                                prompt alone is enough to create a run.",
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .pt(px(12.))
                            .when_some(checklist, |column, checklist| column.child(checklist))
                            .child(run_help::how_runs_work()),
                    ),
            );
        } else {
            let mut tabs = div()
                .debug_selector(|| "flow-new-run-source-tabs".into())
                .flex()
                .flex_wrap()
                .gap(px(4.));
            for (index, source) in form.sources.iter().enumerate() {
                let name = source.attachment.name.clone();
                let tab_name = name.clone();
                let label = source.label().to_owned();
                let selected = form.selected == Some(index);
                let tab_selector = format!("flow-new-run-source-tab-{name}");
                let remove_selector = format!("flow-new-run-source-remove-{name}");
                let remove_name = name.clone();
                let tab_debug = tab_selector.clone();
                let remove_debug = remove_selector.clone();
                tabs = tabs.child(
                    div()
                        .id(SharedString::from(tab_selector.clone()))
                        .debug_selector(move || tab_debug.clone())
                        .a11y_tab(label.clone(), selected)
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .h(px(30.))
                        .px(px(8.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(if selected {
                            theme::accent()
                        } else {
                            theme::hairline()
                        })
                        .bg(if selected {
                            theme::raised()
                        } else {
                            theme::panel()
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_new_run_source(&tab_name, cx)
                        }))
                        .child(
                            div()
                                .min_w_0()
                                .max_w(px(180.))
                                .truncate()
                                .text_size(px(theme::font_sub()))
                                .text_color(theme::text_dim())
                                .child(label),
                        )
                        .child(
                            div()
                                .id(SharedString::from(remove_selector.clone()))
                                .debug_selector(move || remove_debug.clone())
                                .role(gpui::Role::Button)
                                .aria_label(format!("Remove source {name}"))
                                .cursor_pointer()
                                .p(px(2.))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.remove_new_run_source(&remove_name, window, cx);
                                }))
                                .child(icon(
                                    "icons/icon-close.svg",
                                    px(theme::icon_tiny()),
                                    theme::text_muted(),
                                )),
                        ),
                );
            }
            right = right.child(tabs);

            let preview = if let Some(source) = form.selected_source() {
                let kind = source_preview::preview_kind(&source.attachment);
                let meta = div()
                    .debug_selector(|| "flow-new-run-preview-meta".into())
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(theme::font_sub()))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::text_dim())
                            .child(source.label().to_owned()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_muted())
                            .child(source_preview::meta_text(&source.attachment)),
                    );
                let editor = form.preview.as_ref().map(|preview| &preview.editor);
                div()
                    .id("flow-new-run-preview-scroll")
                    .debug_selector(|| "flow-new-run-preview".into())
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(meta)
                    .child(source_preview::render(&source.attachment, kind, editor, cx))
                    .into_any_element()
            } else {
                div()
                    .debug_selector(|| "flow-new-run-sources-empty".into())
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .flex_1()
                    .min_h_0()
                    .justify_center()
                    .items_center()
                    .p(px(24.))
                    .child(
                        div()
                            .text_size(px(theme::font_heading()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child("No sources yet"),
                    )
                    .child(
                        div()
                            .max_w(px(360.))
                            .text_center()
                            .text_size(px(theme::font_body()))
                            .text_color(theme::text_dim())
                            .child(
                                "Pick a file or repository document to preview it here. A typed \
                                 prompt alone is enough to create a run.",
                            ),
                    )
                    .into_any_element()
            };
            right = right.child(preview);
        }

        div()
            .id("flow-new-run")
            .debug_selector(|| "flow-new-run".into())
            .aria_label("New run")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(theme::panel())
            .on_drop(
                cx.listener(|this, paths: &gpui::ExternalPaths, window, cx| {
                    this.attach_new_run_paths(paths.paths().to_vec(), window, cx)
                }),
            )
            .drag_over::<gpui::ExternalPaths>(|style, _, _, _| style.border_color(theme::accent()))
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    if this.close_new_run_document_picker(window, cx) {
                        cx.stop_propagation();
                        return;
                    }
                    this.close_new_run(window, cx);
                    cx.stop_propagation();
                } else if event.keystroke.key == "enter"
                    && (event.keystroke.modifiers.control || event.keystroke.modifiers.platform)
                {
                    this.create_new_run(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(header)
            .child(
                div()
                    .id("flow-new-run-body")
                    .debug_selector(|| "flow-new-run-body".into())
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .child(left)
                    .child(right),
            )
            .into_any_element()
    }

    /// The strip's source attachment names in order, for the headless probe.
    #[doc(hidden)]
    pub fn new_run_attachments_for_probe(&self) -> Vec<String> {
        self.new_run
            .as_ref()
            .map(|form| {
                form.sources
                    .iter()
                    .map(|source| source.attachment.name.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The selected sources' visible labels (relative paths for repository
    /// documents), for the headless probe.
    #[doc(hidden)]
    pub fn new_run_source_labels_for_probe(&self) -> Vec<String> {
        self.new_run
            .as_ref()
            .map(|form| {
                form.sources
                    .iter()
                    .map(|source| source.label().to_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The selected source's attachment name, for the headless probe.
    #[doc(hidden)]
    pub fn new_run_selected_source_for_probe(&self) -> Option<String> {
        self.new_run
            .as_ref()
            .and_then(|form| form.selected_source())
            .map(|source| source.attachment.name.clone())
    }

    /// The request's text, for the paste probe: a pasted image must not land in
    /// the field as text.
    #[doc(hidden)]
    pub fn new_run_request_for_probe(&self, cx: &gpui::App) -> Option<String> {
        self.new_run
            .as_ref()
            .map(|form| form.request.read(cx).value().to_string())
    }

    /// The repository the page will file into, for the headless probe.
    #[doc(hidden)]
    pub fn new_run_repo_for_probe(&self) -> Option<PathBuf> {
        self.new_run.as_ref().map(|form| form.repo.clone())
    }

    /// The raw text in the optional title field, for the headless probe.
    #[doc(hidden)]
    pub fn new_run_title_for_probe(&self, cx: &gpui::App) -> Option<String> {
        self.new_run
            .as_ref()
            .map(|form| form.title_field.read(cx).value().to_string())
    }

    /// The raw text in the optional slug field, for the headless probe.
    #[doc(hidden)]
    pub fn new_run_slug_field_for_probe(&self, cx: &gpui::App) -> Option<String> {
        self.new_run
            .as_ref()
            .map(|form| form.slug_field.read(cx).value().to_string())
    }

    /// The title the page would write into `spec.md` right now, for the
    /// headless probe: the typed title, else the derived one.
    #[doc(hidden)]
    pub fn new_run_resolved_title_for_probe(&self, cx: &gpui::App) -> Option<String> {
        let form = self.new_run.as_ref()?;
        let request = form.request.read(cx).value().to_string();
        let sources = form.path_sources();
        if !ready(&request, &sources) {
            return None;
        }
        let title_text = form.title_field.read(cx).value().to_string();
        Some(
            resolve_identity(
                &form.scratch,
                &request,
                &sources,
                RunNaming {
                    title: form.title_edited.then_some(title_text.as_str()),
                    slug: None,
                },
            )
            .title,
        )
    }

    /// Whether the Flow + Run Setting disclosure is open, for the headless
    /// probe.
    #[doc(hidden)]
    pub fn new_run_settings_open_for_probe(&self) -> bool {
        self.new_run.as_ref().is_some_and(|form| form.settings_open)
    }

    /// The compact Flow + Run Setting summary text, for the headless probe.
    #[doc(hidden)]
    pub fn new_run_settings_summary_for_probe(&self) -> Option<String> {
        let form = self.new_run.as_ref()?;
        Some(self.new_run_settings_summary(form))
    }

    /// The usable flow ids the Flow choice lists for the page's repository,
    /// in shown order, for the headless probe.
    #[doc(hidden)]
    pub fn new_run_flow_options_for_probe(&self) -> Vec<String> {
        self.new_run
            .as_ref()
            .and_then(|form| self.new_run_flow_choices(&form.repo))
            .map(|choices| {
                choices
                    .options
                    .into_iter()
                    .map(|option| option.id)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The flow the page currently shows as selected, for the headless probe.
    #[doc(hidden)]
    pub fn new_run_selected_flow_for_probe(&self) -> Option<String> {
        let form = self.new_run.as_ref()?;
        let choices = self.new_run_flow_choices(&form.repo)?;
        self.effective_new_run_flow(form, &choices)
    }

    /// The Flow section's honest note, empty-state or unavailable message, for
    /// the headless probe.
    #[doc(hidden)]
    pub fn new_run_flow_note_for_probe(&self) -> Option<String> {
        let form = self.new_run.as_ref()?;
        let choices = self.new_run_flow_choices(&form.repo)?;
        if let Some(message) = choices.unavailable_message() {
            return Some(message);
        }
        if !choices.has_flows {
            return Some(NO_FLOW_MESSAGE.to_owned());
        }
        choices.note(form.flow_choice.id())
    }

    /// The folder line the page shows, for the headless probe.
    #[doc(hidden)]
    pub fn new_run_folder_for_probe(&self) -> Option<String> {
        self.new_run.as_ref().map(|form| {
            if form.ready {
                format!(".scratch/{}", form.slug)
            } else {
                ".scratch/…".to_owned()
            }
        })
    }

    /// Whether the form would create right now, for the headless probe.
    #[doc(hidden)]
    pub fn new_run_ready_for_probe(&self, cx: &gpui::App) -> bool {
        let Some(form) = self.new_run.as_ref() else {
            return false;
        };
        let request = form.request.read(cx).value().to_string();
        self.new_run_can_create(&request)
    }

    /// The selected source's preview kind, for the headless probe.
    #[doc(hidden)]
    pub fn new_run_preview_kind_for_probe(&self) -> Option<&'static str> {
        self.new_run
            .as_ref()
            .and_then(|form| form.selected_source())
            .map(|source| source_preview::preview_kind(&source.attachment).key())
    }

    /// The selected source's rendered text content, for the headless probe.
    #[doc(hidden)]
    pub fn new_run_preview_text_for_probe(&self) -> Option<String> {
        let source = self.new_run.as_ref()?.selected_source()?;
        match source_preview::preview_kind(&source.attachment) {
            PreviewKind::Markdown => source_preview::markdown_text(&source.attachment),
            PreviewKind::Text => source_preview::utf8_text(&source.attachment),
            PreviewKind::Image | PreviewKind::Notice => None,
        }
    }

    /// The notice text for an unknown/binary source, for the headless probe.
    #[doc(hidden)]
    pub fn new_run_preview_notice_for_probe(&self) -> Option<String> {
        let source = self.new_run.as_ref()?.selected_source()?;
        (source_preview::preview_kind(&source.attachment) == PreviewKind::Notice)
            .then(|| source_preview::notice_text(&source.attachment))
    }

    /// Whether the Markdown preview editor is read-only, for the headless probe.
    #[doc(hidden)]
    pub fn new_run_preview_read_only_for_probe(&self, cx: &gpui::App) -> bool {
        self.new_run
            .as_ref()
            .and_then(|form| form.preview.as_ref())
            .is_some_and(|preview| preview.editor.read(cx).read_only())
    }

    /// The real repository documents the picker offers, for the headless probe.
    #[doc(hidden)]
    pub fn new_run_document_labels_for_probe(&self) -> Vec<String> {
        self.new_run
            .as_ref()
            .map(|form| {
                form.documents
                    .iter()
                    .map(|document| document.label().to_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The picker's document rows with their checked state, for the headless
    /// probe.
    #[doc(hidden)]
    pub fn new_run_document_rows_for_probe(&self) -> Vec<(String, bool)> {
        self.new_run
            .as_ref()
            .map(|form| {
                form.documents
                    .iter()
                    .map(|document| {
                        let selected = form.sources.iter().any(|source| {
                            source
                                .source
                                .as_ref()
                                .is_some_and(|selected| selected.same_as(document))
                        });
                        (document.label().to_owned(), selected)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The last inline error, for the headless probe.
    #[doc(hidden)]
    pub fn new_run_error_for_probe(&self) -> Option<String> {
        self.new_run.as_ref().and_then(|form| form.error.clone())
    }

    /// The Run Setting plan for the headless probe, or `None` when the section
    /// is disabled.
    #[doc(hidden)]
    pub fn new_run_effort_plan_for_probe(&self) -> Option<EffortPlan> {
        let form = self.new_run.as_ref()?;
        match self.new_run_run_setting(form) {
            RunSetting::Ready(plan) => Some(*plan),
            _ => None,
        }
    }

    /// The Run Setting's disabled message for the headless probe, or `None`
    /// when the plan is ready.
    #[doc(hidden)]
    pub fn new_run_effort_note_for_probe(&self) -> Option<String> {
        let form = self.new_run.as_ref()?;
        self.new_run_run_setting(form).note()
    }

    /// The flow ladder the Run Setting offers, in ascending effort order.
    #[doc(hidden)]
    pub fn new_run_effort_ladder_for_probe(&self) -> Vec<String> {
        self.new_run_effort_plan_for_probe()
            .map(|plan| plan.ladder)
            .unwrap_or_default()
    }

    /// The tier the Max effort control starts from.
    #[doc(hidden)]
    pub fn new_run_effort_default_for_probe(&self) -> Option<String> {
        self.new_run_effort_plan_for_probe()
            .map(|plan| plan.default_tier)
    }

    /// The tier the Max effort control is at.
    #[doc(hidden)]
    pub fn new_run_effort_selected_for_probe(&self) -> Option<String> {
        self.new_run_effort_plan_for_probe().map(|plan| plan.tier)
    }

    /// The one-line summary under the Max effort control.
    #[doc(hidden)]
    pub fn new_run_effort_summary_for_probe(&self) -> Option<String> {
        self.new_run_effort_plan_for_probe()
            .map(|plan| effort_summary(&plan))
    }

    /// Every Breakdown row in pipeline order.
    #[doc(hidden)]
    pub fn new_run_effort_rows_for_probe(&self) -> Vec<EffortRow> {
        self.new_run_effort_plan_for_probe()
            .map(|plan| plan.rows)
            .unwrap_or_default()
    }

    /// Whether the Breakdown disclosure is open.
    #[doc(hidden)]
    pub fn new_run_effort_breakdown_open_for_probe(&self) -> bool {
        self.new_run
            .as_ref()
            .is_some_and(|form| form.breakdown_open)
    }

    /// The footnote naming the steps the Breakdown leaves out.
    #[doc(hidden)]
    pub fn new_run_effort_not_listed_for_probe(&self) -> Option<NotListed> {
        self.new_run_effort_plan_for_probe()
            .map(|plan| plan.not_listed)
    }
}

/// The kit picker the Document control is: a filtered list of the chosen
/// repository's real Markdown documents, with already-added sources checked.
fn build_document_picker(
    rows: Rc<RefCell<Vec<NewRunDocumentRow>>>,
    request_focus: FocusHandle,
    owner: WeakEntity<FlowApp>,
    window: &mut Window,
    cx: &mut Context<FlowApp>,
) -> Entity<FilteredPicker> {
    let spec = PickerSpec {
        key: "new-run-document",
        trigger_label: "Document",
        filter_placeholder: "Filter repository documents",
        icons: PICKER_ICONS,
        trigger_icon: Some("icons/icon-file.svg"),
        provider_badge: false,
        refresh: false,
        refresh_label: "",
        stop_trigger_mousedown: true,
        visible_rows: 8,
        selected_accent: true,
        overlay: true,
        anchor: OverlayAnchor::Field,
        trigger_scale: TriggerScale::Compact,
        trigger_rounded_lg: false,
        trigger_min_h: Some(shell::CONTROL_HEIGHT),
        panel_chrome: PanelChrome::Menus,
        trigger_id: Some("flow-new-run-document"),
        panel_id: Some("flow-new-run-document-panel"),
        filter_selector: Some("flow-new-run-document-filter"),
        list_id: Some("flow-new-run-document-list"),
    };
    let pick_owner = owner;
    let data_rows = rows;
    cx.new(move |cx| {
        FilteredPicker::new(
            spec,
            PickerTarget::Callback(Box::new(move |value, window, cx| {
                let value = value.to_owned();
                let _ =
                    pick_owner.update(cx, |app, cx| app.add_new_run_document(&value, window, cx));
                window.focus(&request_focus, cx);
            })),
            Box::new(move |filter, window, _cx| {
                document_picker_data(&data_rows.borrow(), filter, window)
            }),
            window,
            cx,
        )
    })
}

/// One render's worth of the document picker: real rows filtered by the kit
/// picker's search string, already-added documents checked and dimmed.
fn document_picker_data(rows: &[NewRunDocumentRow], filter: &str, _window: &Window) -> PickerData {
    let needle = filter.trim().to_lowercase();
    let mut picker_rows = Vec::new();
    for row in rows {
        if !needle.is_empty()
            && !row.label.to_lowercase().contains(&needle)
            && !row.title.to_lowercase().contains(&needle)
        {
            continue;
        }
        picker_rows.push(PickerRow::Item(PickerItem {
            id: format!("new-run-document-{}", row.label),
            selector: format!("flow-new-run-document-row-{}", row.label),
            value: row.label.clone(),
            label: row.label.clone(),
            selected: row.selected,
            muted: row.selected,
            trailing_delete: None,
        }));
    }
    if picker_rows.is_empty() {
        picker_rows.push(PickerRow::Message {
            id: "new-run-document-empty".into(),
            label: if rows.is_empty() {
                "No repository documents found.".into()
            } else {
                "No documents match this filter.".into()
            },
        });
    }
    let fonts: FontTokens = fonts::active_tokens();
    PickerData {
        body: PickerBody::Rows(picker_rows),
        selected: Selection {
            value: String::new(),
            label: "Document".into(),
            badge: None,
        },
        footer: None,
        fonts,
        accent: theme::accent(),
        show_tooltips: false,
        refreshing: false,
    }
}

/// The Run Setting's one-line summary of what the chosen tier does to the
/// flow.
fn effort_summary(plan: &EffortPlan) -> String {
    let total = plan.rows.len();
    let changed = plan.changed_rows();
    let shifts = match (changed, total) {
        (0, _) => "no step effort changes".to_owned(),
        (1, 1) => "1 harness step shifts".to_owned(),
        (1, _) => format!("1 of {total} harness steps shifts"),
        (count, _) => format!("{count} of {total} harness steps shift"),
    };
    if plan.shift == 0 {
        return format!("At the flow max · {shifts}");
    }
    let tiers = plan.shift.unsigned_abs();
    let direction = if plan.shift > 0 { "above" } else { "below" };
    format!(
        "{tiers} tier{} {direction} the flow max · {shifts}",
        if tiers == 1 { "" } else { "s" }
    )
}

/// The open Breakdown: every enabled harness step, its model, the flow's
/// effort and this run's effort, clamp/gap notes and the not-listed footnote.
fn breakdown_panel(plan: &EffortPlan) -> AnyElement {
    let mut panel = div()
        .debug_selector(|| "flow-new-run-breakdown-panel".into())
        .flex()
        .flex_col()
        .gap(px(6.))
        .rounded(px(6.))
        .border_1()
        .border_color(theme::hairline())
        .bg(theme::well())
        .p(px(8.))
        .child(
            div()
                .debug_selector(|| "flow-new-run-breakdown-head".into())
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .pb(px(4.))
                .border_b_1()
                .border_color(theme::hairline())
                .child(breakdown_head_cell("Step", EFFORT_STEP_WIDTH))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(theme::font_micro()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text_muted())
                        .child("Model"),
                )
                .child(breakdown_head_cell("Flow", EFFORT_COLUMN_WIDTH))
                .child(breakdown_head_cell("Run", EFFORT_COLUMN_WIDTH)),
        );
    for row in &plan.rows {
        panel = panel.child(effort_row(row));
    }
    if let Some(footnote) = plan.not_listed.footnote() {
        panel = panel.child(
            div()
                .debug_selector(|| "flow-new-run-breakdown-footnote".into())
                .pt(px(4.))
                .border_t_1()
                .border_color(theme::hairline())
                .text_size(px(theme::font_micro()))
                .text_color(theme::text_muted())
                .child(footnote),
        );
    }
    panel.into_any_element()
}

/// One Breakdown header cell with a fixed column width.
fn breakdown_head_cell(text: &'static str, width: f32) -> AnyElement {
    div()
        .w(px(width))
        .text_size(px(theme::font_micro()))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text_muted())
        .child(text)
        .into_any_element()
}

/// One Breakdown row: step, model, the flow's effort, this run's effort and
/// any clamp/gap note.
fn effort_row(row: &EffortRow) -> AnyElement {
    let row_selector = format!("flow-new-run-breakdown-row-{}", row.step);
    let flow_selector = format!("flow-new-run-breakdown-flow-{}", row.step);
    let run_selector = format!("flow-new-run-breakdown-run-{}", row.step);
    let note_selector = format!("flow-new-run-breakdown-note-{}", row.step);
    let changed = row.changed();
    let step = row.step.clone();
    let model = row
        .model
        .clone()
        .unwrap_or_else(|| "harness default".to_owned());
    let flow = row
        .flow_effort
        .clone()
        .unwrap_or_else(|| "Model default".to_owned());
    let run = row
        .run_effort
        .clone()
        .unwrap_or_else(|| "Model default".to_owned());
    let notes = row
        .notes
        .iter()
        .map(|note| note.text())
        .collect::<Vec<_>>()
        .join(" · ");

    let mut column = div()
        .debug_selector(move || row_selector.clone())
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .w(px(EFFORT_STEP_WIDTH))
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .truncate()
                                .font_family(theme::code_font())
                                .text_size(px(theme::font_sub()))
                                .text_color(theme::text())
                                .child(step),
                        )
                        .when(row.per_task, |cell| {
                            cell.child(
                                div()
                                    .text_size(px(theme::font_micro()))
                                    .text_color(theme::text_muted())
                                    .child("per task"),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(theme::code_font())
                        .text_size(px(theme::font_micro()))
                        .text_color(theme::text_muted())
                        .child(model),
                )
                .child(
                    div()
                        .debug_selector(move || flow_selector.clone())
                        .w(px(EFFORT_COLUMN_WIDTH))
                        .min_w_0()
                        .truncate()
                        .text_size(px(theme::font_micro()))
                        .text_color(theme::text_muted())
                        .child(flow),
                )
                .child(
                    div()
                        .debug_selector(move || run_selector.clone())
                        .w(px(EFFORT_COLUMN_WIDTH))
                        .min_w_0()
                        .truncate()
                        .font_family(theme::code_font())
                        .text_size(px(theme::font_sub()))
                        .font_weight(if changed {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if changed {
                            theme::text()
                        } else {
                            theme::text_muted()
                        })
                        .child(run),
                ),
        );
    if !notes.is_empty() {
        column = column.child(
            div()
                .debug_selector(move || note_selector.clone())
                .text_size(px(theme::font_micro()))
                .text_color(theme::text_muted())
                .child(notes),
        );
    }
    column.into_any_element()
}

/// One readable Flow-section message with its own stable selector.
fn flow_message(selector: &'static str, text: String, color: gpui::Rgba) -> AnyElement {
    div()
        .debug_selector(move || selector.into())
        .text_size(px(theme::font_sub()))
        .line_height(relative(1.45))
        .text_color(color)
        .child(text)
        .into_any_element()
}

/// A field's label: the family's plain-text label, never markdown.
fn label(text: &'static str) -> AnyElement {
    div()
        .text_size(px(theme::font_label()))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text_dim())
        .child(text)
        .into_any_element()
}

/// The New run button in the runs list's head: the Runs section's one filled
/// primary, the family's shared button. It is live whenever a repository is
/// configured — over every repository the page offers the pick.
pub(crate) fn button(app: &FlowApp, cx: &mut Context<FlowApp>) -> AnyElement {
    let target = app.new_run_target();
    let (enabled, tip) = if target.is_some() {
        (true, "Create a run from a request")
    } else {
        (false, "Add a repository first.")
    };
    let click_target = target.clone();
    let key_target = target.clone();
    let click = cx.listener(move |this, _, window, cx| {
        if let Some(target) = click_target.clone() {
            this.open_new_run(target, window, cx);
        }
    });
    let key = cx.listener(move |this, event: &KeyDownEvent, window, cx| {
        if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
            if let Some(target) = key_target.clone() {
                this.open_new_run(target, window, cx);
            }
            cx.stop_propagation();
        }
    });
    div()
        .id("flow-runs-new")
        .debug_selector(|| "flow-runs-new".into())
        .tooltip(tooltip_text(tip))
        .child(
            div()
                .id("flow-runs-new-button")
                .debug_selector(|| "flow-runs-new-button".into())
                .role(gpui::Role::Button)
                .aria_label("New run")
                .test_support()
                .track_focus(&app.runs_new_focus)
                .when(enabled, |button| button.tab_index(0))
                .when(enabled, |button| {
                    button
                        .cursor_pointer()
                        .hover(|style| style.opacity(0.9))
                        .focus_visible(|style| style.opacity(0.88))
                })
                .when(!enabled, |button| button.opacity(0.5))
                .flex_shrink_0()
                .h(shell::control_height())
                .px_3()
                .flex()
                .items_center()
                .gap_1p5()
                .rounded(px(6.))
                .text_size(px(theme::font_control()))
                .font_weight(FontWeight::MEDIUM)
                .bg(theme::accent())
                .text_color(theme::on_accent())
                .on_click(click)
                .on_key_down(key)
                .child(
                    div()
                        .id("flow-runs-new-icon")
                        .debug_selector(|| "flow-runs-new-icon".into())
                        .test_support()
                        .flex_shrink_0()
                        .child(icon(
                            "icons/icon-plus.svg",
                            px(theme::icon_small()),
                            theme::on_accent(),
                        )),
                )
                .child("New run"),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report_with_branch(branch: Option<&str>, detached: bool) -> DoctorReport {
        DoctorReport {
            root: PathBuf::from("/tmp/repo"),
            issue: None,
            branch: branch.map(str::to_owned),
            detached,
            flow: None,
            flow_revision: None,
            flow_path: None,
            findings: Vec::new(),
        }
    }

    fn graph_with_step(step: &str) -> Workflow {
        Workflow::parse(&format!(
            "schema = 3\nname = \"implement\"\nrevision = 1\n\n[[step]]\n{step}\n"
        ))
        .expect("test workflow parses")
    }

    #[test]
    fn branch_label_never_claims_main_before_or_beyond_the_report() {
        assert_eq!(new_run_branch_label(None), "Branch: checking…");
        assert_eq!(
            new_run_branch_label(Some(&report_with_branch(Some("main"), false))),
            "Base branch: main"
        );
        assert_eq!(
            new_run_branch_label(Some(&report_with_branch(Some("develop"), false))),
            "Base branch: develop"
        );
        assert_eq!(
            new_run_branch_label(Some(&report_with_branch(None, true))),
            "Branch: detached HEAD"
        );
        assert_eq!(
            new_run_branch_label(Some(&report_with_branch(None, false))),
            "Branch: checking…"
        );
    }

    #[test]
    fn flow_pin_accepts_a_shipped_enabled_harness_step() {
        let graph = graph_with_step(
            "id = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = false\n",
        );
        assert_eq!(flow_pin_problem(&graph), None);
    }

    #[test]
    fn flow_pin_refuses_zero_enabled_steps() {
        let graph = graph_with_step(
            "id = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = false\nenabled = false\n",
        );
        let reason = flow_pin_problem(&graph).expect("all-disabled flow refused");
        assert!(reason.contains("no enabled step"), "{reason}");
    }

    #[test]
    fn flow_pin_refuses_unshipped_skills_but_ignores_disabled_ones() {
        let graph = graph_with_step(
            "id = \"code\"\nkind = \"harness\"\nskill = \"not-a-shipped-skill\"\nper_task = false\n",
        );
        let reason = flow_pin_problem(&graph).expect("missing skill refused");
        assert!(reason.contains("not-a-shipped-skill"), "{reason}");
        assert!(reason.contains("`code`"), "{reason}");

        let disabled = graph_with_step(
            "id = \"code\"\nkind = \"harness\"\nskill = \"not-a-shipped-skill\"\nper_task = false\n\
             enabled = false\n",
        );
        // Zero enabled steps still refuses; a disabled bad skill itself is not
        // named by `missing_skills` (and a second enabled step keeps it refused).
        assert!(
            !flow_pin_problem(&disabled)
                .unwrap_or_default()
                .contains("not-a-shipped-skill")
        );
        let mixed = Workflow::parse(
            "schema = 3\nname = \"implement\"\nrevision = 1\n\n\
             [[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\n\
             [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"not-a-shipped-skill\"\n\
             enabled = false\n",
        )
        .expect("mixed workflow parses");
        assert_eq!(flow_pin_problem(&mixed), None);
    }

    #[test]
    fn flow_pin_still_refuses_replace_placeholders() {
        let graph =
            graph_with_step("id = \"test\"\nkind = \"gate\"\ncommand = \"REPLACE: cargo test\"\n");
        let reason = flow_pin_problem(&graph).expect("placeholder refused");
        assert!(reason.contains("REPLACE:"), "{reason}");
    }
}
