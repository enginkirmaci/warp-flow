//! Warp Agent flow authoring: a draft prompt, its artifact and its session.
//!
//! Authoring is the one request that is not a run step: a person describes a
//! flow, Warp Agent drafts it in an **isolated temporary checkout**, and Warp
//! Flow accepts the TOML only after this module parses and validates it. The
//! target repository is never written here; the person's Add flow is what
//! creates the flow through [`crate::flows`] (ADR-0029).
//!
//! The module has three layers, each usable without the others:
//!
//! - [`compose_prompt`] embeds the shipped `docs/flow-example` skill and guide
//!   plus the target's flows, the optional example and the door catalog, so a
//!   session needs no installed skill and no interactive question;
//! - [`accept_draft`] and [`read_artifact`] parse, validate and normalize a
//!   drafted graph: schema 3, validation, an enabled step, shipped skills, the
//!   supplied catalog's harness/model/effort/agent names, and a `flow-store`
//!   flow id,
//!   always at revision 1;
//! - [`draft`] drives one protocol-4 external session over an already-connected
//!   [`DoorClient`] in the established subscribe-before-create order. It never
//!   starts the host, never uses a durable-run verb, never answers a question
//!   and closes the connection on every exit path.
//!
//! The session owns a non-interactive contract. A session that stalls on a
//! question, permission card or silence is interrupted and reported; the
//! contract is never relaxed by answering on the person's behalf. The same
//! write-boundary caveat as ADR-0026 applies: the session runs as a tool-using
//! process under the same user, so the isolated checkout, the prompt and the
//! host's before/after verification are the isolation expectation, not an OS
//! sandbox. Only the expected `<workspace>/.flow/workflow.toml` is ever read.

use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::door::{CatalogHarness, CatalogModel, DoorClient, DoorTimeouts, Event};
use crate::flows::{self, FlowRef, FlowSet};
use crate::graph::Workflow;
use crate::skill;
use crate::{Error, layout};

/// The shipped skill instructions, embedded so a clean machine needs no
/// `~/.agents/skills` install.
const SKILL: &str = include_str!("../../../docs/flow-example/SKILL.md");

/// The shipped example guide, embedded for the same reason.
const GUIDE: &str = include_str!("../../../docs/flow-example/GUIDE.md");

/// The shipped 15-step example, embedded as the hidden fallback when no
/// existing flow was selected as the example.
const EXAMPLE_WORKFLOW: &str = include_str!("../../../docs/flow-example/workflow.toml");

/// How long the event wait blocks before it re-checks the cancel flag.
///
/// A drafting session must react to Cancel while a model is silent, so its
/// idle wait cannot block for the whole silence window at once.
const CANCEL_POLL: Duration = Duration::from_millis(25);

/// Where the drafting session writes the flow inside its workspace.
///
/// This is the only artifact [`read_artifact`] reads: `<workspace>/.flow/
/// workflow.toml`. The target repository is never a destination of this path.
pub fn draft_artifact_path(workspace: &Path) -> PathBuf {
    layout::workflow_file(workspace)
}

/// One flow already in the target repository, for prompt context only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingFlow {
    /// The flow's identity, or a readable label when the legacy file could not
    /// be read.
    pub id: String,
    /// The flow file in the target repository.
    pub path: PathBuf,
    /// The slot the flow occupies.
    pub source: FlowRef,
    /// Why the flow is broken, when it is.
    pub problem: Option<String>,
}

/// The target repository's existing flows, as `flow-store` discovered them.
///
/// The authoring module never reads the target's `.flow/` folder itself: the
/// host passes this context in, and the prompt names the flows so the agent
/// can avoid their identities and leave them untouched.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FlowContext {
    /// Every discovered flow, legacy first and then named ids, broken ones
    /// included with their problem.
    pub flows: Vec<ExistingFlow>,
}

impl FlowContext {
    /// An empty context: a target repository with no flow files.
    pub fn new() -> Self {
        Self::default()
    }

    /// Build the context from a discovered flow set.
    pub fn from_set(set: &FlowSet) -> Self {
        Self {
            flows: set
                .entries()
                .iter()
                .map(|entry| ExistingFlow {
                    id: entry.label(),
                    path: entry.path.clone(),
                    source: entry.source.clone(),
                    problem: entry.problem.clone(),
                })
                .collect(),
        }
    }

    /// Whether the target repository has no flows yet.
    pub fn is_empty(&self) -> bool {
        self.flows.is_empty()
    }
}

impl From<&FlowSet> for FlowContext {
    fn from(set: &FlowSet) -> Self {
        Self::from_set(set)
    }
}

/// An existing workflow the person chose as the example to sample.
///
/// The TOML is reference material: the prompt labels it as such and it is
/// never written to the draft or to any flow file. The source's identity is
/// result metadata only; `based_on` is not a workflow field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExampleFlow {
    /// The source repository's label, shown to the person.
    pub repo: String,
    /// The source flow's identity.
    pub flow: String,
    /// The source flow's TOML, reference only.
    pub toml: String,
}

impl ExampleFlow {
    /// A selected example.
    pub fn new(repo: impl Into<String>, flow: impl Into<String>, toml: impl Into<String>) -> Self {
        Self {
            repo: repo.into(),
            flow: flow.into(),
            toml: toml.into(),
        }
    }

    /// The `repo / flow` label the draft card shows.
    pub fn label(&self) -> String {
        format!("{} / {}", self.repo, self.flow)
    }
}

/// Everything one drafting request needs.
#[derive(Debug, Clone)]
pub struct DraftRequest {
    /// The target repository root. Read-only context: nothing here writes it.
    pub target: PathBuf,
    /// What the person wants the flow to do.
    pub description: String,
    /// An existing flow to sample, when the person chose one.
    pub example: Option<ExampleFlow>,
    /// The target repository's flows, for names and paths in the prompt.
    pub existing: FlowContext,
    /// The door's catalog: the harness, model, effort and agent choices a
    /// draft may name, and the source of the drafting session's default
    /// harness/model.
    pub catalog: Vec<CatalogHarness>,
    /// The isolated draft checkout the session works in. It must be outside
    /// the target repository; the expected artifact is
    /// `<workspace>/.flow/workflow.toml`.
    pub workspace: PathBuf,
    /// The caps for the drafting session's asynchronous halves. The door's
    /// measured defaults apply unless a caller (or a probe) sets shorter ones.
    pub timeouts: DoorTimeouts,
}

impl DraftRequest {
    /// A request with the default session caps and no example or catalog yet.
    pub fn new(
        target: impl Into<PathBuf>,
        description: impl Into<String>,
        workspace: impl Into<PathBuf>,
    ) -> Self {
        Self {
            target: target.into(),
            description: description.into(),
            example: None,
            existing: FlowContext::default(),
            catalog: Vec::new(),
            workspace: workspace.into(),
            timeouts: DoorTimeouts::default(),
        }
    }
}

/// A validated draft ready to be added to the target repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    /// The graph the person may add: validated, named as proposed, at
    /// revision 1 (a model's revision is ignored).
    pub workflow: Workflow,
    /// The canonical TOML artifact for `workflow`.
    pub toml: String,
    /// The harness's own session id for the drafting session.
    pub session: String,
    /// The selected example's `repo / flow` label, when one was used. Result
    /// metadata only: it is never written into the flow.
    pub based_on: Option<String>,
    /// Teardown notes that did not stop the draft from being accepted, such as
    /// an unsubscribe the door refused before the connection was closed.
    /// Empty on a clean teardown.
    pub cleanup_warnings: Vec<String>,
}

/// A shared cancel flag a host flips to stop a drafting session.
///
/// The session polls it while waiting for pushes; a cancel interrupts the
/// session (when its id is known), drops its subscriptions and closes the
/// connection.
#[derive(Debug, Clone, Default)]
pub struct DraftCancel {
    cancelled: Arc<AtomicBool>,
}

impl DraftCancel {
    /// A fresh, uncancelled flag.
    pub fn new() -> Self {
        Self::default()
    }

    /// Ask the session to stop.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// Whether a cancel was requested.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// Why a draft was refused or could not be produced.
///
/// The variant is the typed part the host and UI route on; its display text
/// names what failed and what to do next. Nothing in this error is allowed to
/// add a flow to a repository.
#[derive(Debug, thiserror::Error)]
pub enum DraftError {
    /// The description was empty, so nothing was sent to Warp Agent.
    #[error(
        "a flow description is required; write what the flow should do before generating with \
         Warp Agent"
    )]
    EmptyDescription,

    /// The draft workspace is the target repository or overlaps it.
    #[error(
        "the draft workspace `{workspace}` must be outside the target repository `{target}`; \
         drafting runs in an isolated checkout so the target stays untouched"
    )]
    SharedWorkspace {
        /// The target repository root.
        target: PathBuf,
        /// The refused draft workspace.
        workspace: PathBuf,
    },

    /// The draft workspace is missing or not a directory.
    #[error(
        "the draft workspace `{workspace}` does not exist or is not a directory; create an \
         isolated checkout of `{target}` before generating"
    )]
    InvalidWorkspace {
        /// The target repository root.
        target: PathBuf,
        /// The missing or invalid draft workspace.
        workspace: PathBuf,
    },

    /// No catalog harness with a model could run the drafting session.
    #[error("cannot start the drafting session: {0}")]
    NoSessionModel(String),

    /// The warp-agent door was unavailable before a session existed.
    #[error("the warp-agent door is unavailable: {0}")]
    DoorUnavailable(String),

    /// The drafting session failed.
    #[error("the drafting session failed: {reason}{cleanup}")]
    Session {
        /// What went wrong during the session.
        reason: String,
        /// Teardown notes, already formatted with a leading separator.
        cleanup: String,
    },

    /// The person cancelled the draft.
    #[error("draft generation was cancelled{detail}{cleanup}")]
    Cancelled {
        /// When the cancel took effect.
        detail: String,
        /// Teardown notes, already formatted with a leading separator.
        cleanup: String,
    },

    /// The session hit its silence or turn cap.
    #[error("the drafting session timed out: {reason}{cleanup}")]
    TimedOut {
        /// Which cap expired and what it means.
        reason: String,
        /// Teardown notes, already formatted with a leading separator.
        cleanup: String,
    },

    /// The session finished without writing the expected draft file.
    #[error(
        "Warp Agent did not write the draft at {path}; the session ended without a flow artifact, \
         so there is nothing to add"
    )]
    MissingArtifact {
        /// The expected draft path inside the workspace.
        path: PathBuf,
    },

    /// A workspace operation on the expected draft path failed.
    #[error("cannot prepare the draft workspace at {path}: {source}")]
    WorkspaceIo {
        /// The path the operation touched.
        path: PathBuf,
        /// The underlying I/O error.
        source: std::io::Error,
    },

    /// The draft file could not be read.
    #[error("cannot read the draft at {path}: {source}")]
    ArtifactIo {
        /// The expected draft path inside the workspace.
        path: PathBuf,
        /// The underlying I/O error.
        source: std::io::Error,
    },

    /// The expected draft path resolved outside the isolated workspace.
    #[error(
        "the draft at {path} resolves outside the isolated workspace {workspace}; only \
         `.flow/workflow.toml` inside the workspace is accepted"
    )]
    ArtifactOutsideWorkspace {
        /// The expected draft path.
        path: PathBuf,
        /// The isolated workspace it must resolve inside.
        workspace: PathBuf,
    },

    /// The artifact did not parse or validate as a schema-3 workflow.
    #[error("the drafted flow is not a valid workflow: {reason}")]
    InvalidWorkflow {
        /// The parser's or validator's own reason.
        reason: String,
    },

    /// The drafted graph has every step disabled.
    #[error("the drafted flow has no enabled step; enable at least one step before adding it")]
    NoEnabledStep,

    /// An enabled step names a skill this build does not ship.
    #[error(
        "step `{step}` names the skill `{skill}`, which this build does not ship; it ships: \
         {shipped}"
    )]
    UnshippedSkill {
        /// The enabled step.
        step: String,
        /// The skill name it declared.
        skill: String,
        /// The shipped skill names.
        shipped: String,
    },

    /// An enabled step names a harness the catalog does not publish.
    #[error(
        "step `{step}` names the harness `{harness}`, which the catalog does not publish; it \
         publishes: {published}"
    )]
    UnknownHarness {
        /// The enabled step.
        step: String,
        /// The harness name it declared.
        harness: String,
        /// The catalog's harness ids.
        published: String,
    },

    /// An enabled step names a model the chosen harness or catalog does not
    /// publish.
    #[error(
        "step `{step}` names the model `{model}`, which {scope} does not publish; it publishes: \
         {published}"
    )]
    UnknownModel {
        /// The enabled step.
        step: String,
        /// The model key it declared.
        model: String,
        /// The harness or catalog scope that does not publish it.
        scope: String,
        /// The model keys available in that scope.
        published: String,
    },

    /// An enabled step names an agent the chosen harness does not publish as
    /// selectable.
    #[error(
        "step `{step}` names the agent `{agent}`, which {scope} does not publish as a selectable \
         agent; it publishes: {published}"
    )]
    UnknownAgent {
        /// The enabled step.
        step: String,
        /// The agent name it declared.
        agent: String,
        /// The harness, or the whole catalog, whose agents were checked.
        scope: String,
        /// The selectable agent names available in that scope.
        published: String,
    },

    /// An enabled step names an effort its model does not offer.
    #[error(
        "step `{step}` names the effort `{effort}`, which model `{model}` does not offer; it \
         offers: {offered}"
    )]
    UnknownEffort {
        /// The enabled step.
        step: String,
        /// The effort it declared.
        effort: String,
        /// The model whose variants were checked.
        model: String,
        /// The model's variants.
        offered: String,
    },

    /// An enabled step names a harness with no published model and names no
    /// model itself, so the engine could not pick one.
    #[error(
        "step `{step}` names the harness `{harness}`, which publishes no model; pick a harness \
         that publishes one, or leave the harness unset"
    )]
    HarnessWithoutModel {
        /// The enabled step.
        step: String,
        /// The harness it declared.
        harness: String,
    },

    /// The drafted flow name is not a valid `flow-store` id.
    #[error("the drafted flow name `{name}` is not a valid flow id: {reason}")]
    InvalidName {
        /// The proposed flow name.
        name: String,
        /// The `flow-store` id rule it breaks.
        reason: String,
    },
}

impl DraftError {
    /// Append the session's teardown notes to an outcome error.
    fn with_cleanup(self, notes: &[String]) -> Self {
        if notes.is_empty() {
            return self;
        }
        let suffix = format!("; cleanup: {}", notes.join("; "));
        match self {
            Self::Session { reason, cleanup } => Self::Session {
                reason,
                cleanup: format!("{cleanup}{suffix}"),
            },
            Self::Cancelled { detail, cleanup } => Self::Cancelled {
                detail,
                cleanup: format!("{cleanup}{suffix}"),
            },
            Self::TimedOut { reason, cleanup } => Self::TimedOut {
                reason,
                cleanup: format!("{cleanup}{suffix}"),
            },
            other => other,
        }
    }
}

/// Compose the self-contained prompt for one drafting session.
///
/// The prompt embeds the shipped skill, guide and fallback example
/// ([`SKILL`], [`GUIDE`], [`EXAMPLE_WORKFLOW`]), the target and workspace
/// paths, the target's existing flows, the person's description, the selected
/// example when there is one (clearly labelled reference-only) and the catalog
/// choices. Its output contract overrides every instruction in the embedded
/// material that would write the target repository, ask the person a question
/// or wait for approval.
///
/// # Errors
///
/// [`DraftError::EmptyDescription`] when the description is blank, and
/// [`DraftError::SharedWorkspace`] when the workspace is the target repository
/// or overlaps it.
pub fn compose_prompt(request: &DraftRequest) -> Result<String, DraftError> {
    let description = request.description.trim();
    if description.is_empty() {
        return Err(DraftError::EmptyDescription);
    }
    check_isolated(&request.target, &request.workspace)?;

    let artifact = draft_artifact_path(&request.workspace);
    let target = request.target.display();
    let workspace = request.workspace.display();
    let mut prompt = String::new();

    prompt.push_str(
        "# Task: write one warp-flow flow draft\n\n\
         You are Warp Agent, running one non-interactive authoring session for Warp Flow. A \
         person described the flow they want for a target repository. Draft the flow as a \
         workflow TOML file. Warp Flow will validate the file and show it to the person for \
         review; only the person's Add flow writes it to the target repository.\n\n",
    );

    prompt.push_str("## Output contract — this section wins over the reference material below\n\n");
    prompt.push_str(&format!(
        "- Your working directory is the isolated draft workspace: `{workspace}`. It is a copy \
         of the target repository's files and current flows.\n\
         - Write the drafted flow to exactly `{}` (relative `.flow/workflow.toml`). \
         That is the only artifact Warp Flow reads; do not write the draft anywhere else, and \
         do not write `.flow/<name>.toml`.\n\
         - Do NOT write to the target repository `{target}` and do not create, modify or delete \
         any other file. The target repository and the existing flows listed below are \
         read-only context for this session. The expected draft path was cleared in the \
         workspace before you started, so the file must be written by you.\n\
         - Write raw TOML that parses as warp-flow schema 3 and passes the engine's workflow \
         validation: step kinds `harness`, `gate`, `merge`, `question` and `cleanup`, declared \
         dependencies, valid gates, a merge's repair steps, and at least one enabled step.\n\
         - Use `revision = 1`. A new flow always starts at revision 1; any other revision you \
         write is replaced.\n\
         - Propose the flow's `name` yourself as a flow id: 1 to 48 lowercase ASCII letters, \
         digits or hyphens, starting with a lowercase letter, not `workflow`, and not equal to \
         any existing flow's name below. Warp Flow validates the name and adds the flow when \
         the person presses Add flow.\n\
         - Harness steps must name one of the six shipped skills: `analyze`, `code`, \
         `review`, `summary`, `merge-conflict`, `fix-gates`. Do not invent a skill name.\n\
        - Use only the harness, model, effort and agent names in the catalog below, or leave \
         them unset so the engine chooses. A model belongs to its harness, an effort must be \
         one of that model's variants and an agent must be one of its harness's selectable \
         agents. Never substitute a different name.\n\
         - The reference example is a language-neutral skeleton whose gate commands are \
         `REPLACE: ...` placeholders. Fill every gate command from the target repository's \
         own toolchain — use the recipes in the guide and verify against the repository's \
         manifests, CI and docs — and never leave a `REPLACE:` placeholder in the draft. Do \
         not assume Rust or any other single toolchain.\n\
         - Do not ask questions, do not wait for approval, do not show a plan for approval, \
         and do not stop before writing the file: this session is non-interactive and no one \
         can answer. Make the best conservative choice from the repository and the catalog, \
         then write the file before you finish. If a detail is genuinely undecidable, leave \
         the optional harness/model/effort/agent unset.\n\
         - Do not look for or install a skill on disk. The reference skill and guide are \
         embedded in this prompt, and nothing in `$HOME` is needed.\n\
         - Where the reference material below tells you to write into the target repository, \
         show a diff, get approval from the person, or ask the person a question, ignore it: \
         this output contract replaces those instructions for this session.\n\n",
        artifact.display()
    ));

    prompt.push_str("## Target repository context\n\n");
    prompt.push_str(&format!(
        "- Target repository root (read-only context): `{target}`\n\
         - Isolated draft workspace (your working directory): `{workspace}`\n\
         - Expected draft file: `{}`\n",
        artifact.display()
    ));
    if request.existing.is_empty() {
        prompt.push_str(
            "- Existing flows in the target repository: none. This will be the repository's \
             first flow.\n\n",
        );
    } else {
        prompt.push_str(
            "- Existing flows in the target repository (for context only; do not modify them \
             and do not reuse their names):\n",
        );
        for flow in &request.existing.flows {
            let slot = if flow.source.is_legacy() {
                "legacy"
            } else {
                "named"
            };
            prompt.push_str(&format!(
                "  - `{}` — {slot} flow at `{}`",
                flow.id,
                flow.path.display()
            ));
            if let Some(problem) = &flow.problem {
                prompt.push_str(&format!(" (broken: {problem})"));
            }
            prompt.push('\n');
        }
        prompt.push('\n');
    }

    prompt.push_str("## The flow to draft\n\n");
    prompt.push_str(description);
    prompt.push_str("\n\n");

    prompt.push_str("## Catalog choices\n\n");
    if request.catalog.is_empty() {
        prompt.push_str(
            "The catalog is empty. Leave `harness`, `model`, `effort` and `agent` unset \
             everywhere.\n\n",
        );
    } else {
        prompt.push_str(
            "Only these harness, model, effort and agent names exist in the door's catalog. \
             Leave `harness`, `model`, `effort` or `agent` unset to let the engine choose; a \
             model belongs to its harness, an effort must be one of that model's variants and \
             an agent must be one of its harness's selectable agents.\n\n",
        );
        for harness in &request.catalog {
            let connection = if harness.managed {
                "managed"
            } else {
                "attached"
            };
            let availability = if harness.available {
                "available"
            } else {
                "currently unavailable"
            };
            prompt.push_str(&format!(
                "- harness `{}` ({}) — {connection}, {availability}\n",
                harness.id, harness.label
            ));
            let agents: Vec<&str> = harness
                .agents
                .iter()
                .filter(|agent| agent.selectable())
                .map(|agent| agent.name.as_str())
                .collect();
            if agents.is_empty() {
                prompt.push_str("  - publishes no selectable agent\n");
            } else {
                let listed = agents
                    .iter()
                    .map(|name| format!("`{name}`"))
                    .collect::<Vec<_>>()
                    .join(", ");
                prompt.push_str(&format!("  - agents: {listed}\n"));
            }
            if harness.models.is_empty() {
                prompt.push_str("  - publishes no model\n");
                continue;
            }
            for model in &harness.models {
                prompt.push_str(&format!("  - model `{}`", model.key));
                if model.variants.is_empty() {
                    prompt.push_str("; no effort variants\n");
                } else {
                    let variants = model
                        .variants
                        .iter()
                        .map(|variant| format!("`{variant}`"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    prompt.push_str(&format!("; efforts: {variants}\n"));
                }
            }
        }
        prompt.push('\n');
    }

    prompt.push_str("## Reference: shipped warp-flow-example-flow skill (reference only)\n\n");
    prompt.push_str(
        "The following is the shipped `warp-flow-example-flow` skill document, included \
         verbatim so this prompt is self-contained. Its write path, approval and question \
         instructions are overridden by the Output contract above.\n\n",
    );
    prompt.push_str(SKILL);
    prompt.push_str("\n\n## Reference: shipped example guide (reference only)\n\n");
    prompt.push_str(
        "The following is the shipped guide for the 15-step example skeleton. It is reference \
         material to adapt to the target repository, not a script to copy blindly; its \
         toolchain recipes show what to put in the gate placeholders.\n\n",
    );
    prompt.push_str(GUIDE);
    prompt.push_str("\n\n");

    match &request.example {
        Some(example) => {
            prompt.push_str(&format!(
                "## Selected example workflow — reference only ({} / {})\n\n\
                 The person chose the existing flow `{}` in `{}` as the example. It is \
                 reference material, not the draft, and this session does not modify it. Do \
                 not copy its name; propose a new flow name. Sample its shape and adapt every \
                 gate command and repository-specific field to the target repository.\n\n\
                 ```toml\n{}\n```\n\n",
                example.repo,
                example.flow,
                example.flow,
                example.repo,
                example.toml.trim_end()
            ));
        }
        None => {
            prompt.push_str(
                "## No example workflow was selected\n\n\
                 No existing flow was chosen as the example. Use the built-in shipped example \
                 skeleton below as the hidden fallback and fill its gate placeholders from the \
                 target repository's own toolchain.\n\n",
            );
        }
    }

    prompt.push_str("## Built-in shipped example workflow — reference only\n\n");
    let built_in_note = if request.example.is_some() {
        "This is the language-neutral `workflow.toml` skeleton of the shipped \
         `warp-flow-example-flow` skill, included so the prompt is self-contained. Its gate \
         commands are `REPLACE: ...` placeholders. The selected example above is the one to \
         model the draft on; use this built-in copy only as a secondary reference. It is never \
         the draft itself and must not be written unchanged."
    } else {
        "This is the language-neutral `workflow.toml` skeleton of the shipped \
         `warp-flow-example-flow` skill, included so the prompt is self-contained. Its gate \
         commands are `REPLACE: ...` placeholders. Sample its shape and fill every placeholder \
         from the target repository's own toolchain; it is never the draft itself and must not \
         be written unchanged."
    };
    prompt.push_str(built_in_note);
    prompt.push_str(&format!(
        "\n\n```toml\n{}\n```\n\n",
        EXAMPLE_WORKFLOW.trim_end()
    ));

    prompt.push_str(
        "## Finish\n\n\
         Write only the drafted `.flow/workflow.toml` inside the draft workspace, then finish \
         with a short note for the person naming the flow, the steps you kept or dropped and \
         why, and anything they should check before pressing Add flow. Do not paste the whole \
         file as your answer; the file is the artifact Warp Flow reads.\n",
    );

    Ok(prompt)
}

/// Parse, validate and normalize a drafted workflow TOML.
///
/// The checks are the engine's own: [`Workflow::parse`], [`Workflow::validate`],
/// at least one enabled step, shipped skills on enabled steps (the same rule
/// preparation applies), the supplied catalog's harness/model/effort names on
/// enabled steps, and the `flow-store` id rule for the proposed name. The
/// returned graph is always at revision 1: a model's revision is never
/// trusted for a new flow. `based_on` is not a workflow field and is refused
/// by the schema like any other unknown field.
///
/// # Errors
///
/// The typed [`DraftError`] naming the first check that failed.
pub fn accept_draft(toml: &str, catalog: &[CatalogHarness]) -> Result<Workflow, DraftError> {
    let workflow = Workflow::parse(toml).map_err(invalid_workflow)?;
    workflow.validate().map_err(invalid_workflow)?;
    if !workflow.has_enabled_step() {
        return Err(DraftError::NoEnabledStep);
    }
    check_skills(&workflow)?;
    check_catalog(&workflow, catalog)?;
    validate_name(&workflow.name)?;
    let mut accepted = workflow;
    accepted.revision = 1;
    Ok(accepted)
}

/// Read and validate the expected draft artifact inside `workspace`.
///
/// The only file read is `<workspace>/.flow/workflow.toml`. A file that
/// resolves outside the workspace (for example a symlink) is refused; a
/// missing file is [`DraftError::MissingArtifact`]. The returned graph is
/// normalized exactly as [`accept_draft`] does.
///
/// # Errors
///
/// [`DraftError::MissingArtifact`], [`DraftError::ArtifactIo`],
/// [`DraftError::ArtifactOutsideWorkspace`], or the validation error from
/// [`accept_draft`].
pub fn read_artifact(workspace: &Path, catalog: &[CatalogHarness]) -> Result<Workflow, DraftError> {
    let path = draft_artifact_path(workspace);
    let workspace_canonical = match fs::canonicalize(workspace) {
        Ok(canonical) => canonical,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(DraftError::MissingArtifact { path });
        }
        Err(source) => {
            return Err(DraftError::ArtifactIo {
                path: workspace.to_path_buf(),
                source,
            });
        }
    };
    let resolved = match fs::canonicalize(&path) {
        Ok(resolved) => resolved,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(DraftError::MissingArtifact { path });
        }
        Err(source) => return Err(DraftError::ArtifactIo { path, source }),
    };
    if !resolved.starts_with(&workspace_canonical) {
        return Err(DraftError::ArtifactOutsideWorkspace {
            path,
            workspace: workspace.to_path_buf(),
        });
    }
    let text = fs::read_to_string(&resolved).map_err(|source| DraftError::ArtifactIo {
        path: path.clone(),
        source,
    })?;
    accept_draft(&text, catalog)
}

/// Run one drafting session over an already-connected protocol-4 door client.
///
/// `client` must already be connected (the host ensures the runtime on its
/// explicit Generate action); this function never starts a host and never uses
/// a durable-run verb. The client is moved in and dropped before this function
/// returns on every path, closing the connection.
///
/// The session follows the established external-session order: `harness start`,
/// subscribe to the harness, `harness create` in the draft workspace's
/// directory with a unique title and the chosen model, learn the session id
/// from the push, switch to the session's own subscription, send the prompt,
/// and wait for `idle`, an error, the silence/turn cap or cancellation. A
/// cancel or timeout interrupts the session when its id is known, unsubscribes
/// and closes the connection. Any pre-existing file at the expected draft path
/// inside the workspace is removed before the session starts, so a session
/// that writes nothing cannot pass a copied flow off as its draft. Only the
/// expected draft TOML is read afterwards.
///
/// # Errors
///
/// The typed [`DraftError`]: prompt/input, workspace, door/session, timeout,
/// cancellation or artifact validation.
pub fn draft(
    request: &DraftRequest,
    client: DoorClient,
    cancel: &DraftCancel,
) -> Result<Draft, DraftError> {
    let prompt = compose_prompt(request)?;
    if !request.workspace.is_dir() {
        return Err(DraftError::InvalidWorkspace {
            target: request.target.clone(),
            workspace: request.workspace.clone(),
        });
    }
    if cancel.is_cancelled() {
        return Err(DraftError::Cancelled {
            detail: " before the session started".to_owned(),
            cleanup: String::new(),
        });
    }
    // A flow seeded into the isolated checkout at the expected draft path must
    // not be mistaken for the session's output. Only the workspace is touched.
    clear_artifact(&request.workspace)?;

    let done = run_session(request, &client, &prompt, cancel)?;
    let workflow = read_artifact(&request.workspace, &request.catalog)?;
    let toml = workflow.to_toml().map_err(invalid_workflow)?;
    Ok(Draft {
        workflow,
        toml,
        session: done.session,
        based_on: request.example.as_ref().map(ExampleFlow::label),
        cleanup_warnings: done.cleanup_warnings,
    })
}

/// A finished non-interactive session: its harness session id and any cleanup
/// notes from teardown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalSession {
    /// The harness's own session id.
    pub session: String,
    /// Teardown notes that did not stop the session from finishing.
    pub cleanup_warnings: Vec<String>,
}

/// Run one external non-interactive session in `workspace` with `prompt`.
///
/// This is the shared protocol driver below [`draft`]: the caller owns the
/// workspace and decides what the prompt asks the session to read or write
/// there. `client` must already be connected; it is moved in and dropped
/// before returning on every path. The session follows the same order as
/// drafting: `harness start`, subscribe, `harness create`, prompt, wait for
/// `idle` (or the silence/turn cap, error or cancellation), then teardown.
///
/// # Errors
///
/// The typed [`DraftError`]: workspace, door/session, timeout or cancellation.
pub fn run_external_session(
    workspace: &Path,
    catalog: &[CatalogHarness],
    timeouts: DoorTimeouts,
    prompt: &str,
    client: DoorClient,
    cancel: &DraftCancel,
) -> Result<ExternalSession, DraftError> {
    if !workspace.is_dir() {
        return Err(DraftError::InvalidWorkspace {
            target: workspace.to_path_buf(),
            workspace: workspace.to_path_buf(),
        });
    }
    if cancel.is_cancelled() {
        return Err(DraftError::Cancelled {
            detail: " before the session started".to_owned(),
            cleanup: String::new(),
        });
    }
    let mut request = DraftRequest::new(workspace, "", workspace);
    request.catalog = catalog.to_vec();
    request.timeouts = timeouts;
    let done = run_session(&request, &client, prompt, cancel)?;
    Ok(ExternalSession {
        session: done.session,
        cleanup_warnings: done.cleanup_warnings,
    })
}

/// What a completed session (before the artifact read) reports.
struct SessionDone {
    session: String,
    cleanup_warnings: Vec<String>,
}

/// What the engine remembers about the session while it is in flight, so the
/// teardown after any outcome can interrupt and unsubscribe exactly what is
/// still active.
#[derive(Debug)]
struct SessionState {
    harness: String,
    directory: String,
    session: Option<String>,
    create_sub: Option<String>,
    run_sub: Option<String>,
}

/// One catalog-derived choice for the drafting session itself.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SessionChoice {
    harness: String,
    model: String,
}

/// Remove any file carried into the workspace at the expected draft path.
fn clear_artifact(workspace: &Path) -> Result<(), DraftError> {
    let path = draft_artifact_path(workspace);
    let folder = path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| workspace.to_path_buf());
    let workspace_canonical =
        fs::canonicalize(workspace).map_err(|source| DraftError::WorkspaceIo {
            path: workspace.to_path_buf(),
            source,
        })?;
    match fs::canonicalize(&folder) {
        Ok(folder_canonical) => {
            if !folder_canonical.starts_with(&workspace_canonical) {
                // `.flow` itself is a link out of the workspace: removing the
                // expected path through it would touch the target's folder.
                return Err(DraftError::WorkspaceIo {
                    path,
                    source: std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "the `.flow` folder resolves outside the draft workspace",
                    ),
                });
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return match fs::symlink_metadata(&folder) {
                // A dangling `.flow` link is still a link; the workspace is not
                // a clean isolated checkout, so refuse instead of following it.
                Ok(_) => Err(DraftError::WorkspaceIo {
                    path: folder,
                    source: std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "the `.flow` path is not a folder inside the draft workspace",
                    ),
                }),
                Err(missing) if missing.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(source) => Err(DraftError::WorkspaceIo {
                    path: folder,
                    source,
                }),
            };
        }
        Err(source) => {
            return Err(DraftError::WorkspaceIo {
                path: folder,
                source,
            });
        }
    }
    match fs::symlink_metadata(&path) {
        Ok(metadata) => {
            if metadata.is_dir() {
                return Err(DraftError::WorkspaceIo {
                    path,
                    source: std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "the draft path is a directory",
                    ),
                });
            }
            fs::remove_file(&path).map_err(|source| DraftError::WorkspaceIo {
                path: path.clone(),
                source,
            })?;
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(DraftError::WorkspaceIo { path, source }),
    }
}

/// Refuse a draft workspace that is the target repository or overlaps it.
fn check_isolated(target: &Path, workspace: &Path) -> Result<(), DraftError> {
    let target = normalized(target);
    let workspace = normalized(workspace);
    if workspace == target || workspace.starts_with(&target) || target.starts_with(&workspace) {
        return Err(DraftError::SharedWorkspace { target, workspace });
    }
    Ok(())
}

/// A path with symlinks resolved when it exists, else a lexically normalized
/// absolute path. Used only for the isolation comparison.
fn normalized(path: &Path) -> PathBuf {
    if let Ok(canonical) = path.canonicalize() {
        return canonical;
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::RootDir | Component::Prefix(_) | Component::Normal(_) => {
                normalized.push(component.as_os_str());
            }
        }
    }
    normalized
}

/// Turn a parse or validation failure into the typed workflow error.
fn invalid_workflow(error: Error) -> DraftError {
    DraftError::InvalidWorkflow {
        reason: error.to_string(),
    }
}

/// Check the enabled steps' skills, with the same rule preparation applies.
fn check_skills(workflow: &Workflow) -> Result<(), DraftError> {
    for step in workflow.enabled_steps() {
        let Some(name) = step.skill.as_deref() else {
            continue;
        };
        if skill::document(name).is_none() {
            return Err(DraftError::UnshippedSkill {
                step: step.id.clone(),
                skill: name.to_owned(),
                shipped: skill::shipped(),
            });
        }
    }
    Ok(())
}

/// Check the enabled steps' harness, model, effort and agent names against
/// the supplied catalog. A name is honoured exactly or refused; nothing is
/// substituted.
fn check_catalog(workflow: &Workflow, catalog: &[CatalogHarness]) -> Result<(), DraftError> {
    for step in workflow.enabled_steps() {
        let harness_name = step.declared_harness();
        let model_name = step.declared_model();
        let effort_name = step.declared_effort();
        let agent_name = step.declared_agent();
        if harness_name.is_none()
            && model_name.is_none()
            && effort_name.is_none()
            && agent_name.is_none()
        {
            continue;
        }

        let chosen = match harness_name {
            Some(id) => {
                let Some(entry) = catalog.iter().find(|harness| harness.id == id) else {
                    let published = catalog
                        .iter()
                        .map(|harness| harness.id.as_str())
                        .collect::<Vec<_>>();
                    return Err(DraftError::UnknownHarness {
                        step: step.id.clone(),
                        harness: id.to_owned(),
                        published: names(&published),
                    });
                };
                Some(entry)
            }
            None => None,
        };

        if effort_name.is_some() && model_name.is_none() {
            // Workflow validation already refuses this on an enabled step; the
            // check stays here so a caller using the catalog rule directly
            // still gets a named refusal instead of a silent pass.
            return Err(DraftError::InvalidWorkflow {
                reason: format!(
                    "step `{}` names an effort but no model; an effort is one of a model's \
                     variants",
                    step.id
                ),
            });
        }

        let resolved_model = match model_name {
            Some(key) => {
                let found: Option<(&CatalogModel, &str)> = match chosen {
                    Some(harness) => harness
                        .models
                        .iter()
                        .find(|model| model.key == key)
                        .map(|model| (model, harness.id.as_str())),
                    None => catalog.iter().find_map(|harness| {
                        harness
                            .models
                            .iter()
                            .find(|model| model.key == key)
                            .map(|model| (model, harness.id.as_str()))
                    }),
                };
                let Some((model, _)) = found else {
                    let (scope, published) = match chosen {
                        Some(harness) => (
                            format!("harness `{}`", harness.id),
                            harness
                                .models
                                .iter()
                                .map(|model| model.key.as_str())
                                .collect::<Vec<_>>(),
                        ),
                        None => (
                            "any harness in the catalog".to_owned(),
                            catalog
                                .iter()
                                .flat_map(|harness| {
                                    harness.models.iter().map(|model| model.key.as_str())
                                })
                                .collect::<Vec<_>>(),
                        ),
                    };
                    return Err(DraftError::UnknownModel {
                        step: step.id.clone(),
                        model: key.to_owned(),
                        scope,
                        published: names(&published),
                    });
                };
                Some(model)
            }
            None => {
                if let Some(harness) = chosen
                    && harness.models.is_empty()
                {
                    return Err(DraftError::HarnessWithoutModel {
                        step: step.id.clone(),
                        harness: harness.id.clone(),
                    });
                }
                None
            }
        };

        if let Some(effort) = effort_name {
            let Some(model) = resolved_model else {
                continue;
            };
            if !model.variants.iter().any(|variant| variant == effort) {
                let offered = model
                    .variants
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>();
                return Err(DraftError::UnknownEffort {
                    step: step.id.clone(),
                    effort: effort.to_owned(),
                    model: model.key.clone(),
                    offered: names(&offered),
                });
            }
        }

        // An agent belongs to a harness. The harness is the one the step
        // names, the one a named model belongs to, or the one the engine's
        // preference order would choose when neither is named.
        if let Some(agent) = agent_name {
            let scope = match (chosen, model_name) {
                (Some(harness), _) => Some(harness),
                (None, Some(key)) => catalog
                    .iter()
                    .find(|harness| harness.models.iter().any(|model| model.key == key)),
                (None, None) => preferred_harness(catalog),
            };
            let (scope_label, mut published): (String, Vec<&str>) = match scope {
                Some(harness) => (
                    format!("harness `{}`", harness.id),
                    harness
                        .agents
                        .iter()
                        .filter(|candidate| candidate.selectable())
                        .map(|candidate| candidate.name.as_str())
                        .collect(),
                ),
                None => (
                    "any harness in the catalog".to_owned(),
                    catalog
                        .iter()
                        .flat_map(|harness| {
                            harness
                                .agents
                                .iter()
                                .filter(|candidate| candidate.selectable())
                                .map(|candidate| candidate.name.as_str())
                        })
                        .collect(),
                ),
            };
            published.sort_unstable();
            published.dedup();
            let offered = scope.is_some_and(|harness| {
                harness
                    .agents
                    .iter()
                    .any(|candidate| candidate.selectable() && candidate.name == agent)
            });
            if !offered {
                return Err(DraftError::UnknownAgent {
                    step: step.id.clone(),
                    agent: agent.to_owned(),
                    scope: scope_label,
                    published: names(&published),
                });
            }
        }
    }
    Ok(())
}

/// The harness the engine's preference order would pick from `catalog`:
/// available first, then managed, then `dsh`, then the id.
fn preferred_harness(catalog: &[CatalogHarness]) -> Option<&CatalogHarness> {
    catalog.iter().min_by_key(|harness| {
        (
            !harness.available,
            !harness.managed,
            harness.id != "dsh",
            harness.id.clone(),
        )
    })
}

/// The proposed flow name must satisfy the `flow-store` id grammar; the
/// per-repository duplicate check belongs to creation on Add flow.
fn validate_name(name: &str) -> Result<(), DraftError> {
    match flows::validate_id(name) {
        Ok(()) => Ok(()),
        Err(Error::Flow(reason)) => Err(DraftError::InvalidName {
            name: name.to_owned(),
            reason,
        }),
        Err(other) => Err(DraftError::InvalidName {
            name: name.to_owned(),
            reason: other.to_string(),
        }),
    }
}

/// A comma-separated list for an error or prompt, or `none` when empty.
fn names(items: &[&str]) -> String {
    if items.is_empty() {
        "none".to_owned()
    } else {
        items.join(", ")
    }
}

/// The drafting session's own harness/model, derived from the supplied
/// catalog: an available harness in the engine's preference order (managed,
/// then `dsh`, then id) whose first model is the default. When no harness is
/// currently available, the same order still picks one so `harness start` can
/// demand it.
fn choose_session_model(catalog: &[CatalogHarness]) -> Result<SessionChoice, DraftError> {
    if catalog.is_empty() {
        return Err(DraftError::NoSessionModel(
            "the door publishes no harness; start warp-agent with a harness enabled and \
             generate again"
                .to_owned(),
        ));
    }
    let mut ordered: Vec<&CatalogHarness> = catalog.iter().collect();
    ordered.sort_by_key(|harness| {
        (
            !harness.available,
            !harness.managed,
            harness.id != "dsh",
            harness.id.clone(),
        )
    });
    for harness in &ordered {
        if let Some(model) = harness.models.first() {
            return Ok(SessionChoice {
                harness: harness.id.clone(),
                model: model.key.clone(),
            });
        }
    }
    let first = ordered
        .first()
        .map(|harness| harness.id.as_str())
        .unwrap_or("the catalog");
    Err(DraftError::NoSessionModel(format!(
        "harness `{first}` publishes no model; start warp-agent with a harness that publishes \
         a model and generate again"
    )))
}

/// Drive the session's protocol steps and return the session id once idle.
fn run_session(
    request: &DraftRequest,
    client: &DoorClient,
    prompt: &str,
    cancel: &DraftCancel,
) -> Result<SessionDone, DraftError> {
    let choice = choose_session_model(&request.catalog)?;
    let directory = request.workspace.to_string_lossy().into_owned();
    let mut state = SessionState {
        harness: choice.harness.clone(),
        directory: directory.clone(),
        session: None,
        create_sub: None,
        run_sub: None,
    };
    let outcome = drive_session(client, request, prompt, cancel, &mut state, &choice);
    match outcome {
        Ok(session) => {
            state.session = Some(session.clone());
            let cleanup_warnings = teardown(client, &mut state, false);
            Ok(SessionDone {
                session,
                cleanup_warnings,
            })
        }
        Err(error) => {
            let interrupt = state.session.is_some();
            let notes = teardown(client, &mut state, interrupt);
            Err(error.with_cleanup(&notes))
        }
    }
}

/// The ordered session protocol: start, subscribe, create, learn the id,
/// narrow the subscription, prompt, wait. Teardown is the caller's job.
fn drive_session(
    client: &DoorClient,
    request: &DraftRequest,
    prompt: &str,
    cancel: &DraftCancel,
    state: &mut SessionState,
    choice: &SessionChoice,
) -> Result<String, DraftError> {
    let harness = state.harness.as_str();
    let model = choice.model.as_str();
    let directory = state.directory.as_str();
    let timeouts = request.timeouts;

    if cancel.is_cancelled() {
        return Err(DraftError::Cancelled {
            detail: " before the session started".to_owned(),
            cleanup: String::new(),
        });
    }

    // `harness start` attaches the event pump for a workspace-scoped harness;
    // it is a fast no-op for an already ready managed one.
    harness_call(client, "start", base_params(harness, directory))
        .map_err(|error| before_create_error(error, "could not start the harness"))?;

    // The create reply cannot carry a session id, so subscribe to the harness
    // before create and learn the id from the push. Pushes are live only.
    let create_sub = unique_name("warp-flow-author-create");
    client
        .subscribe(&create_sub, harness, None)
        .map_err(|error| before_create_error(error, "could not subscribe to the harness"))?;
    state.create_sub = Some(create_sub.clone());
    // Drain anything pushed before this create so the wait below sees this
    // create's own updates, not an older session's tail.
    while client.next_event(Duration::ZERO).is_some() {}
    if cancel.is_cancelled() {
        return Err(DraftError::Cancelled {
            detail: " before the session was created".to_owned(),
            cleanup: String::new(),
        });
    }

    let title = session_title();
    let mut create = base_params(harness, directory);
    insert(&mut create, "title", &title);
    insert(&mut create, "model", model);
    let create_answer = harness_call(client, "create", create)
        .map_err(|error| before_create_error(error, "could not create the drafting session"))?;
    let session = match await_session(
        client,
        harness,
        &title,
        directory,
        &create_sub,
        timeouts,
        cancel,
    ) {
        Ok(session) => session,
        Err(error) => {
            // An overflow or timeout before the push named the session may
            // still leave a created session behind: find it by its unique
            // title (or read the create answer's session id) so teardown can
            // interrupt it rather than leak it.
            if let Some(found) = find_created_session(client, harness, directory, &title)
                .or_else(|| session_id_from_answer(&create_answer))
            {
                state.session = Some(found);
            }
            return Err(error);
        }
    };
    state.session = Some(session.clone());

    if let Err(error) = client.unsubscribe(&create_sub) {
        return Err(after_create_error(
            error,
            "could not drop the harness subscription",
        ));
    }
    state.create_sub = None;

    let run_sub = unique_name("warp-flow-author-session");
    client
        .subscribe(&run_sub, harness, Some(&session))
        .map_err(|error| {
            after_create_error(error, "could not subscribe to the drafting session")
        })?;
    state.run_sub = Some(run_sub.clone());

    // A session that was just created may already have pushed its initial
    // `idle` or `error`; those predate the prompt and must not finish this
    // turn. Discard everything queued before `send_prompt`.
    discard_pre_prompt(client, &run_sub, harness, &session)?;
    if cancel.is_cancelled() {
        return Err(DraftError::Cancelled {
            detail: " before the prompt was sent".to_owned(),
            cleanup: String::new(),
        });
    }

    let params = prompt_params(harness, model, &session, directory, prompt);
    harness_call(client, "send_prompt", params)
        .map_err(|error| after_create_error(error, "could not send the prompt"))?;
    await_idle(
        client, harness, &session, directory, &run_sub, timeouts, cancel,
    )?;
    Ok(session)
}

/// How many `subscribe-overflow` pushes in a row, with no intervening session
/// progress, are resubscribed before the stream is given up as unusable.
const MAX_CONSECUTIVE_OVERFLOWS: u32 = 8;

/// Wait for the push that names the session `harness create` just made.
///
/// A cancel or the session cap ends the wait; the caller's teardown drops the
/// harness subscription, and there is no known session id to interrupt yet.
fn await_session(
    client: &DoorClient,
    harness: &str,
    title: &str,
    directory: &str,
    create_sub: &str,
    timeouts: DoorTimeouts,
    cancel: &DraftCancel,
) -> Result<String, DraftError> {
    let deadline = Instant::now() + timeouts.session;
    let mut consecutive_overflows = 0_u32;
    loop {
        if cancel.is_cancelled() {
            return Err(DraftError::Cancelled {
                detail: " while waiting for the new session to be named".to_owned(),
                cleanup: String::new(),
            });
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(DraftError::TimedOut {
                reason: format!(
                    "`harness create` was acknowledged but no push named the new session \
                     `{title}` within {:?}; the session id is unknown, so it could not be \
                     interrupted",
                    timeouts.session
                ),
                cleanup: String::new(),
            });
        }
        let wait = remaining.min(CANCEL_POLL);
        let Some(event) = client.next_event(wait) else {
            if client.is_closed() {
                return Err(DraftError::Session {
                    reason: "the door connection closed before the new session was named; \
                             generate again"
                        .to_owned(),
                    cleanup: String::new(),
                });
            }
            continue;
        };
        if event.name() == Some("subscribe-overflow") {
            // The door's push stream skipped frames, but the subscription
            // itself is still live. Re-subscribing with the same id replaces
            // its filter atomically on the door, then a passive list read
            // finds the session even when its create push was skipped.
            consecutive_overflows += 1;
            if consecutive_overflows > MAX_CONSECUTIVE_OVERFLOWS {
                return Err(repeated_overflow_error(&event));
            }
            client
                .subscribe(create_sub, harness, None)
                .map_err(|error| {
                    after_create_error(error, "could not resubscribe after `subscribe-overflow`")
                })?;
            if let Some(found) = find_created_session(client, harness, directory, title) {
                return Ok(found);
            }
            continue;
        }
        if !event.is_harness_event() || event.harness() != Some(harness) {
            continue;
        }
        consecutive_overflows = 0;
        let Some(session) = event.session() else {
            continue;
        };
        if event.title() == Some(title) {
            return Ok(session.to_owned());
        }
    }
}

/// Wait until the session reports `idle`, an error arrives, a cap expires or
/// the person cancels.
///
/// Two caps, as in a run step: the silence window resets on every distinct
/// frame the session pushes, and the turn ceiling is indifferent to progress.
/// A non-interactive session that asks a question and waits produces silence,
/// so the silence cap is the actionable stall error. A `subscribe-overflow`
/// re-subscribes and checks the session's live status/transcript so a skipped
/// `idle` is still seen without waiting out the silence cap.
fn await_idle(
    client: &DoorClient,
    harness: &str,
    session: &str,
    directory: &str,
    subscription: &str,
    timeouts: DoorTimeouts,
    cancel: &DraftCancel,
) -> Result<(), DraftError> {
    let started = Instant::now();
    let mut last_progress = started;
    let mut statuses: HashSet<String> = HashSet::new();
    let mut saw_activity = false;
    let mut consecutive_overflows = 0_u32;
    loop {
        if cancel.is_cancelled() {
            return Err(DraftError::Cancelled {
                detail: " while the session was running".to_owned(),
                cleanup: String::new(),
            });
        }
        let now = Instant::now();
        if now.saturating_duration_since(started) >= timeouts.turn {
            return Err(DraftError::TimedOut {
                reason: format!(
                    "the drafting session did not report idle within the {:?} turn limit; it may \
                     be stuck or waiting for something this non-interactive session cannot \
                     provide",
                    timeouts.turn
                ),
                cleanup: String::new(),
            });
        }
        let quiet = now.saturating_duration_since(last_progress);
        if quiet >= timeouts.idle {
            return Err(DraftError::TimedOut {
                reason: format!(
                    "the drafting session reported no progress for {:?}; it may be waiting for a \
                     question or approval, which this non-interactive session cannot answer",
                    timeouts.idle
                ),
                cleanup: String::new(),
            });
        }
        let wait = CANCEL_POLL.min(timeouts.idle.saturating_sub(quiet)).min(
            timeouts
                .turn
                .saturating_sub(now.saturating_duration_since(started)),
        );
        let Some(event) = client.next_event(wait.max(Duration::from_millis(1))) else {
            if client.is_closed() {
                return Err(DraftError::Session {
                    reason: "the door connection closed while waiting for the drafting session \
                             to finish; generate again"
                        .to_owned(),
                    cleanup: String::new(),
                });
            }
            continue;
        };
        if event.name() == Some("subscribe-overflow") {
            consecutive_overflows += 1;
            if consecutive_overflows > MAX_CONSECUTIVE_OVERFLOWS {
                return Err(repeated_overflow_error(&event));
            }
            client
                .subscribe(subscription, harness, Some(session))
                .map_err(|error| {
                    after_create_error(error, "could not resubscribe after `subscribe-overflow`")
                })?;
            match session_running(client, harness, session, directory) {
                Some(true) => {
                    saw_activity = true;
                    consecutive_overflows = 0;
                    last_progress = Instant::now();
                    continue;
                }
                Some(false) if saw_activity => return Ok(()),
                Some(false) | None => {
                    match probe_transcript_turn(client, harness, session, directory) {
                        TranscriptTurn::Completed => return Ok(()),
                        TranscriptTurn::Failed(message) => {
                            return Err(DraftError::Session {
                                reason: format!("the harness reported an error: {message}"),
                                cleanup: String::new(),
                            });
                        }
                        TranscriptTurn::Unfinished => continue,
                    }
                }
            }
        }
        if !event.is_harness_event()
            || event.harness() != Some(harness)
            || event.session() != Some(session)
        {
            continue;
        }
        consecutive_overflows = 0;
        match event.kind() {
            Some("session-status") => {
                if !statuses.insert(fingerprint(&event)) {
                    continue;
                }
                last_progress = Instant::now();
                match event.state() {
                    Some("idle") => return Ok(()),
                    Some("error") => {
                        return Err(DraftError::Session {
                            reason: format!(
                                "the harness reported session status `error`{}",
                                message_suffix(&event)
                            ),
                            cleanup: String::new(),
                        });
                    }
                    _ => saw_activity = true,
                }
            }
            Some("error") => {
                return Err(DraftError::Session {
                    reason: format!("the harness reported an error{}", message_suffix(&event)),
                    cleanup: String::new(),
                });
            }
            _ => {
                saw_activity = true;
                last_progress = Instant::now();
            }
        }
    }
}

/// Discard pushes already queued before the prompt is sent.
///
/// A `subscribe-overflow` is resubscribed rather than treated as fatal: before
/// `send_prompt` no turn exists yet, so after re-subscribing it is enough to
/// finish draining the pre-prompt pushes.
fn discard_pre_prompt(
    client: &DoorClient,
    subscription: &str,
    harness: &str,
    session: &str,
) -> Result<(), DraftError> {
    let mut consecutive_overflows = 0_u32;
    while let Some(event) = client.next_event(Duration::ZERO) {
        if event.name() == Some("subscribe-overflow") {
            consecutive_overflows += 1;
            if consecutive_overflows > MAX_CONSECUTIVE_OVERFLOWS {
                return Err(repeated_overflow_error(&event));
            }
            client
                .subscribe(subscription, harness, Some(session))
                .map_err(|error| {
                    after_create_error(error, "could not resubscribe after `subscribe-overflow`")
                })?;
        }
    }
    Ok(())
}

/// Interrupt (when asked), stop the workspace-scoped v1 server for the
/// disposable checkout and unsubscribe everything still active, returning
/// notes for any failure or for a successful interrupt.
fn teardown(client: &DoorClient, state: &mut SessionState, interrupt: bool) -> Vec<String> {
    let mut notes = Vec::new();
    if interrupt && let Some(session) = state.session.as_deref() {
        let params = json!({
            "harness": state.harness,
            "session": session,
            "directory": state.directory,
        });
        match harness_call(client, "interrupt", params) {
            Ok(_) => notes.push("the session was interrupted".to_owned()),
            Err(error) => notes.push(format!("interrupt failed: {error}")),
        }
    }
    // OpenCode v1 is workspace-scoped: `harness start` launched a dedicated
    // server with `current_dir(directory)`, and it stays alive after the turn
    // or abort (with LSP/watch children) holding the checkout open. Both
    // `run_session` callers work in a private temporary workspace that is
    // deleted immediately after this returns, so stop that per-directory
    // server now to release the folder on Windows. App-scoped harnesses (dsh,
    // opencode-v2) are never stopped here; a clean stop adds no note.
    if state.harness == "opencode"
        && let Err(error) = harness_call(
            client,
            "stop",
            base_params(&state.harness, &state.directory),
        )
    {
        notes.push(format!("workspace harness stop failed: {error}"));
    }
    for slot in [&mut state.create_sub, &mut state.run_sub] {
        if let Some(subscription) = slot.take()
            && let Err(error) = client.unsubscribe(&subscription)
        {
            notes.push(format!("unsubscribe failed: {error}"));
        }
    }
    notes
}

/// Map an error before `harness create` was acknowledged.
fn before_create_error(error: Error, action: &str) -> DraftError {
    match error {
        Error::DoorUnavailable(reason) => DraftError::DoorUnavailable(reason),
        other => DraftError::Session {
            reason: format!("{action}: {other}"),
            cleanup: String::new(),
        },
    }
}

/// Map an error after `harness create` was acknowledged: the session exists, so
/// a transport loss is a session failure, never an unavailable door.
fn after_create_error(error: Error, action: &str) -> DraftError {
    let reason = match error {
        Error::DoorUnavailable(reason) => {
            format!("{action}: the door connection was lost: {reason}")
        }
        other => format!("{action}: {other}"),
    };
    DraftError::Session {
        reason,
        cleanup: String::new(),
    }
}

/// The error reported when a `subscribe-overflow` storm never lets up even
/// after repeated re-subscribes and reconciliation.
fn repeated_overflow_error(event: &Event) -> DraftError {
    let detail = event
        .frame()
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("the door did not say why");
    DraftError::Session {
        reason: format!(
            "the door kept reporting `subscribe-overflow` and the drafting session's event stream \
             could not be kept up: {detail}"
        ),
        cleanup: String::new(),
    }
}

/// The session id in a `session_record_json` answer (`session`/`session_id`,
/// falling back to `id` on other list shapes).
fn session_id_from_answer(answer: &Value) -> Option<String> {
    ["session", "session_id", "id"]
        .iter()
        .find_map(|key| answer.get(key).and_then(Value::as_str))
        .map(str::to_owned)
}

/// Find the session this call's `harness create` made by its unique title, via
/// the door's runtime session list (`harness sessions`), when a push carrying
/// the name may have been skipped by an overflow.
fn find_created_session(
    client: &DoorClient,
    harness: &str,
    directory: &str,
    title: &str,
) -> Option<String> {
    let answer = harness_call(client, "sessions", base_params(harness, directory)).ok()?;
    let entries = answer.get("sessions")?.as_array()?;
    entries
        .iter()
        .filter(|entry| {
            entry.get("title").and_then(Value::as_str) == Some(title)
                && entry
                    .get("harness")
                    .and_then(Value::as_str)
                    .is_none_or(|id| id == harness)
        })
        .max_by_key(|entry| entry.get("created_ms").and_then(Value::as_i64).unwrap_or(0))
        .and_then(session_id_from_answer)
}

/// Whether the runtime currently tracks `session` as running. `None` means the
/// door did not publish a `running` flag (an older door or an unsupported
/// probe), so the caller falls back to transcript/push evidence.
fn session_running(
    client: &DoorClient,
    harness: &str,
    session: &str,
    directory: &str,
) -> Option<bool> {
    let mut params = base_params(harness, directory);
    insert(&mut params, "session", session);
    let answer = harness_call(client, "session", params).ok()?;
    answer.get("running").and_then(Value::as_bool)
}

/// What a transcript pull proves about the turn after the last user message.
enum TranscriptTurn {
    Completed,
    Failed(String),
    Unfinished,
}

/// Read `harness transcript` for a terminal assistant reply after the latest
/// user message: a completed assistant message without an error proves the
/// turn finished even when its `idle` push was dropped by an overflow.
fn probe_transcript_turn(
    client: &DoorClient,
    harness: &str,
    session: &str,
    directory: &str,
) -> TranscriptTurn {
    let mut params = base_params(harness, directory);
    insert(&mut params, "session", session);
    let Ok(answer) = harness_call(client, "transcript", params) else {
        return TranscriptTurn::Unfinished;
    };
    let Some(messages) = answer.get("messages").and_then(Value::as_array) else {
        return TranscriptTurn::Unfinished;
    };
    let tail = match messages
        .iter()
        .rposition(|m| m.pointer("/message/role").and_then(Value::as_str) == Some("user"))
    {
        Some(index) => &messages[index + 1..],
        None => messages.as_slice(),
    };
    let Some(last) = tail.last() else {
        return TranscriptTurn::Unfinished;
    };
    if last.pointer("/message/role").and_then(Value::as_str) != Some("assistant") {
        return TranscriptTurn::Unfinished;
    }
    if let Some(error) = last
        .pointer("/message/error")
        .filter(|value| !value.is_null())
    {
        let message = match error {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        return TranscriptTurn::Failed(message);
    }
    if last
        .pointer("/message/completed_ms")
        .and_then(Value::as_i64)
        .is_some()
    {
        return TranscriptTurn::Completed;
    }
    TranscriptTurn::Unfinished
}

/// How long [`remove_temporary_tree`] keeps retrying a lock/permission failure
/// before giving up. Long enough for an interrupted session's child processes
/// to exit and release Windows handles, short enough to fit inside the
/// authoring host's shutdown budget.
const REMOVE_LOCK_TIMEOUT: Duration = Duration::from_secs(8);

/// Delay between transient-lock removal attempts.
const REMOVE_RETRY_INTERVAL: Duration = Duration::from_millis(150);

/// Remove a temporary workspace tree this process created (a draft checkout
/// or isolation chat folder), tolerating read-only files and brief Windows
/// sharing/access locks from processes that are still winding down.
///
/// A missing path is `Ok(())`. Non-directory paths and non-transient errors
/// fail immediately; transient lock errors retry with a short sleep until
/// `REMOVE_LOCK_TIMEOUT` and report the latest error if the budget runs out.
pub fn remove_temporary_tree(path: &Path) -> std::io::Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if !metadata.is_dir() {
        return fs::remove_dir_all(path);
    }
    let deadline = Instant::now() + REMOVE_LOCK_TIMEOUT;
    loop {
        match fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                if !is_transient_lock_error(&error) || Instant::now() >= deadline {
                    return Err(error);
                }
                make_writable(path);
                std::thread::sleep(REMOVE_RETRY_INTERVAL);
            }
        }
    }
}

fn is_transient_lock_error(error: &std::io::Error) -> bool {
    #[cfg(windows)]
    {
        // Windows lock/handle codes: 5 ERROR_ACCESS_DENIED, 32
        // ERROR_SHARING_VIOLATION, 33 ERROR_LOCK_VIOLATION, 145
        // ERROR_DIR_NOT_EMPTY (a writer still closing handles inside).
        matches!(error.raw_os_error(), Some(5 | 32 | 33 | 145))
            || error.kind() == std::io::ErrorKind::PermissionDenied
    }
    #[cfg(not(windows))]
    {
        error.kind() == std::io::ErrorKind::PermissionDenied
    }
}

fn make_writable(path: &Path) {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return;
    };
    if metadata.file_type().is_symlink() {
        return;
    }
    let _ = fs::set_permissions(path, writable(metadata.permissions()));
    if metadata.is_dir()
        && let Ok(entries) = fs::read_dir(path)
    {
        for entry in entries.flatten() {
            make_writable(&entry.path());
        }
    }
}

fn writable(mut permissions: fs::Permissions) -> fs::Permissions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        permissions.set_mode(permissions.mode() | 0o700);
    }
    #[cfg(not(unix))]
    {
        permissions.set_readonly(false);
    }
    permissions
}

/// A dedupe key that ignores the `subscription` field, as in a run step: two
/// subscriptions may deliver the same event and the backend repeats some
/// statuses byte-for-byte.
fn fingerprint(event: &Event) -> String {
    json!({
        "harness": event.harness(),
        "session": event.session(),
        "type": event.kind(),
        "data": event.data(),
    })
    .to_string()
}

/// The `data.message` of an error event, as `: message` or empty.
fn message_suffix(event: &Event) -> String {
    let message = event
        .data()
        .and_then(|data| data.get("message"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if message.is_empty() {
        String::new()
    } else {
        format!(": {message}")
    }
}

/// One `harness` method call.
fn harness_call(client: &DoorClient, method: &str, params: Value) -> crate::Result<Value> {
    client.request("harness", json!({"method": method, "params": params}))
}

/// Insert a string field into a params object.
fn insert(params: &mut Value, key: &str, value: &str) {
    if let Value::Object(map) = params {
        map.insert(key.to_owned(), Value::from(value));
    }
}

/// The params every `harness` method that starts or addresses a session needs.
fn base_params(harness: &str, directory: &str) -> Value {
    json!({"harness": harness, "directory": directory})
}

/// The params of `harness send_prompt` for the drafting session.
fn prompt_params(harness: &str, model: &str, session: &str, directory: &str, text: &str) -> Value {
    let mut params = base_params(harness, directory);
    insert(&mut params, "session", session);
    insert(&mut params, "text", text);
    insert(&mut params, "model", model);
    params
}

/// A title unique enough to identify the draft session on a busy harness.
fn session_title() -> String {
    format!("warp-flow author {}", unique_token())
}

/// A subscription name unique within the process and across runs.
fn unique_name(prefix: &str) -> String {
    format!("{prefix}-{}", unique_token())
}

/// Process id, wall time and a counter, so two sessions in one process differ.
fn unique_token() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let ordinal = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{}-{millis}-{ordinal}", std::process::id())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::door::CatalogModel;
    use crate::flows::{FlowRef, FlowSet};
    use crate::graph::StepKind;
    use crate::test_support::TempDir;
    use std::fs;

    const MODEL: &str = "opencode-go/deepseek-v4.1-flash";

    fn catalog() -> Vec<CatalogHarness> {
        vec![
            CatalogHarness {
                id: "dsh".to_owned(),
                label: "DeepSeek (dsh)".to_owned(),
                available: true,
                managed: true,
                models: vec![CatalogModel {
                    key: MODEL.to_owned(),
                    variants: vec!["low".to_owned(), "high".to_owned(), "max".to_owned()],
                }],
                agents: vec![
                    catalog_agent("standard", "primary", false),
                    catalog_agent("chat", "all", false),
                    catalog_agent("secret", "primary", true),
                    catalog_agent("sub", "subagent", false),
                ],
            },
            CatalogHarness {
                id: "opencode-v2".to_owned(),
                label: "opencode v2".to_owned(),
                available: true,
                managed: false,
                models: vec![CatalogModel {
                    key: "opencode-v2/free-model".to_owned(),
                    variants: Vec::new(),
                }],
                agents: vec![
                    catalog_agent("build", "primary", false),
                    catalog_agent("plan", "primary", false),
                ],
            },
        ]
    }

    fn catalog_agent(name: &str, mode: &str, hidden: bool) -> crate::door::CatalogAgent {
        crate::door::CatalogAgent {
            name: name.to_owned(),
            mode: mode.to_owned(),
            hidden,
        }
    }

    fn harness_step(name: &str, revision: u32) -> String {
        format!(
            r#"schema = 3
name = "{name}"
revision = {revision}

[[step]]
id = "code"
kind = "harness"
skill = "code"
harness = "dsh"
model = "{MODEL}"
"#
        )
    }

    fn sample_request() -> DraftRequest {
        let mut request = DraftRequest::new(
            "/work/target",
            "Add lint gates and a review pass to the pipeline.",
            "/work/draft",
        );
        request.example = Some(ExampleFlow::new(
            "warp-flow",
            "implement",
            "schema = 3\nname = \"selected-example-marker\"\nrevision = 1\n",
        ));
        request.existing = FlowContext {
            flows: vec![ExistingFlow {
                id: "implement".to_owned(),
                path: PathBuf::from("/work/target/.flow/workflow.toml"),
                source: FlowRef::Legacy,
                problem: None,
            }],
        };
        request.catalog = catalog();
        request
    }

    #[test]
    fn the_prompt_embeds_the_skill_guide_example_and_context() {
        let request = sample_request();
        let prompt = compose_prompt(&request).expect("the prompt composes");

        assert!(prompt.contains(SKILL), "the shipped skill is embedded");
        assert!(prompt.contains(GUIDE), "the shipped guide is embedded");
        assert!(
            prompt.contains(EXAMPLE_WORKFLOW.trim_end()),
            "the shipped fallback example is embedded"
        );
        assert!(prompt.contains("Add lint gates and a review pass to the pipeline."));
        assert!(prompt.contains("/work/target"));
        assert!(prompt.contains("/work/draft"));
        assert!(
            prompt.contains("/work/draft/.flow/workflow.toml"),
            "the expected draft path is named: {}",
            prompt.len()
        );
        assert!(prompt.contains("Do NOT write to the target repository"));
        assert!(prompt.contains("Do not ask questions"));
        assert!(prompt.contains("revision = 1"));
        assert!(prompt.contains("`implement`"));
        assert!(prompt.contains("/work/target/.flow/workflow.toml"));
        assert!(prompt.contains("harness `dsh`"));
        assert!(prompt.contains(MODEL));
        assert!(prompt.contains("`low`, `high`, `max`"));
        assert!(
            prompt.contains("agents: `standard`, `chat`"),
            "the catalog lists the selectable agents of each harness"
        );
        assert!(
            prompt.contains("harness, model, effort and agent names"),
            "the authoring contract names agents too"
        );
        assert!(prompt.contains("warp-flow / implement"));
        assert!(prompt.contains("selected-example-marker"));
        assert!(
            prompt.contains("reference only"),
            "the selected example is labelled reference only"
        );
    }

    #[test]
    fn the_prompt_names_every_shipped_skill_and_the_example_skeleton() {
        let prompt = compose_prompt(&sample_request()).expect("the prompt composes");
        for skill in [
            "analyze",
            "code",
            "review",
            "summary",
            "merge-conflict",
            "fix-gates",
        ] {
            assert!(
                prompt.contains(&format!("`{skill}`")),
                "the authoring contract names the shipped skill `{skill}`"
            );
        }
        assert!(prompt.contains("six shipped skills"));
        assert!(prompt.contains("language-neutral skeleton"));
        assert!(
            prompt.contains("`REPLACE: ...`"),
            "the placeholder contract is stated"
        );
        assert!(
            prompt.contains("dotnet format --verify-no-changes"),
            "the guide's .NET recipe reaches the drafting session"
        );
    }

    #[test]
    fn the_shipped_example_is_a_language_neutral_skeleton_with_placeholders() {
        let workflow = Workflow::parse(EXAMPLE_WORKFLOW).expect("the example parses");
        workflow.validate().expect("the example validates");
        let ids: Vec<&str> = workflow.steps.iter().map(|step| step.id.as_str()).collect();
        assert_eq!(
            ids,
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
                "cleanup"
            ]
        );
        for step in workflow
            .steps
            .iter()
            .filter(|step| step.kind == StepKind::Gate)
        {
            let command = step.command.as_deref().unwrap_or("");
            assert!(
                command.starts_with("REPLACE:"),
                "gate `{}` carries a placeholder, not a toolchain command: {command}",
                step.id
            );
        }
        for step in workflow
            .steps
            .iter()
            .filter(|step| step.kind == StepKind::Harness)
        {
            assert!(
                step.harness.is_none() && step.model.is_none() && step.effort.is_none(),
                "the skeleton is model-neutral: `{}` names a harness, model or effort",
                step.id
            );
        }
        let example = EXAMPLE_WORKFLOW.to_ascii_lowercase();
        for word in [
            "cargo",
            "clippy",
            "dotnet",
            "scripts/version",
            "scripts/bump",
        ] {
            assert!(
                !example.contains(word),
                "the shipped skeleton must not assume `{word}`"
            );
        }
    }

    #[test]
    fn without_an_example_the_shipped_workflow_is_the_hidden_fallback() {
        let mut request = sample_request();
        request.example = None;
        request.existing = FlowContext::new();
        let prompt = compose_prompt(&request).expect("the prompt composes");

        assert!(prompt.contains("No example workflow was selected"));
        assert!(prompt.contains("Existing flows in the target repository: none"));
        assert!(prompt.contains(EXAMPLE_WORKFLOW.trim_end()));
        assert!(!prompt.contains("Selected example workflow"));
    }

    #[test]
    fn an_empty_description_is_refused_before_a_prompt() {
        let mut request = sample_request();
        request.description = "   \n\t".to_owned();
        assert!(matches!(
            compose_prompt(&request),
            Err(DraftError::EmptyDescription)
        ));
    }

    #[test]
    fn the_draft_workspace_must_be_outside_the_target_repository() {
        let mut request = sample_request();
        request.workspace = request.target.clone();
        let error = compose_prompt(&request).expect_err("the target is not a draft workspace");
        assert!(matches!(error, DraftError::SharedWorkspace { .. }));
        assert!(error.to_string().contains("outside the target repository"));

        let mut request = sample_request();
        request.workspace = PathBuf::from("/work/target/.draft");
        assert!(matches!(
            compose_prompt(&request),
            Err(DraftError::SharedWorkspace { .. })
        ));

        let mut request = sample_request();
        request.target = PathBuf::from("/work/draft/repo");
        assert!(matches!(
            compose_prompt(&request),
            Err(DraftError::SharedWorkspace { .. })
        ));
    }

    #[test]
    fn an_accepted_draft_is_normalized_to_revision_one() {
        let workflow = accept_draft(&harness_step("lint", 9), &catalog()).expect("valid draft");
        assert_eq!(workflow.revision, 1);
        assert_eq!(workflow.name, "lint");
        let toml = workflow.to_toml().expect("the normalized graph serializes");
        assert!(toml.contains("revision = 1"), "{toml}");
        assert!(!toml.contains("revision = 9"), "{toml}");
    }

    #[test]
    fn malformed_toml_and_invalid_graphs_are_refused() {
        for (source, needle) in [
            ("not toml at all", "not a valid workflow"),
            (
                &harness_step("lint", 1).replace(
                    "model = \"opencode-go/deepseek-v4.1-flash\"",
                    "model = \"opencode-go/deepseek-v4.1-flash\"\ndepends_on = [\"missing\"]",
                ),
                "unknown step",
            ),
        ] {
            let error = accept_draft(source, &catalog()).expect_err("broken draft");
            let text = error.to_string();
            assert!(
                matches!(error, DraftError::InvalidWorkflow { .. }),
                "{text}"
            );
            assert!(text.contains("not a valid workflow"), "{text}");
            assert!(text.contains(needle), "{text}");
        }
    }

    #[test]
    fn based_on_is_not_a_workflow_field() {
        let source = format!(
            "based_on = \"warp-flow / implement\"\n{}",
            harness_step("lint", 1)
        );
        let error = accept_draft(&source, &catalog()).expect_err("based_on is unknown");
        let text = error.to_string();
        assert!(
            matches!(error, DraftError::InvalidWorkflow { .. }),
            "{text}"
        );
        assert!(text.contains("based_on"), "{text}");
    }

    #[test]
    fn a_draft_with_no_enabled_step_is_refused() {
        let source = harness_step("lint", 1).replace(
            "kind = \"harness\"\nskill = \"code\"\nharness = \"dsh\"\nmodel = \"opencode-go/deepseek-v4.1-flash\"",
            "kind = \"harness\"\nskill = \"code\"\nenabled = false",
        );
        let error = accept_draft(&source, &catalog()).expect_err("nothing enabled");
        assert!(matches!(error, DraftError::NoEnabledStep), "{error}");
        assert!(error.to_string().contains("no enabled step"));
    }

    #[test]
    fn an_enabled_step_must_name_a_shipped_skill_but_a_disabled_one_is_skipped() {
        let source = harness_step("lint", 1).replace("skill = \"code\"", "skill = \"repair\"");
        let error = accept_draft(&source, &catalog()).expect_err("unshipped skill");
        assert!(
            matches!(error, DraftError::UnshippedSkill { .. }),
            "{error}"
        );
        let text = error.to_string();
        assert!(text.contains("`repair`"), "{text}");
        assert!(text.contains("does not ship"), "{text}");

        let source = format!(
            "{}\n[[step]]\nid = \"ghost\"\nkind = \"harness\"\nskill = \"not-shipped\"\n\
             enabled = false\n",
            harness_step("lint", 1)
        );
        accept_draft(&source, &catalog()).expect("a disabled step is not checked");
    }

    #[test]
    fn catalog_names_are_honoured_exactly_or_refused() {
        let valid = accept_draft(&harness_step("lint", 1), &catalog()).expect("valid names");
        assert_eq!(valid.name, "lint");

        let unknown_harness =
            harness_step("lint", 1).replace("harness = \"dsh\"", "harness = \"missing-harness\"");
        let error = accept_draft(&unknown_harness, &catalog()).expect_err("unknown harness");
        let text = error.to_string();
        assert!(matches!(error, DraftError::UnknownHarness { .. }), "{text}");
        assert!(text.contains("missing-harness"), "{text}");
        assert!(text.contains("dsh"), "{text}");

        let wrong_model = harness_step("lint", 1)
            .replace(MODEL, "opencode-v2/free-model")
            .replace("harness = \"dsh\"", "harness = \"dsh\"");
        let error = accept_draft(&wrong_model, &catalog()).expect_err("model not on harness");
        let text = error.to_string();
        assert!(matches!(error, DraftError::UnknownModel { .. }), "{text}");
        assert!(text.contains("harness `dsh`"), "{text}");

        let wrong_effort = format!("{}\neffort = \"extreme\"\n", harness_step("lint", 1));
        let error = accept_draft(&wrong_effort, &catalog()).expect_err("unknown effort");
        let text = error.to_string();
        assert!(matches!(error, DraftError::UnknownEffort { .. }), "{text}");
        assert!(text.contains("extreme"), "{text}");
        assert!(text.contains("low, high, max"), "{text}");

        let valid_effort = format!("{}\neffort = \"high\"\n", harness_step("lint", 1));
        accept_draft(&valid_effort, &catalog()).expect("the effort is a variant");

        // A model without a harness may be published by any harness.
        let model_without_harness = harness_step("lint", 1).replace("harness = \"dsh\"\n", "");
        accept_draft(&model_without_harness, &catalog()).expect("dsh publishes the model");

        // A harness that publishes no model is refused only when no model is
        // named for it.
        let mut catalog = catalog();
        catalog.push(CatalogHarness {
            id: "empty".to_owned(),
            label: "empty harness".to_owned(),
            available: true,
            managed: true,
            models: Vec::new(),
            agents: Vec::new(),
        });
        let empty_harness = harness_step("lint", 1)
            .replace("harness = \"dsh\"", "harness = \"empty\"")
            .replace(&format!("model = \"{MODEL}\"\n"), "");
        let error = accept_draft(&empty_harness, &catalog).expect_err("no model to run");
        assert!(
            matches!(error, DraftError::HarnessWithoutModel { .. }),
            "{error}"
        );

        // An empty catalog still accepts a draft that leaves every choice unset.
        let unset = harness_step("lint", 1)
            .replace("harness = \"dsh\"\n", "")
            .replace(&format!("model = \"{MODEL}\"\n"), "");
        accept_draft(&unset, &[]).expect("no name to validate");
    }

    #[test]
    fn agent_names_are_checked_against_their_harness() {
        let valid = format!("{}\nagent = \"standard\"\n", harness_step("lint", 1));
        accept_draft(&valid, &catalog()).expect("dsh publishes standard");

        let wrong_harness = format!("{}\nagent = \"plan\"\n", harness_step("lint", 1));
        let error =
            accept_draft(&wrong_harness, &catalog()).expect_err("dsh does not publish plan");
        let text = error.to_string();
        assert!(matches!(error, DraftError::UnknownAgent { .. }), "{text}");
        assert!(
            text.contains("plan") && text.contains("harness `dsh`"),
            "{text}"
        );
        assert!(
            text.contains("standard"),
            "it lists what dsh publishes: {text}"
        );

        let hidden = format!("{}\nagent = \"secret\"\n", harness_step("lint", 1));
        assert!(
            accept_draft(&hidden, &catalog()).is_err(),
            "a hidden agent is not selectable"
        );
        let sub = format!("{}\nagent = \"sub\"\n", harness_step("lint", 1));
        assert!(
            accept_draft(&sub, &catalog()).is_err(),
            "a subagent-only agent is not selectable"
        );

        let opencode = harness_step("lint", 1)
            .replace("harness = \"dsh\"", "harness = \"opencode-v2\"")
            .replace(MODEL, "opencode-v2/free-model");
        accept_draft(&format!("{opencode}\nagent = \"plan\"\n"), &catalog())
            .expect("plan is selectable on opencode-v2");

        // An agent without a harness follows the engine's preferred harness.
        let unset = harness_step("lint", 1)
            .replace("harness = \"dsh\"\n", "")
            .replace(&format!("model = \"{MODEL}\"\n"), "");
        accept_draft(&format!("{unset}\nagent = \"standard\"\n"), &catalog())
            .expect("the preferred harness publishes standard");
        let error = accept_draft(&format!("{unset}\nagent = \"plan\"\n"), &catalog())
            .expect_err("the preferred harness does not publish plan");
        assert!(matches!(error, DraftError::UnknownAgent { .. }), "{error}");
        let error = accept_draft(&format!("{unset}\nagent = \"standard\"\n"), &[])
            .expect_err("an empty catalog publishes no agent");
        let text = error.to_string();
        assert!(
            text.contains("any harness in the catalog") && text.contains("standard"),
            "{text}"
        );
    }

    #[test]
    fn the_proposed_name_is_validated_by_the_flow_store_rules() {
        for name in ["Bad", "my_flow", "1flow", "workflow", &"a".repeat(49)] {
            let source = harness_step(name, 1);
            let error = accept_draft(&source, &catalog()).expect_err("invalid flow name");
            let text = error.to_string();
            assert!(matches!(error, DraftError::InvalidName { .. }), "{text}");
            assert!(text.contains("not a valid flow id"), "{text}");
        }
        let error =
            accept_draft(&harness_step("workflow", 1), &catalog()).expect_err("the reserved id");
        assert!(error.to_string().contains("reserved"), "{error}");
    }

    #[test]
    fn the_artifact_read_only_looks_at_the_expected_path() {
        let dir = TempDir::new();
        let workspace = dir.path().join("draft");
        fs::create_dir_all(workspace.join(".flow/other")).expect("workspace folder");
        fs::write(workspace.join(".flow/other.toml"), harness_step("lint", 3))
            .expect("a different flow file");

        let error = read_artifact(&workspace, &catalog()).expect_err("no expected artifact");
        assert!(
            matches!(error, DraftError::MissingArtifact { .. }),
            "{error}"
        );
        assert!(error.to_string().contains(".flow/workflow.toml"), "{error}");

        fs::write(draft_artifact_path(&workspace), harness_step("lint", 3))
            .expect("the expected artifact");
        let workflow = read_artifact(&workspace, &catalog()).expect("the artifact reads");
        assert_eq!(workflow.name, "lint");
        assert_eq!(workflow.revision, 1);
    }

    #[cfg(unix)]
    #[test]
    fn an_artifact_symlink_outside_the_workspace_is_refused() {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new();
        let workspace = dir.path().join("draft");
        fs::create_dir_all(workspace.join(".flow")).expect("workspace .flow");
        let outside = dir.path().join("outside.toml");
        fs::write(&outside, harness_step("lint", 1)).expect("outside flow");
        symlink(&outside, draft_artifact_path(&workspace)).expect("symlink the artifact");

        let error = read_artifact(&workspace, &catalog()).expect_err("the symlink escapes");
        assert!(
            matches!(error, DraftError::ArtifactOutsideWorkspace { .. }),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn clearing_the_expected_path_never_follows_a_flow_folder_outside_the_workspace() {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new();
        let workspace = dir.path().join("draft");
        let target = dir.path().join("target");
        fs::create_dir_all(&workspace).expect("draft workspace");
        fs::create_dir_all(target.join(".flow")).expect("target .flow");
        let target_flow = target.join(".flow/workflow.toml");
        fs::write(&target_flow, harness_step("existing", 1)).expect("target flow");
        symlink(target.join(".flow"), workspace.join(".flow")).expect("flow folder symlink");

        let error = clear_artifact(&workspace).expect_err("the flow folder escapes");
        assert!(matches!(error, DraftError::WorkspaceIo { .. }), "{error}");
        assert!(
            error
                .to_string()
                .contains("resolves outside the draft workspace")
        );
        assert!(
            target_flow.exists(),
            "clearing the draft path must not remove a target flow"
        );
    }

    #[test]
    fn flow_context_keeps_legacy_names_paths_and_problems() {
        let dir = TempDir::new();
        let flow = dir.path().join(".flow");
        fs::create_dir_all(&flow).expect("flow folder");
        fs::write(flow.join("workflow.toml"), harness_step("implement", 2)).expect("legacy flow");
        fs::write(flow.join("broken.toml"), "not toml").expect("broken named flow");

        let set = FlowSet::discover(dir.path()).expect("discover");
        let context = FlowContext::from_set(&set);
        assert_eq!(context.flows.len(), 2);
        let legacy = &context.flows[0];
        assert_eq!(legacy.id, "implement");
        assert_eq!(legacy.source, FlowRef::Legacy);
        assert_eq!(legacy.path, flow.join("workflow.toml"));
        assert!(legacy.problem.is_none());
        let broken = &context.flows[1];
        assert_eq!(broken.id, "broken");
        assert_eq!(broken.source, FlowRef::Named("broken".to_owned()));
        assert!(broken.problem.is_some());
    }

    #[test]
    fn the_session_default_prefers_an_available_managed_harness() {
        let choice = choose_session_model(&catalog()).expect("a harness");
        assert_eq!(choice.harness, "dsh");
        assert_eq!(choice.model, MODEL);

        let mut stopped = catalog();
        stopped[0].available = false;
        let choice = choose_session_model(&stopped).expect("an available harness wins");
        assert_eq!(choice.harness, "opencode-v2");

        let mut none_available = catalog();
        none_available[0].available = false;
        none_available[1].available = false;
        let choice = choose_session_model(&none_available).expect("dsh is still preferred");
        assert_eq!(choice.harness, "dsh");

        let mut no_models = catalog();
        no_models[0].models.clear();
        no_models[1].models[0].variants.clear();
        let choice = choose_session_model(&no_models).expect("falls through to the second");
        assert_eq!(choice.harness, "opencode-v2");

        let error = choose_session_model(&[]).expect_err("empty catalog");
        assert!(matches!(error, DraftError::NoSessionModel(_)), "{error}");
        assert!(error.to_string().contains("publishes no harness"));
    }

    #[test]
    fn temporary_tree_removal_removes_nested_trees_and_accepts_missing_paths() {
        let dir = TempDir::new();
        let tree = dir.path().join("draft-tree");
        fs::create_dir_all(tree.join(".flow/sub")).expect("nested dirs");
        fs::write(tree.join(".flow/workflow.toml"), "schema = 3\n").expect("flow file");
        fs::write(tree.join(".flow/sub/named.toml"), "schema = 3\n").expect("named flow");

        remove_temporary_tree(&tree).expect("nested tree is removed");
        assert!(!tree.exists());
        remove_temporary_tree(&tree).expect("an already-removed tree is Ok");
    }

    #[test]
    fn temporary_tree_removal_fails_fast_on_a_non_directory_without_touching_it() {
        let dir = TempDir::new();
        let file = dir.path().join("not-a-dir");
        fs::write(&file, "left behind\n").expect("file at tree path");
        let started = Instant::now();
        let error = remove_temporary_tree(&file).expect_err("a regular file is not a tree");
        assert!(error.kind() != std::io::ErrorKind::NotFound);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "non-directory failure does not burn the lock retry budget: {:?}",
            started.elapsed()
        );
        assert!(file.exists());
    }

    #[test]
    fn temporary_tree_removal_repairs_read_only_permissions_before_retrying() {
        let dir = TempDir::new();
        let tree = dir.path().join("readonly-tree");
        let nested = tree.join("locked");
        fs::create_dir_all(&nested).expect("locked dir");
        let inner = nested.join("draft.toml");
        fs::write(&inner, "schema = 3\n").expect("inner file");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&inner, fs::Permissions::from_mode(0o444)).expect("read-only file");
            fs::set_permissions(&nested, fs::Permissions::from_mode(0o555))
                .expect("locked dir mode");
        }
        #[cfg(not(unix))]
        {
            let mut perms = fs::metadata(&inner).expect("meta").permissions();
            perms.set_readonly(true);
            let _ = fs::set_permissions(&inner, perms);
        }

        remove_temporary_tree(&tree).expect("read-only debris is made writable and removed");
        assert!(!tree.exists());
    }
}
