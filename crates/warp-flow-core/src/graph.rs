//! The declarative workflow: a TOML graph of steps (ADR-0010).
//!
//! A repository's template lives at `.flow/workflow.toml` ([`crate::layout`])
//! and is copied into the issue folder at run start; once revisions land (S2)
//! the engine reads that copy again at every step boundary. S1's runner holds
//! one validated graph for the whole run. This module owns the shape, the
//! validation and the "what can run next" question; the engine loop is in
//! [`crate::run`].

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// The only workflow schema this engine understands.
///
/// Schema 2 made the workflow the repository's only flow document: a gate step
/// carries its own command, and the merge policy moved onto the merge step
/// (ADR-0015). Schema 3 replaced the single `rework_to` field with a list of
/// [`Edge`]s (ADR-0023): a step may declare any number of back-edges, each with
/// its own trigger and budget, and a gate may take one.
const SCHEMA: u32 = 3;

/// The steps a run may have in flight at once when the file does not say.
const DEFAULT_MAX_PARALLEL: u32 = 2;

/// The working directory a gate step gets when it does not name one.
const DEFAULT_CWD: &str = ".";

/// The timeout a gate step gets when it does not name one.
const DEFAULT_TIMEOUT_SECS: u64 = 900;

/// The longest harness agent name a step may declare, in bytes.
///
/// It is the same bound a flow-owned agent id stays inside, so an agent the
/// isolation policy installs can always be named by a step.
const MAX_AGENT_NAME_LEN: usize = 64;

/// How many times an edge may be taken when the file does not say.
pub const DEFAULT_EDGE_MAX: u32 = 1;

/// What a step does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepKind {
    /// A harness session performs the step and writes its artifact.
    Harness,
    /// A gate command checks a step's result.
    ///
    /// A gate step carries its own `command`, `cwd` and `timeout_secs`: a gate
    /// is a step, not a separate document (ADR-0015).
    Gate,
    /// The engine writes the deterministic closing report (`summary.md`).
    ///
    /// It reads the issue folder's own records — spec, tasks, gate evidence,
    /// reviews, repairs and the run log — and never calls a harness. It is
    /// engine work like `cleanup`: not per task, and it carries nothing to run.
    Summary,
    /// The merge queue lands the task's branch into `main`.
    ///
    /// A merge step is always per task, and it carries no `skill` or `command`:
    /// the gates it runs are the gate steps it depends on, and its `mode` and
    /// `push` fields are the repository's merge policy.
    Merge,
    /// The run pauses on a question for a person.
    Question,
    /// The run's closing housekeeping step (ADR-0021).
    ///
    /// It is not per task and carries no command, skill or session: the engine
    /// removes the worktrees and branches the run's own queue left behind.
    Cleanup,
}

/// The question shape a question step asks when it omits `ask` (ADR-0034).
pub const DEFAULT_QUESTION_ASK: &str = "approve";

/// Every question shape a `kind = "question"` step may declare, in the order
/// the editor offers them.
pub const QUESTION_ASKS: [&str; 4] = ["approve", "select", "multi", "text"];

/// The most options a `select` or `multi` question may offer.
pub const MAX_QUESTION_OPTIONS: usize = 20;

/// The longest option value, in Unicode scalar values.
pub const MAX_QUESTION_OPTION_CHARS: usize = 120;

/// The longest free-text answer a `text` question accepts, in Unicode scalar
/// values.
pub const MAX_TEXT_ANSWER_CHARS: usize = 4000;

/// How a question step asks its question (ADR-0034).
///
/// `approve` is the historical yes/no approval; `select` picks exactly one
/// option; `multi` picks one or more options; `text` takes free text. Only an
/// approval has `yes`/`no` answers, so only an approval can raise an
/// `answer_yes`/`answer_no` edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestionAsk {
    /// The existing yes/no approval with `options: yes, no`.
    Approve,
    /// Pick exactly one declared option.
    Select,
    /// Pick one or more declared options.
    Multi,
    /// Write non-empty text.
    Text,
}

impl QuestionAsk {
    /// The word the file writes for this shape.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::Select => "select",
            Self::Multi => "multi",
            Self::Text => "text",
        }
    }

    /// Parse one of the four shape words.
    pub fn parse(word: &str) -> Option<Self> {
        match word {
            "approve" => Some(Self::Approve),
            "select" => Some(Self::Select),
            "multi" => Some(Self::Multi),
            "text" => Some(Self::Text),
            _ => None,
        }
    }

    /// Whether the shape asks for something other than yes/no, and so has no
    /// `answer_yes`/`answer_no` vocabulary and no outgoing answer edge.
    pub fn is_typed(self) -> bool {
        !matches!(self, Self::Approve)
    }

    /// Whether the shape carries a declared `options` list.
    pub fn takes_options(self) -> bool {
        matches!(self, Self::Select | Self::Multi)
    }
}

/// How serious a collected workflow diagnostic is.
///
/// Ordering is deliberate: `Error` sorts before `Warning` and `Info`, so
/// sorting a collected list puts the blocking findings first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// Blocking: the flow must not be saved or run until this is fixed.
    Error,
    /// Advisory: the flow can run, but something is likely wrong.
    Warning,
    /// Contextual note; never blocks.
    Info,
}

impl Severity {
    /// The lowercase word text surfaces print for this severity.
    pub fn label(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Info => "info",
        }
    }

    /// Whether a finding at this severity blocks saving or starting.
    pub fn is_blocking(self) -> bool {
        matches!(self, Self::Error)
    }
}

/// One collected validation or lint finding.
///
/// [`Workflow::validate`] still stops at the first refusal (the engine's
/// historical contract); [`Workflow::diagnostics`] collects every finding with
/// a stable machine code, the thing it is about, a human reason and a concrete
/// fix hint. The check surfaces and the CLI render these directly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// Stable machine identity for the kind of finding, such as
    /// `replace-placeholder` or `edge-non-ancestor`.
    pub code: &'static str,
    /// How serious the finding is.
    pub severity: Severity,
    /// What the finding is about: a step id, an artifact path, a flow id or a
    /// key. May be empty for a graph-wide finding.
    pub subject: String,
    /// The human-readable reason.
    pub message: String,
    /// What a person can do about it.
    pub fix: String,
}

impl Diagnostic {
    /// A blocking finding.
    pub fn error(
        code: &'static str,
        subject: impl Into<String>,
        message: impl Into<String>,
        fix: impl Into<String>,
    ) -> Self {
        Self {
            code,
            severity: Severity::Error,
            subject: subject.into(),
            message: message.into(),
            fix: fix.into(),
        }
    }

    /// An advisory finding.
    pub fn warning(
        code: &'static str,
        subject: impl Into<String>,
        message: impl Into<String>,
        fix: impl Into<String>,
    ) -> Self {
        Self {
            code,
            severity: Severity::Warning,
            subject: subject.into(),
            message: message.into(),
            fix: fix.into(),
        }
    }

    /// An informational finding.
    pub fn info(
        code: &'static str,
        subject: impl Into<String>,
        message: impl Into<String>,
        fix: impl Into<String>,
    ) -> Self {
        Self {
            code,
            severity: Severity::Info,
            subject: subject.into(),
            message: message.into(),
            fix: fix.into(),
        }
    }
}

/// The skill that marks a review step.
pub const REVIEW_SKILL: &str = "review";

/// One node of a workflow graph.
///
/// A step's place is its `depends_on`, and an omitted `depends_on` means "every
/// step declared before me" (ADR-0018): the file is read downwards the way it is
/// written, and naming steps is how a step breaks out of that — for a fork, a
/// branch, or a root declared after others. Several dependencies fork and join,
/// and two steps that wait for the same thing may run at the same time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// The step's id: unique in the workflow, and what `depends_on` names.
    pub id: String,
    /// What kind of step it is.
    pub kind: StepKind,
    /// Whether the step runs. A disabled step stays in the graph and never
    /// runs; its dependents inherit its own dependencies, so the pipeline
    /// closes over it instead of breaking.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// The skill document a harness step hands to its session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<String>,
    /// The harness a harness step's session runs in. Unset means the engine
    /// picks one from the door's catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    /// The model a harness step's session asks for. A model belongs to one
    /// harness, so naming one also chooses the harness.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// How hard the session is asked to think: one of the chosen model's
    /// variants. Unset means the model's own default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The harness agent a harness step's session runs as. Unset means the
    /// harness default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Disconnect the harness's runtime MCP servers for this step's session on
    /// this workspace and reconnect them when the step ends. Harness steps
    /// only; default `false`. The step fails closed if the harness or door
    /// cannot turn MCP off.
    #[serde(default, skip_serializing_if = "is_false")]
    pub disable_mcp: bool,
    /// The shell command a gate step runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// The shell command a gate step runs on Windows, replacing `command`
    /// there. Unset means the same command runs on both platforms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_windows: Option<String>,
    /// The folder a gate step's command runs in, relative to the tree the step
    /// measures. Unset means that tree's root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// How long a gate step may run before it fails. Unset means 900 seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// The steps that must finish before this one starts.
    ///
    /// Three states, and the difference between the first two is the whole
    /// point (ADR-0018):
    ///
    /// - **omitted** — wait for every step declared before this one. The file
    ///   reads downwards, so a pipeline needs no edges at all.
    /// - **`depends_on = []`** — wait for nothing: a root, wherever it is
    ///   declared. This is how two entry points are expressed.
    /// - **a list** — wait for exactly those, and for nothing else. A branch
    ///   names the step it leaves from, so it runs beside its siblings instead
    ///   of after them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depends_on: Option<Vec<String>>,
    /// The artifact the step writes, relative to the issue folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub produces: Option<String>,
    /// The back-edges this step may take, each with its own trigger and budget.
    ///
    /// An edge is not a dependency. It never moves a step in the graph
    /// (ADR-0014, ADR-0018) and [`Workflow::check_acyclic`] never walks it,
    /// which is what lets a workflow describe a bounded loop and stay acyclic.
    /// A step may declare any number of them, and the target may be any step —
    /// not only one this step waits for (ADR-0023).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edges: Vec<Edge>,
    /// Whether the step runs once per ready task rather than once per run.
    #[serde(default)]
    pub per_task: bool,
    /// How a question step asks its question (ADR-0034): `approve`, `select`,
    /// `multi` or `text`. Unset means `approve`; any other word is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<String>,
    /// The options a `select` or `multi` question offers, in order. Required
    /// for those shapes and refused on an `approve` or `text` question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<String>>,
    /// A merge step's mode: `local` or `pr` (ADR-0035). Unset means `local`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// Whether a merge step may push. Unset means it may not.
    #[serde(default)]
    pub push: bool,
    /// The per-task harness step that resolves a merge's conflict, if any.
    ///
    /// A merge step may name the step that resolves its conflict (ADR-0020).
    /// The named step is never an ordinary candidate: it runs inside the
    /// merge's turn, and [`Workflow::validate`] holds it to the shape that
    /// makes that safe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_conflict: Option<String>,
    /// The per-task harness step that fixes a failed per-task gate, if any.
    ///
    /// The merge queue re-runs the per-task gates above a merge on the rebased
    /// task branch (ADR-0019). When one fails, retrying the identical merge can
    /// only fail again: the branch has not changed. A merge may name the step
    /// that repairs it (ADR-0024), and the engine runs that step inside the
    /// merge's turn before the next attempt — the same shape as `on_conflict`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_gate_failed: Option<String>,
}

/// What makes a step take one of its back-edges.
///
/// Every trigger is something the engine already reads from a file or an exit
/// code — never a model's opinion of itself (ADR-0008). The vocabulary is
/// closed: a word this engine does not know is refused when the workflow is
/// validated, not guessed at when a run reaches it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    /// The step's `produces` artifact carries `verdict: changes` in its front
    /// matter. The one trigger a harness step can raise (ADR-0016).
    VerdictChanges,
    /// The step's `produces` artifact carries `verdict: ready`. Rarely useful
    /// on its own — it is the ordinary path — but it lets a graph say "when
    /// this is ready, go back and redo that" without a second step.
    VerdictReady,
    /// A gate step's command exited non-zero. This is the trigger that makes
    /// "the tests failed, go back to the code" expressible (ADR-0023).
    GateFailed,
    /// A gate step's command exited zero.
    GatePassed,
    /// The question this step asked was answered with `no` — or with any
    /// answer that is not `yes`, which is what an approval means.
    AnswerNo,
    /// The question this step asked was answered with `yes`.
    AnswerYes,
    /// The harness step reported `blocked` — its own session could not finish.
    ///
    /// A gate has no session to block: its `Blocked` report is an exit code,
    /// which is `gate_failed`. Validation refuses the trigger on a gate so a
    /// graph cannot name an edge that never fires.
    Blocked,
}

impl Trigger {
    /// The word the file writes, for an error a person reads.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::VerdictChanges => "verdict_changes",
            Self::VerdictReady => "verdict_ready",
            Self::GateFailed => "gate_failed",
            Self::GatePassed => "gate_passed",
            Self::AnswerNo => "answer_no",
            Self::AnswerYes => "answer_yes",
            Self::Blocked => "blocked",
        }
    }

    /// Every trigger, in the order the editor offers them.
    pub const ALL: [Self; 7] = [
        Self::VerdictChanges,
        Self::VerdictReady,
        Self::GateFailed,
        Self::GatePassed,
        Self::AnswerNo,
        Self::AnswerYes,
        Self::Blocked,
    ];

    /// Whether a step of `kind` can raise this trigger at all.
    ///
    /// A gate cannot write an artifact, so it can never raise a verdict; a
    /// harness step has no exit code, so it can never raise `gate_failed`. A
    /// gate's failed command is its exit code, so it cannot raise `blocked`
    /// either: only a harness session reports that. The check exists so a
    /// graph that names an impossible trigger is refused before the run starts
    /// rather than silently never firing.
    pub fn fits(self, kind: StepKind) -> bool {
        match self {
            Self::VerdictChanges | Self::VerdictReady => kind == StepKind::Harness,
            Self::GateFailed | Self::GatePassed => kind == StepKind::Gate,
            Self::AnswerNo | Self::AnswerYes => kind == StepKind::Question,
            Self::Blocked => kind == StepKind::Harness,
        }
    }
}

/// What happens when an edge's budget is spent with no round taking the other
/// path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnExhausted {
    /// Stop the run: the loop ran its course and the work is not ready. The
    /// default, and the safe one — a loop that cannot converge is a run that
    /// should not keep spending sessions.
    Block,
    /// Let the run walk on as if the edge had not fired. For a loop whose
    /// failure is tolerable — a review that never clears still lets the run
    /// finish and report.
    Continue,
}

impl OnExhausted {
    /// The word the file writes.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Block => "block",
            Self::Continue => "continue",
        }
    }
}

/// One back-edge: where the work goes, what makes it go, and how often.
///
/// A step declares these in its `edges` list. The target may be any step in the
/// graph — an ancestor, a sibling branch, or a step that only becomes reachable
/// through the edge itself — because the engine does not walk the graph to take
/// an edge; it un-completes the steps between the target and the sender and
/// lets the ordinary scheduler walk forward again (ADR-0023).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edge {
    /// The step the work goes back to.
    pub to: String,
    /// What makes this step take the edge.
    pub when: Trigger,
    /// How many times the edge may be taken before [`Edge::on_exhausted`]
    /// applies. Unset means [`DEFAULT_EDGE_MAX`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
    /// What happens when the budget is spent. Unset means
    /// [`OnExhausted::Block`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_exhausted: Option<OnExhausted>,
}

impl Edge {
    /// How many times this edge may be taken.
    pub fn budget(&self) -> u32 {
        self.max.unwrap_or(DEFAULT_EDGE_MAX)
    }

    /// What happens when the budget is spent.
    pub fn exhausted(&self) -> OnExhausted {
        self.on_exhausted.unwrap_or(OnExhausted::Block)
    }

    /// The edge as the log records it: `to:trigger`, which is what makes two
    /// edges on one step distinguishable in `run.md`'s rows.
    pub fn key(&self) -> String {
        format!("{}:{}", self.to, self.when.as_str())
    }
}

/// The default for a field that is on unless the file says otherwise.
fn yes() -> bool {
    true
}

/// Whether a `false` default should be omitted from serialized TOML.
fn is_false(value: &bool) -> bool {
    !*value
}

/// A declared optional name, with an empty or whitespace-only string read as
/// unset.
///
/// ADR-0017 makes an empty `harness`, `model` or `effort` the engine's choice,
/// so a hand-edited `harness = ""` delegates the pick instead of asking the
/// door for a harness named `""`.
fn declared(value: Option<&str>) -> Option<&str> {
    value.filter(|name| !name.trim().is_empty())
}

/// Whether a gate command is still an unfilled `REPLACE:` placeholder.
///
/// Leading whitespace is ignored so a hand-indented command is still caught;
/// the placeholder is the shipped menu's and the example guide's convention
/// (`command = "REPLACE: the repository's test command"`).
pub fn is_placeholder_command(command: &str) -> bool {
    command.trim_start().starts_with("REPLACE:")
}

/// Whether `name` is a valid harness agent name.
///
/// A valid name starts with an ASCII letter or digit and continues with ASCII
/// letters, digits, `.`, `_` or `-`, at most [`MAX_AGENT_NAME_LEN`]
/// characters. The door hands the name to a harness's session create, so the
/// grammar is checked here, before a run starts, rather than at the door.
pub(crate) fn is_valid_agent_name(name: &str) -> bool {
    let mut characters = name.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    name.len() <= MAX_AGENT_NAME_LEN
        && first.is_ascii_alphanumeric()
        && characters.all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
        })
}

impl Step {
    /// The merge mode this step declares: `local` when `mode` is omitted.
    ///
    /// The engine knows two modes: `local` lands the task branch on `main`
    /// itself, and `pr` pushes the branch and waits for a person to merge a
    /// pull request (ADR-0035). Validation refuses any other word.
    pub fn merge_mode(&self) -> &str {
        self.mode.as_deref().unwrap_or("local")
    }

    /// Whether this is a merge step in PR mode.
    pub fn is_pr_merge(&self) -> bool {
        self.kind == StepKind::Merge && self.merge_mode() == "pr"
    }

    /// The harness this step declares, with an empty value read as unset.
    pub(crate) fn declared_harness(&self) -> Option<&str> {
        declared(self.harness.as_deref())
    }

    /// The model this step declares, with an empty value read as unset.
    pub(crate) fn declared_model(&self) -> Option<&str> {
        declared(self.model.as_deref())
    }

    /// The effort this step declares, with an empty value read as unset.
    pub(crate) fn declared_effort(&self) -> Option<&str> {
        declared(self.effort.as_deref())
    }

    /// The harness agent this step declares, with an empty value read as
    /// unset and surrounding whitespace ignored.
    pub(crate) fn declared_agent(&self) -> Option<&str> {
        declared(self.agent.as_deref()).map(str::trim)
    }

    /// The question shape this step declares: `approve` when `ask` is omitted,
    /// and `None` when `ask` names a shape this engine does not know.
    pub fn question_ask(&self) -> Option<QuestionAsk> {
        QuestionAsk::parse(self.ask.as_deref().unwrap_or(DEFAULT_QUESTION_ASK))
    }

    /// The steps this one names, with an omitted set read as empty.
    ///
    /// This is what the *file* says. [`Workflow::dependencies`] is what the run
    /// waits for, which for an omitted set is every step declared before it.
    pub fn named_dependencies(&self) -> &[String] {
        self.depends_on.as_deref().unwrap_or_default()
    }

    /// Which of a gate's command fields still carries an unfilled `REPLACE:`
    /// placeholder, if any.
    ///
    /// The shipped default menu and the flow-example skeleton write
    /// language-neutral `REPLACE: ...` commands; they are deliberately valid
    /// while a disabled gate is parked, but an enabled gate that would run one
    /// is refused by [`Workflow::validate`] at Save and Add.
    pub fn placeholder_command(&self) -> Option<&'static str> {
        if self.kind != StepKind::Gate {
            return None;
        }
        if self.command.as_deref().is_some_and(is_placeholder_command) {
            return Some("command");
        }
        if self
            .command_windows
            .as_deref()
            .is_some_and(is_placeholder_command)
        {
            return Some("command_windows");
        }
        None
    }

    /// This step as a runnable gate.
    ///
    /// A gate step carries its own command, folder and timeout (ADR-0015), so
    /// this is the one place the file's fields become the runner's [`Gate`].
    /// The folder stays relative here: the engine resolves it against the tree
    /// the step measures, which is the task's worktree for a per-task step.
    ///
    /// # Errors
    ///
    /// [`Error::Workflow`] when the step is not a gate step or has no command.
    pub fn gate(&self) -> Result<crate::gate::Gate> {
        if self.kind != StepKind::Gate {
            return Err(Error::Workflow(format!(
                "step `{}` is not a gate step",
                self.id
            )));
        }
        let windows = self
            .command_windows
            .as_deref()
            .filter(|command| !command.trim().is_empty());
        let selected = if cfg!(windows) {
            windows.or(self.command.as_deref())
        } else {
            self.command.as_deref()
        };
        let command = selected
            .filter(|command| !command.trim().is_empty())
            .ok_or_else(|| Error::Workflow(format!("gate step `{}` has no command", self.id)))?;
        Ok(crate::gate::Gate {
            name: self.id.clone(),
            command: command.to_owned(),
            cwd: PathBuf::from(self.cwd.as_deref().unwrap_or(DEFAULT_CWD)),
            timeout: Duration::from_secs(self.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS)),
            env: Vec::new(),
        })
    }
}

/// A complete workflow graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workflow {
    /// The schema version of the file this graph was read from.
    pub schema: u32,
    /// The workflow's name, such as `implement`.
    pub name: String,
    /// The graph revision; every change appends a new one.
    pub revision: u32,
    /// How many steps a run may have in flight at once.
    #[serde(default = "default_max_parallel")]
    pub max_parallel: u32,
    /// The steps, in the order independent steps should run.
    #[serde(default, rename = "step")]
    pub steps: Vec<Step>,
    /// The repository's own symbol-map command, run at the repository root
    /// before `analyze` to outline the code for that step. Shorthand for
    /// `[repo_map] command`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_map_cmd: Option<String>,
    /// The pre-`analyze` symbol map settings ([`crate::repo_map`]).
    #[serde(
        default,
        skip_serializing_if = "crate::repo_map::RepoMapConfig::is_default"
    )]
    pub repo_map: crate::repo_map::RepoMapConfig,
    /// Environment variables every gate command runs with, overriding the
    /// inherited environment. A repository puts its toolchain on the gates'
    /// `PATH` here once instead of repeating the prefix in every command.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Retired read-only reviewer switch. The `opencode-v2-flow` profile and
    /// its `flow-review` agent are gone; review steps now run with the harness
    /// and agent they declare. The field stays accepted, with no effect, so a
    /// workflow written by an earlier release still parses.
    #[serde(default = "yes", skip_serializing_if = "Clone::clone")]
    pub reviewer_read_only: bool,
}

/// The default for `max_parallel`.
fn default_max_parallel() -> u32 {
    DEFAULT_MAX_PARALLEL
}

impl Workflow {
    /// Parse a workflow from TOML.
    ///
    /// The schema is checked by [`Workflow::validate`] once the graph is read.
    ///
    /// # Errors
    ///
    /// TOML's or serde's own error.
    pub fn parse(text: &str) -> Result<Self> {
        let workflow: Self =
            toml::from_str(text).map_err(|error| Error::Workflow(error.to_string()))?;
        Ok(workflow)
    }

    /// Read a workflow from `path`.
    pub fn read(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let text = fs::read_to_string(path).map_err(|error| Error::io(path, error))?;
        Self::parse(&text).map_err(|error| match error {
            Error::Workflow(reason) => Error::Workflow(format!("{}: {reason}", path.display())),
            other => other,
        })
    }

    /// The canonical document for this graph.
    ///
    /// It validates first — a caller must never be able to persist a graph the
    /// engine would refuse — and the field order is the one a person reads:
    /// schema, name, revision, then the steps in their order.
    ///
    /// # Errors
    ///
    /// The validation error, or a serialization failure.
    pub fn to_toml(&self) -> Result<String> {
        self.validate()?;
        toml::to_string_pretty(self)
            .map_err(|error| Error::Workflow(format!("cannot write this workflow: {error}")))
    }

    /// Write this graph to `path`, atomically.
    ///
    /// A run reads its own pinned copy once (ADR-0015), so a save here reaches
    /// the next run, never a step already running; the template is still written
    /// atomically because the editor and the scanner read it while a person
    /// works, and a half-written file would be a broken graph. The parent folder
    /// is created when it is missing, so the first save into a repository's
    /// `.flow/` needs no separate step.
    ///
    /// # Errors
    ///
    /// The validation error, or the filesystem's.
    pub fn write(&self, path: impl AsRef<Path>) -> Result<()> {
        let text = self.to_toml()?;
        crate::artifact::write_atomic(path.as_ref(), &text)
    }

    /// The next revision of this graph: the same steps, `revision + 1`.
    ///
    /// ADR-0010: every change appends a revision, and the next run pins that
    /// revision into its issue folder; a run already driving keeps the copy it
    /// started on.
    pub fn next_revision(&self) -> Self {
        let mut next = self.clone();
        next.revision = self.revision.saturating_add(1);
        next
    }

    /// Save this graph as its next revision and return what was written.
    ///
    /// A save that changes nothing is not a revision: this function compares
    /// the graph it would write with the one on disk — the steps, the schema,
    /// the name, the parallelism budget, the repo-map settings, the `[env]`
    /// table and the retired reviewer switch — and returns the graph on disk
    /// unchanged when they match, so the file keeps its revision and its bytes.
    ///
    /// The next revision is derived from the file this save reads, never from
    /// the in-memory [`Workflow::revision`]: a changed graph is written as the
    /// on-disk revision plus one. When the content on disk differs and its
    /// revision is not the revision this graph was loaded at, another writer
    /// has moved the file; the save is refused with "the file changed on disk;
    /// reload" instead of overwriting that edit or reusing its revision.
    ///
    /// # Errors
    ///
    /// The validation error, a changed-on-disk refusal, the read error of an
    /// existing file that does not parse, or the filesystem's.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let current = match Self::read(path) {
            Ok(current) => Some(current),
            // No file yet: a repository's first save writes this graph's next
            // revision, as it always has.
            Err(_) if !path.exists() => None,
            // A file that exists but does not parse cannot supply the revision
            // to append to; refuse instead of replacing it.
            Err(error) => return Err(error),
        };
        if let Some(current) = &current {
            let unchanged = current.steps == self.steps
                && current.schema == self.schema
                && current.name == self.name
                && current.max_parallel == self.max_parallel
                && current.repo_map_cmd == self.repo_map_cmd
                && current.repo_map == self.repo_map
                && current.env == self.env
                && current.reviewer_read_only == self.reviewer_read_only;
            if unchanged {
                return Ok(current.clone());
            }
            if current.revision != self.revision {
                return Err(Error::Workflow(format!(
                    "{}: the file changed on disk; reload before saving",
                    path.display()
                )));
            }
            let mut next = self.clone();
            next.revision = current.revision.saturating_add(1);
            next.write(path)?;
            return Ok(next);
        }
        let next = self.next_revision();
        next.write(path)?;
        Ok(next)
    }

    /// The step with `id`, if the graph has one.
    pub fn step(&self, id: &str) -> Option<&Step> {
        self.steps.iter().find(|step| step.id == id)
    }

    /// Check that the graph is coherent before anything runs.
    ///
    /// Two kinds of check, and the split is the point:
    ///
    /// - **Structural**, applied to every step, disabled ones included: the file
    ///   uses this engine's schema, the graph has at least one step, ids are
    ///   non-empty, unique, contain no `-task-` and are not a `run.md` table
    ///   marker, `produces` never targets `run.md` or `workflow.toml`, every `depends_on`
    ///   names a real step, a merge step is per task and carries no skill or
    ///   command, a step that is not a gate step carries no command, Windows
    ///   command, folder or timeout and a gate's folder stays a relative path
    ///   inside the tree it measures, a step that is not a harness step names
    ///   no harness, model or
    ///   effort and carries no skill (an empty harness, model or effort counts
    ///   as unset), a step that is not a harness step carries no agent, a
    ///   harness step's agent name starts with an ASCII letter or digit,
    ///   continues with ASCII letters, digits, `.`, `_` or `-` and is at most
    ///   64 characters (surrounding whitespace and an empty value count as
    ///   unset), a merge policy lives on a merge step, a cleanup step is not
    ///   per task and carries nothing to run, `ask` and `options` live only on
    ///   a question step (`ask` is one of `approve`, `select`, `multi` or
    ///   `text`, `options` is required, unique and bounded for `select` and
    ///   `multi` and refused for `approve` and `text`, and a typed question
    ///   carries no `answer_yes`/`answer_no` edge), a step declares each trigger at
    ///   most once across its edges, the step a merge names as its conflict or
    ///   gate-failure step has the shape ADR-0020 and ADR-0024 require and is
    ///   named by at most one merge across both roles, and there is no cycle.
    ///   The graph's shape does not depend on which steps are switched on: a
    ///   step that is off today is one a person may switch on tomorrow, and a
    ///   graph that only validates while half of it is disabled is a trap.
    /// - **Content**, applied to enabled steps only: a gate step has a command
    ///   (and a non-blank `command_windows` when it carries one), a harness
    ///   step has a skill, and an `effort` names a `model`. A step
    ///   that will not run should not refuse the run, so a half-written gate
    ///   step can be parked while it is off; switching it on is what asks for
    ///   its command.
    ///
    /// The cycle is reported as the path that closes it.
    pub fn validate(&self) -> Result<()> {
        if self.schema != SCHEMA {
            return Err(schema_refusal(self.schema));
        }
        if self.steps.is_empty() {
            return Err(Error::Workflow("the graph has no steps".to_owned()));
        }
        crate::repo_map::validate_workflow(self)?;
        if self.max_parallel == 0 {
            return Err(Error::Workflow(
                "max_parallel is 0; a run needs to be able to start at least one step".to_owned(),
            ));
        }
        for (key, value) in &self.env {
            if key.is_empty() || key.contains('=') || key.contains('\0') {
                return Err(Error::Workflow(format!(
                    "workflow env key `{key}` is empty or contains `=` or a NUL byte"
                )));
            }
            if value.contains('\0') {
                return Err(Error::Workflow(format!(
                    "workflow env value for `{key}` contains a NUL byte"
                )));
            }
        }

        // STRUCTURAL: the graph's shape, for every step whether or not it runs.
        let mut by_id: BTreeMap<&str, &Step> = BTreeMap::new();
        for step in &self.steps {
            if step.id.trim().is_empty() {
                return Err(Error::Workflow("a step has an empty id".to_owned()));
            }
            // The id is written into `run.md`'s log table and `running:` list
            // and into every `sent-back:<to>:<trigger>` key. A separator in it
            // would split a cell or an entry, and a resumed run would read a
            // different step than the one the record names.
            if let Some(bad) = step.id.chars().find(|character| {
                character.is_control()
                    || character.is_whitespace()
                    || matches!(character, '|' | '@' | ',' | ':' | '/' | '\\')
            }) {
                return Err(Error::Workflow(format!(
                    "step id `{}` contains `{bad}`; an id may not contain whitespace, `|`, \
                     `@`, `,`, `:`, `/` or `\\`, because `run.md` and the edge keys use them \
                     as separators and the session paths use them as folders",
                    step.id
                )));
            }
            // `run.md`'s log table marks its header with `Step` and its
            // separator with a row of `-`; a step whose id equals either would
            // write rows `LogRow::parse` skips, so a resume would lose them.
            if step.id == "Step" || step.id.chars().all(|character| character == '-') {
                return Err(Error::Workflow(format!(
                    "step id `{}` collides with a `run.md` log-table marker (`Step` or a row of \
                     `-`); a resume would not read this step's rows back",
                    step.id
                )));
            }
            // Per-task step evidence and session files are named
            // `<step>-task-NN`: a run-wide `code-task-01` and task 01 of `code`
            // would write the same files and mix their attempt counters.
            if step.id.contains("-task-") {
                return Err(Error::Workflow(step_id_task_marker_reason(&step.id)));
            }
            // `produces` is resolved inside the issue folder: a path that
            // climbs out of it, or names an absolute one, would let a step
            // write (and the engine read) a file the issue folder does not own.
            if let Some(produces) = step.produces.as_deref() {
                let path = Path::new(produces);
                if produces.trim().is_empty()
                    || path.is_absolute()
                    || path.components().any(|component| {
                        matches!(
                            component,
                            Component::ParentDir | Component::RootDir | Component::Prefix(_)
                        )
                    })
                {
                    return Err(Error::Workflow(format!(
                        "step `{}` produces `{produces}`, which must be a relative path inside \
                         the issue folder (no `..`, no absolute path)",
                        step.id
                    )));
                }
                let key = artifact_key(produces);
                if key == "run.md" || key == "workflow.toml" {
                    return Err(Error::Workflow(produces_reserved_reason(&step.id, &key)));
                }
            }
            if by_id.insert(step.id.as_str(), step).is_some() {
                return Err(Error::Workflow(format!("duplicate step id `{}`", step.id)));
            }
        }

        for step in &self.steps {
            if step.kind == StepKind::Cleanup {
                // A cleanup is engine work at the run's close (ADR-0021): it
                // runs once over the tasks the run resolved, so it is not per
                // task and declares nothing for a session or a command to do.
                if step.per_task {
                    return Err(Error::Workflow(format!(
                        "cleanup step `{}` must not be per_task; a run cleans up once, after \
                         every task",
                        step.id
                    )));
                }
                let carried = [
                    ("command", step.command.is_some()),
                    ("command_windows", step.command_windows.is_some()),
                    ("skill", step.skill.is_some()),
                    ("harness", step.declared_harness().is_some()),
                    ("model", step.declared_model().is_some()),
                    ("effort", step.declared_effort().is_some()),
                    ("mode", step.mode.is_some()),
                    ("push", step.push),
                    ("disable_mcp", step.disable_mcp),
                    ("produces", step.produces.is_some()),
                    ("edges", !step.edges.is_empty()),
                    ("on_conflict", step.on_conflict.is_some()),
                    ("on_gate_failed", step.on_gate_failed.is_some()),
                ];
                if let Some((field, _)) = carried.iter().find(|(_, carried)| *carried) {
                    return Err(Error::Workflow(format!(
                        "cleanup step `{}` carries `{field}`; a cleanup step is the engine's own \
                         housekeeping and declares nothing to run",
                        step.id
                    )));
                }
            }
            if step.kind == StepKind::Summary {
                // A summary is engine work (K11): it runs once, writes the
                // issue folder's `summary.md` from its own records, and
                // declares nothing for a session or a command to do.
                if step.per_task {
                    return Err(Error::Workflow(format!(
                        "summary step `{}` must not be per_task; a run writes one closing \
                         report, after every task",
                        step.id
                    )));
                }
                let carried = [
                    ("command", step.command.is_some()),
                    ("command_windows", step.command_windows.is_some()),
                    ("skill", step.skill.is_some()),
                    ("harness", step.declared_harness().is_some()),
                    ("model", step.declared_model().is_some()),
                    ("effort", step.declared_effort().is_some()),
                    ("mode", step.mode.is_some()),
                    ("push", step.push),
                    ("disable_mcp", step.disable_mcp),
                    ("edges", !step.edges.is_empty()),
                    ("on_conflict", step.on_conflict.is_some()),
                    ("on_gate_failed", step.on_gate_failed.is_some()),
                ];
                if let Some((field, _)) = carried.iter().find(|(_, carried)| *carried) {
                    return Err(Error::Workflow(format!(
                        "summary step `{}` carries `{field}`; a summary step is the engine's own \
                         deterministic report and declares nothing to run",
                        step.id
                    )));
                }
                if step.produces.as_deref().is_some_and(|path| {
                    path.trim().is_empty() || path.contains('\n') || path.contains('\r')
                }) {
                    return Err(Error::Workflow(format!(
                        "summary step `{}` produces an empty or multi-line path",
                        step.id
                    )));
                }
            }
            if step.kind != StepKind::Gate && step.command.is_some() {
                return Err(Error::Workflow(format!(
                    "step `{}` carries a command but is not a gate step",
                    step.id
                )));
            }
            if step.kind != StepKind::Gate && step.command_windows.is_some() {
                return Err(Error::Workflow(format!(
                    "step `{}` carries a command_windows but is not a gate step",
                    step.id
                )));
            }
            if step.kind != StepKind::Gate && (step.cwd.is_some() || step.timeout_secs.is_some()) {
                let field = if step.cwd.is_some() {
                    "cwd"
                } else {
                    "timeout_secs"
                };
                return Err(Error::Workflow(format!(
                    "step `{}` carries `{field}` but is not a gate step",
                    step.id
                )));
            }
            if step.kind == StepKind::Gate
                && let Some(cwd) = step.cwd.as_deref()
            {
                // `cwd` is resolved against the tree the gate measures. A path
                // that climbs out of it, or names an absolute one, would let a
                // gate measure (and act on) something outside that tree.
                let path = Path::new(cwd);
                if cwd.trim().is_empty()
                    || path.is_absolute()
                    || path.components().any(|component| {
                        matches!(
                            component,
                            Component::ParentDir | Component::RootDir | Component::Prefix(_)
                        )
                    })
                {
                    return Err(Error::Workflow(format!(
                        "gate step `{}` has cwd `{cwd}`, which must be a relative path inside \
                         the measured tree (no `..`, no absolute path)",
                        step.id
                    )));
                }
            }
            if step.kind != StepKind::Harness
                && (step.declared_harness().is_some()
                    || step.declared_model().is_some()
                    || step.declared_effort().is_some()
                    || step.declared_agent().is_some())
            {
                return Err(Error::Workflow(format!(
                    "step `{}` names a harness, model, effort or agent but is not a harness step",
                    step.id
                )));
            }
            if let Some(agent) = step.declared_agent()
                && !is_valid_agent_name(agent)
            {
                return Err(Error::Workflow(format!(
                    "step `{}` names the agent `{agent}`, which is not a valid agent name; use \
                     ASCII letters, digits, `.`, `_` or `-`, starting with a letter or digit, at \
                     most {MAX_AGENT_NAME_LEN} characters",
                    step.id
                )));
            }
            if step.kind == StepKind::Merge {
                if !step.per_task {
                    return Err(Error::Workflow(format!(
                        "merge step `{}` must be per_task, because a branch belongs to one task",
                        step.id
                    )));
                }
                if step.skill.is_some() {
                    return Err(Error::Workflow(format!(
                        "merge step `{}` carries no skill",
                        step.id
                    )));
                }
                if let Some(mode) = step.mode.as_deref()
                    && mode != "local"
                    && mode != "pr"
                {
                    return Err(Error::Workflow(format!(
                        "merge step `{}` has unknown mode `{mode}`; use `local` or `pr`",
                        step.id
                    )));
                }
                if step.merge_mode() == "pr" && step.push {
                    return Err(Error::Workflow(format!(
                        "merge step `{}` sets `mode = \"pr\"` and `push = true`; PR mode pushes \
                         the task branch itself, so `push` is refused with `mode = \"pr\"`",
                        step.id
                    )));
                }
            } else if step.mode.is_some() || step.push {
                return Err(Error::Workflow(format!(
                    "step `{}` carries a merge policy but is not a merge step",
                    step.id
                )));
            }
            if step.kind != StepKind::Harness && step.skill.is_some() {
                return Err(Error::Workflow(format!(
                    "step `{}` carries a skill but is not a harness step",
                    step.id
                )));
            }
            if step.kind != StepKind::Harness && step.disable_mcp {
                return Err(Error::Workflow(format!(
                    "step `{}` sets `disable_mcp` but is not a harness step",
                    step.id
                )));
            }
            if let Some(finding) = question_shape_findings(step).into_iter().next() {
                return Err(Error::Workflow(finding.message));
            }
            for dependency in step.named_dependencies() {
                if !by_id.contains_key(dependency.as_str()) {
                    return Err(Error::Workflow(format!(
                        "step `{}` depends on unknown step `{dependency}`",
                        step.id
                    )));
                }
            }
            if step
                .named_dependencies()
                .iter()
                .any(|dependency| dependency == &step.id)
            {
                return Err(Error::Workflow(format!(
                    "step `{}` depends on itself",
                    step.id
                )));
            }
        }

        self.check_acyclic()?;

        // A merge may name the step that resolves its conflict (ADR-0020) and
        // the step that repairs a failed per-task gate (ADR-0024). Neither is
        // ever an ordinary candidate: each runs inside the merge's turn, so
        // the graph must leave the scheduler nothing to give it. The checks
        // are here rather than in the structural loop because both the target's
        // shape and the merge's place are needed, and a step is named at most
        // once across both roles: one map holds the conflict and gate-failure
        // steps together, so the same step cannot serve two merges (or two
        // roles of one merge).
        let mut repair_named_by: BTreeMap<&str, (&str, &str)> = BTreeMap::new();
        for step in &self.steps {
            if let Some(target) = step.on_conflict.as_deref() {
                self.validate_named_repair_step(step, target, "conflict", &mut repair_named_by)?;
            }
            if let Some(target) = step.on_gate_failed.as_deref() {
                self.validate_named_repair_step(
                    step,
                    target,
                    "gate-failure",
                    &mut repair_named_by,
                )?;
            }
        }

        // A back-edge is not a dependency, so `check_acyclic` cannot see it.
        // Everything it could get wrong is caught here instead (ADR-0023).
        for step in &self.steps {
            for edge in &step.edges {
                if edge.to == step.id {
                    return Err(Error::Workflow(format!(
                        "step `{}` has an edge back to itself",
                        step.id
                    )));
                }
                if self.step(&edge.to).is_none() {
                    return Err(Error::Workflow(format!(
                        "step `{}` has an edge to `{}`, which is not in the graph",
                        step.id, edge.to
                    )));
                }
                if step.kind == StepKind::Merge {
                    return Err(Error::Workflow(format!(
                        "merge step `{}` has an edge to `{}`; a merge either lands or fails",
                        step.id, edge.to
                    )));
                }
                if step.kind == StepKind::Cleanup {
                    return Err(Error::Workflow(format!(
                        "cleanup step `{}` has an edge to `{}`; the run's housekeeping runs \
                         once, at the close",
                        step.id, edge.to
                    )));
                }
                if edge.max == Some(0) {
                    return Err(Error::Workflow(format!(
                        "step `{}` has an edge to `{}` with a budget of 0; an edge needs a \
                         budget of at least 1",
                        step.id, edge.to
                    )));
                }
                // A trigger the sender cannot raise would never fire, and a
                // graph that says "when the gate fails" on a harness step is a
                // graph whose author meant something else.
                if !edge.when.fits(step.kind) {
                    return Err(Error::Workflow(format!(
                        "step `{}` is a {} step, so it can never raise `{}`; that trigger \
                         belongs to a {} step",
                        step.id,
                        kind_word(step.kind),
                        edge.when.as_str(),
                        trigger_owner(edge.when)
                    )));
                }
                // A verdict trigger reads the step's own artifact, so a step
                // that writes none can never raise one.
                if matches!(edge.when, Trigger::VerdictChanges | Trigger::VerdictReady)
                    && step.produces.is_none()
                {
                    return Err(Error::Workflow(format!(
                        "step `{}` has a `{}` edge but writes no artifact; the verdict travels \
                         in the file it produces",
                        step.id,
                        edge.when.as_str()
                    )));
                }
            }
            // Two edges to the same target with the same trigger are one edge
            // written twice, and the log could not tell their rounds apart.
            let mut seen = BTreeSet::new();
            for edge in &step.edges {
                if !seen.insert(edge.key()) {
                    return Err(Error::Workflow(format!(
                        "step `{}` declares the edge `{}` twice",
                        step.id,
                        edge.key()
                    )));
                }
            }
            // The scheduler takes the first edge whose trigger matches, so two
            // edges sharing a trigger cannot both fire: the second is dead
            // configuration even when it names another target.
            let mut triggers = BTreeSet::new();
            for edge in &step.edges {
                if !triggers.insert(edge.when.as_str()) {
                    return Err(Error::Workflow(format!(
                        "step `{}` declares the trigger `{}` twice; the scheduler takes the \
                         first edge for a trigger, so the second could never fire",
                        step.id,
                        edge.when.as_str()
                    )));
                }
            }
        }

        // CONTENT: what an enabled step must carry to do its work. A disabled
        // step is skipped, because it will not run.
        for step in self.enabled_steps() {
            if step.kind == StepKind::Harness
                && step
                    .skill
                    .as_deref()
                    .is_none_or(|skill| skill.trim().is_empty())
            {
                return Err(Error::Workflow(format!(
                    "harness step `{}` has no skill",
                    step.id
                )));
            }
            if step.kind == StepKind::Gate
                && step
                    .command
                    .as_deref()
                    .is_none_or(|command| command.trim().is_empty())
            {
                return Err(Error::Workflow(format!(
                    "gate step `{}` has no command",
                    step.id
                )));
            }
            if step.kind == StepKind::Gate
                && step
                    .command_windows
                    .as_deref()
                    .is_some_and(|command| command.trim().is_empty())
            {
                return Err(Error::Workflow(format!(
                    "gate step `{}` has a blank command_windows; remove it or write the \
                     Windows command",
                    step.id
                )));
            }
            if step.declared_effort().is_some() && step.declared_model().is_none() {
                return Err(Error::Workflow(format!(
                    "step `{}` names an effort but no model; an effort is one of a model's \
                     variants",
                    step.id
                )));
            }
        }
        Ok(())
    }

    /// Refuse unfilled `REPLACE:` placeholders on enabled gate steps.
    ///
    /// Kept apart from [`Workflow::validate`]: the shipped example skeleton in
    /// `docs/flow-example/workflow.toml` deliberately has enabled gates carrying
    /// placeholders, and the engine still validates it as an authoring
    /// template. Save, Add flow and the editor's enable switch call this check
    /// so a real flow can never keep a placeholder.
    pub fn validate_no_placeholders(&self) -> Result<()> {
        for step in self.enabled_steps() {
            if let Some(field) = step.placeholder_command() {
                return Err(Error::Workflow(format!(
                    "gate step `{}` still has an unfilled REPLACE: placeholder in `{field}`; \
                     write the repository's own command before saving or adding the flow",
                    step.id
                )));
            }
        }
        Ok(())
    }

    /// Every validation and lint finding for this workflow, collected instead
    /// of stopping at the first refusal.
    ///
    /// Validation findings are the reasons [`Workflow::validate`] would refuse
    /// the graph, one per problem where possible, with the same human reason
    /// and a fix hint. Lint findings add checks the engine tolerates but a
    /// flow author needs to see: unfilled `REPLACE:` placeholders on enabled
    /// gates, `timeout_secs = 0`, duplicate gate commands, `produces`
    /// collisions, edges to non-ancestors, steps that can never become ready,
    /// per-task gates off the merge path and `=` in step ids.
    ///
    /// The result is sorted blocking findings first, then warnings, then
    /// notes, preserving collection order within a severity. A graph with a
    /// blocking finding is not lint-clean even when [`Workflow::validate`]
    /// accepts it (an enabled placeholder, for example, is accepted for the
    /// shipped authoring skeleton but must be filled before a run).
    ///
    /// This is a read-only pass over the in-memory graph: it reads no files
    /// and starts nothing.
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        self.collect_diagnostics(&mut out);
        // Safety net: the collected pass mirrors every validate check, but if
        // a future validate rule is added without a matching collector, the
        // first refusal still appears as a blocking diagnostic.
        if let Err(error) = self.validate() {
            let reason = workflow_error_reason(&error);
            if !out
                .iter()
                .any(|finding| finding.severity == Severity::Error && finding.message == reason)
            {
                out.push(Diagnostic::error(
                    "workflow-invalid",
                    self.name.clone(),
                    reason,
                    "fix the workflow fields named in the message",
                ));
            }
        }
        out.sort_by_key(|finding| finding.severity);
        out
    }

    /// Alias for [`Workflow::diagnostics`], the flow lint entry point.
    pub fn lint(&self) -> Vec<Diagnostic> {
        self.diagnostics()
    }

    /// Collect validation and lint findings into `out`.
    fn collect_diagnostics(&self, out: &mut Vec<Diagnostic>) {
        if self.schema != SCHEMA {
            out.push(Diagnostic::error(
                "schema-unsupported",
                self.name.clone(),
                format!(
                    "schema {} is not supported; this engine understands schema {SCHEMA}",
                    self.schema
                ),
                format!("set `schema = {SCHEMA}`, the only schema this engine reads"),
            ));
        }
        if self.steps.is_empty() {
            out.push(Diagnostic::error(
                "empty-graph",
                self.name.clone(),
                "the graph has no steps",
                "add at least one `[[step]]` with `id` and `kind`",
            ));
        }
        if let Err(error) = crate::repo_map::validate_workflow(self) {
            out.push(Diagnostic::error(
                "repo-map-invalid",
                "repo_map",
                workflow_error_reason(&error),
                "fix the `repo_map` fields named in the message",
            ));
        }
        if self.max_parallel == 0 {
            out.push(Diagnostic::error(
                "max-parallel-zero",
                self.name.clone(),
                "max_parallel is 0; a run needs to be able to start at least one step",
                "set `max_parallel` to 1 or more (or remove it for the default 2)",
            ));
        }
        for (key, value) in &self.env {
            if key.is_empty() || key.contains('=') || key.contains('\0') {
                out.push(Diagnostic::error(
                    "env-key-invalid",
                    key.clone(),
                    format!("workflow env key `{key}` is empty or contains `=` or a NUL byte"),
                    "rename the `[env]` key so it is non-empty and has no `=` or NUL byte",
                ));
            }
            if value.contains('\0') {
                out.push(Diagnostic::error(
                    "env-value-nul",
                    key.clone(),
                    format!("workflow env value for `{key}` contains a NUL byte"),
                    "remove the NUL byte from the `[env]` value",
                ));
            }
        }

        // STRUCTURAL: the graph's shape, for every step whether or not it runs.
        let mut by_id: BTreeMap<&str, &Step> = BTreeMap::new();
        for step in &self.steps {
            if step.id.trim().is_empty() {
                out.push(Diagnostic::error(
                    "step-id-empty",
                    step.id.clone(),
                    "a step has an empty id",
                    "give every step a non-empty id; the id names its rows and session files",
                ));
            }
            if let Some(bad) = step.id.chars().find(|character| {
                character.is_control()
                    || character.is_whitespace()
                    || matches!(character, '|' | '@' | ',' | ':' | '/' | '\\')
            }) {
                out.push(Diagnostic::error(
                    "step-id-character",
                    step.id.clone(),
                    format!(
                        "step id `{}` contains `{bad}`; an id may not contain whitespace, `|`, \
                         `@`, `,`, `:`, `/` or `\\`, because `run.md` and the edge keys use them \
                         as separators and the session paths use them as folders",
                        step.id
                    ),
                    "rename the step id using letters, digits, `.`, `_` or `-`",
                ));
            }
            if !step.id.is_empty()
                && (step.id == "Step" || step.id.chars().all(|character| character == '-'))
            {
                out.push(Diagnostic::error(
                    "step-id-reserved",
                    step.id.clone(),
                    format!(
                        "step id `{}` collides with a `run.md` log-table marker (`Step` or a row \
                         of `-`); a resume would not read this step's rows back",
                        step.id
                    ),
                    "rename the step id; `Step` and all-dash ids collide with `run.md`'s log table",
                ));
            }
            if step.id.contains("-task-") {
                out.push(Diagnostic::error(
                    "step-id-reserved",
                    step.id.clone(),
                    step_id_task_marker_reason(&step.id),
                    "rename the step id without `-task-` (for example `code-pass` or `code_pass`)",
                ));
            }
            if let Some(produces) = step.produces.as_deref() {
                let path = Path::new(produces);
                if produces.trim().is_empty()
                    || path.is_absolute()
                    || path.components().any(|component| {
                        matches!(
                            component,
                            Component::ParentDir | Component::RootDir | Component::Prefix(_)
                        )
                    })
                {
                    out.push(Diagnostic::error(
                        "produces-path-invalid",
                        step.id.clone(),
                        format!(
                            "step `{}` produces `{produces}`, which must be a relative path inside \
                             the issue folder (no `..`, no absolute path)",
                            step.id
                        ),
                        "use a relative path inside the issue folder with no `..` or leading `/`",
                    ));
                }
                let key = artifact_key(produces);
                if key == "run.md" || key == "workflow.toml" {
                    out.push(Diagnostic::error(
                        "produces-reserved",
                        step.id.clone(),
                        produces_reserved_reason(&step.id, &key),
                        format!(
                            "choose another artifact path (for example `step-{}.md`); `run.md` \
                             and `workflow.toml` belong to the engine",
                            step.id
                        ),
                    ));
                }
            }
            if by_id.insert(step.id.as_str(), step).is_some() {
                out.push(Diagnostic::error(
                    "duplicate-step-id",
                    step.id.clone(),
                    format!("duplicate step id `{}`", step.id),
                    "rename one of the steps so every step id is unique; `depends_on` and `run.md` name steps by id",
                ));
            }
        }

        for step in &self.steps {
            if step.kind == StepKind::Cleanup {
                if step.per_task {
                    out.push(Diagnostic::error(
                        "cleanup-per-task",
                        step.id.clone(),
                        format!(
                            "cleanup step `{}` must not be per_task; a run cleans up once, after \
                             every task",
                            step.id
                        ),
                        format!("set `per_task = false` on cleanup step `{}`", step.id),
                    ));
                }
                let carried = [
                    ("command", step.command.is_some()),
                    ("command_windows", step.command_windows.is_some()),
                    ("skill", step.skill.is_some()),
                    ("harness", step.declared_harness().is_some()),
                    ("model", step.declared_model().is_some()),
                    ("effort", step.declared_effort().is_some()),
                    ("mode", step.mode.is_some()),
                    ("push", step.push),
                    ("disable_mcp", step.disable_mcp),
                    ("produces", step.produces.is_some()),
                    ("edges", !step.edges.is_empty()),
                    ("on_conflict", step.on_conflict.is_some()),
                    ("on_gate_failed", step.on_gate_failed.is_some()),
                ];
                for (field, carried) in carried {
                    if carried {
                        out.push(Diagnostic::error(
                            "cleanup-carries-field",
                            step.id.clone(),
                            format!(
                                "cleanup step `{}` carries `{field}`; a cleanup step is the \
                                 engine's own housekeeping and declares nothing to run",
                                step.id
                            ),
                            format!("remove `{field}` from cleanup step `{}`", step.id),
                        ));
                    }
                }
            }
            if step.kind == StepKind::Summary {
                if step.per_task {
                    out.push(Diagnostic::error(
                        "summary-per-task",
                        step.id.clone(),
                        format!(
                            "summary step `{}` must not be per_task; a run writes one closing \
                             report, after every task",
                            step.id
                        ),
                        format!("set `per_task = false` on summary step `{}`", step.id),
                    ));
                }
                let carried = [
                    ("command", step.command.is_some()),
                    ("command_windows", step.command_windows.is_some()),
                    ("skill", step.skill.is_some()),
                    ("harness", step.declared_harness().is_some()),
                    ("model", step.declared_model().is_some()),
                    ("effort", step.declared_effort().is_some()),
                    ("mode", step.mode.is_some()),
                    ("push", step.push),
                    ("disable_mcp", step.disable_mcp),
                    ("edges", !step.edges.is_empty()),
                    ("on_conflict", step.on_conflict.is_some()),
                    ("on_gate_failed", step.on_gate_failed.is_some()),
                ];
                for (field, carried) in carried {
                    if carried {
                        out.push(Diagnostic::error(
                            "summary-carries-field",
                            step.id.clone(),
                            format!(
                                "summary step `{}` carries `{field}`; a summary step is the \
                                 engine's own deterministic report and declares nothing to run",
                                step.id
                            ),
                            format!("remove `{field}` from summary step `{}`", step.id),
                        ));
                    }
                }
                if step.produces.as_deref().is_some_and(|path| {
                    path.trim().is_empty() || path.contains('\n') || path.contains('\r')
                }) {
                    out.push(Diagnostic::error(
                        "summary-produces-invalid",
                        step.id.clone(),
                        format!(
                            "summary step `{}` produces an empty or multi-line path",
                            step.id
                        ),
                        "remove `produces` to use `summary.md`, or write one relative file name",
                    ));
                }
            }
            if step.kind != StepKind::Gate && step.command.is_some() {
                out.push(Diagnostic::error(
                    "non-gate-field",
                    step.id.clone(),
                    format!(
                        "step `{}` carries a command but is not a gate step",
                        step.id
                    ),
                    format!(
                        "remove `command` or set `kind = \"gate\"` on step `{}`",
                        step.id
                    ),
                ));
            }
            if step.kind != StepKind::Gate && step.command_windows.is_some() {
                out.push(Diagnostic::error(
                    "non-gate-field",
                    step.id.clone(),
                    format!(
                        "step `{}` carries a command_windows but is not a gate step",
                        step.id
                    ),
                    format!(
                        "remove `command_windows` or set `kind = \"gate\"` on step `{}`",
                        step.id
                    ),
                ));
            }
            if step.kind != StepKind::Gate && (step.cwd.is_some() || step.timeout_secs.is_some()) {
                let field = if step.cwd.is_some() {
                    "cwd"
                } else {
                    "timeout_secs"
                };
                out.push(Diagnostic::error(
                    "non-gate-field",
                    step.id.clone(),
                    format!(
                        "step `{}` carries `{field}` but is not a gate step",
                        step.id
                    ),
                    format!(
                        "remove `{field}` or set `kind = \"gate\"` on step `{}`",
                        step.id
                    ),
                ));
            }
            if step.kind == StepKind::Gate
                && let Some(cwd) = step.cwd.as_deref()
            {
                let path = Path::new(cwd);
                if cwd.trim().is_empty()
                    || path.is_absolute()
                    || path.components().any(|component| {
                        matches!(
                            component,
                            Component::ParentDir | Component::RootDir | Component::Prefix(_)
                        )
                    })
                {
                    out.push(Diagnostic::error(
                        "gate-cwd-invalid",
                        step.id.clone(),
                        format!(
                            "gate step `{}` has cwd `{cwd}`, which must be a relative path inside \
                             the measured tree (no `..`, no absolute path)",
                            step.id
                        ),
                        "use a relative folder inside the measured tree with no `..` or leading `/`",
                    ));
                }
            }
            if step.kind != StepKind::Harness
                && (step.declared_harness().is_some()
                    || step.declared_model().is_some()
                    || step.declared_effort().is_some()
                    || step.declared_agent().is_some())
            {
                out.push(Diagnostic::error(
                    "non-harness-field",
                    step.id.clone(),
                    format!(
                        "step `{}` names a harness, model, effort or agent but is not a harness \
                         step",
                        step.id
                    ),
                    format!(
                        "remove `harness`/`model`/`effort`/`agent` or set `kind = \"harness\"` on \
                         step `{}`",
                        step.id
                    ),
                ));
            }
            if let Some(agent) = step.declared_agent()
                && !is_valid_agent_name(agent)
            {
                out.push(Diagnostic::error(
                    "agent-name-invalid",
                    step.id.clone(),
                    format!(
                        "step `{}` names the agent `{agent}`, which is not a valid agent name; use \
                         ASCII letters, digits, `.`, `_` or `-`, starting with a letter or digit, at \
                         most {MAX_AGENT_NAME_LEN} characters",
                        step.id
                    ),
                    "use ASCII letters, digits, `.`, `_` or `-`, starting with a letter or digit, at most 64 characters",
                ));
            }
            if step.kind == StepKind::Merge {
                if !step.per_task {
                    out.push(Diagnostic::error(
                        "merge-not-per-task",
                        step.id.clone(),
                        format!(
                            "merge step `{}` must be per_task, because a branch belongs to one \
                             task",
                            step.id
                        ),
                        format!("set `per_task = true` on merge step `{}`", step.id),
                    ));
                }
                if step.skill.is_some() {
                    out.push(Diagnostic::error(
                        "merge-carries-skill",
                        step.id.clone(),
                        format!("merge step `{}` carries no skill", step.id),
                        format!("remove `skill` from merge step `{}`", step.id),
                    ));
                }
                if let Some(mode) = step.mode.as_deref()
                    && mode != "local"
                    && mode != "pr"
                {
                    out.push(Diagnostic::error(
                        "merge-mode-unknown",
                        step.id.clone(),
                        format!(
                            "merge step `{}` has unknown mode `{mode}`; use `local` or `pr`",
                            step.id
                        ),
                        format!(
                            "set `mode = \"local\"` or `mode = \"pr\"` on merge step `{}`",
                            step.id
                        ),
                    ));
                }
                if step.merge_mode() == "pr" && step.push {
                    out.push(Diagnostic::error(
                        "merge-mode-push-conflict",
                        step.id.clone(),
                        format!(
                            "merge step `{}` sets `mode = \"pr\"` and `push = true`; PR mode \
                             pushes the task branch itself",
                            step.id
                        ),
                        format!(
                            "remove `push` (or set `push = false`) on merge step `{}`, or use \
                             `mode = \"local\"`",
                            step.id
                        ),
                    ));
                }
            } else if step.mode.is_some() || step.push {
                out.push(Diagnostic::error(
                    "non-merge-policy",
                    step.id.clone(),
                    format!(
                        "step `{}` carries a merge policy but is not a merge step",
                        step.id
                    ),
                    format!(
                        "remove `mode`/`push` or set `kind = \"merge\"` with `per_task = true` on \
                         step `{}`",
                        step.id
                    ),
                ));
            }
            if step.kind != StepKind::Harness && step.skill.is_some() {
                out.push(Diagnostic::error(
                    "non-harness-skill",
                    step.id.clone(),
                    format!(
                        "step `{}` carries a skill but is not a harness step",
                        step.id
                    ),
                    format!(
                        "remove `skill` or set `kind = \"harness\"` on step `{}`",
                        step.id
                    ),
                ));
            }
            if step.kind != StepKind::Harness && step.disable_mcp {
                out.push(Diagnostic::error(
                    "non-harness-disable-mcp",
                    step.id.clone(),
                    format!(
                        "step `{}` sets `disable_mcp` but is not a harness step",
                        step.id
                    ),
                    format!(
                        "remove `disable_mcp` or set `kind = \"harness\"` on step `{}`",
                        step.id
                    ),
                ));
            }
            if step.kind == StepKind::Harness
                && step.disable_mcp
                && step.harness.as_deref() == Some("dsh")
            {
                out.push(Diagnostic::error(
                    "disable-mcp-unsupported-harness",
                    step.id.clone(),
                    format!(
                        "step `{}` sets `disable_mcp` on the `dsh` harness, which cannot switch runtime MCP servers off",
                        step.id
                    ),
                    format!(
                        "turn `disable_mcp` off on step `{}` (or switch its harness to one with runtime MCP management, such as `opencode-v2`); DSH steps with `disable_mcp` fail closed before a session starts",
                        step.id
                    ),
                ));
            }
            out.extend(question_shape_findings(step));
            for dependency in step.named_dependencies() {
                if !by_id.contains_key(dependency.as_str()) {
                    out.push(Diagnostic::error(
                        "unknown-dependency",
                        step.id.clone(),
                        format!("step `{}` depends on unknown step `{dependency}`", step.id),
                        format!(
                            "fix step `{}`'s `depends_on` to name a step in this workflow, or \
                             add the missing step `{dependency}`",
                            step.id
                        ),
                    ));
                }
            }
            if step
                .named_dependencies()
                .iter()
                .any(|dependency| dependency == &step.id)
            {
                out.push(Diagnostic::error(
                    "self-dependency",
                    step.id.clone(),
                    format!("step `{}` depends on itself", step.id),
                    format!("remove `{}` from its own `depends_on`", step.id),
                ));
            }
        }

        if let Err(error) = self.check_acyclic() {
            out.push(Diagnostic::error(
                "cycle",
                self.name.clone(),
                workflow_error_reason(&error),
                "remove one dependency in the cycle so the run can start",
            ));
        }

        let mut repair_named_by: BTreeMap<String, (String, &'static str)> = BTreeMap::new();
        for step in &self.steps {
            if let Some(target) = step.on_conflict.as_deref() {
                self.collect_repair_diagnostics(
                    step,
                    target,
                    "conflict",
                    &mut repair_named_by,
                    out,
                );
            }
            if let Some(target) = step.on_gate_failed.as_deref() {
                self.collect_repair_diagnostics(
                    step,
                    target,
                    "gate-failure",
                    &mut repair_named_by,
                    out,
                );
            }
        }

        for step in &self.steps {
            for edge in &step.edges {
                if edge.to == step.id {
                    out.push(Diagnostic::error(
                        "edge-self",
                        step.id.clone(),
                        format!("step `{}` has an edge back to itself", step.id),
                        "point the edge at an earlier step instead of the sender itself",
                    ));
                }
                if self.step(&edge.to).is_none() {
                    out.push(Diagnostic::error(
                        "edge-unknown-target",
                        step.id.clone(),
                        format!(
                            "step `{}` has an edge to `{}`, which is not in the graph",
                            step.id, edge.to
                        ),
                        format!(
                            "add step `{}` or point the edge at a step that exists",
                            edge.to
                        ),
                    ));
                }
                if step.kind == StepKind::Merge {
                    out.push(Diagnostic::error(
                        "edge-merge",
                        step.id.clone(),
                        format!(
                            "merge step `{}` has an edge to `{}`; a merge either lands or fails",
                            step.id, edge.to
                        ),
                        format!("remove the edge to `{}`; a merge is a barrier", edge.to),
                    ));
                }
                if step.kind == StepKind::Cleanup {
                    out.push(Diagnostic::error(
                        "edge-cleanup",
                        step.id.clone(),
                        format!(
                            "cleanup step `{}` has an edge to `{}`; the run's housekeeping runs \
                             once, at the close",
                            step.id, edge.to
                        ),
                        format!(
                            "remove the edge to `{}`; cleanup runs once at the close",
                            edge.to
                        ),
                    ));
                }
                if edge.max == Some(0) {
                    out.push(Diagnostic::error(
                        "edge-budget-zero",
                        step.id.clone(),
                        format!(
                            "step `{}` has an edge to `{}` with a budget of 0; an edge needs a \
                             budget of at least 1",
                            step.id, edge.to
                        ),
                        "set `max = 1` or more, or remove the edge",
                    ));
                }
                if !edge.when.fits(step.kind) {
                    out.push(Diagnostic::error(
                        "edge-trigger-mismatch",
                        step.id.clone(),
                        format!(
                            "step `{}` is a {} step, so it can never raise `{}`; that trigger \
                             belongs to a {} step",
                            step.id,
                            kind_word(step.kind),
                            edge.when.as_str(),
                            trigger_owner(edge.when)
                        ),
                        format!(
                            "move the edge to a {} step or use a trigger a {} can raise",
                            trigger_owner(edge.when),
                            kind_word(step.kind)
                        ),
                    ));
                }
                if matches!(edge.when, Trigger::VerdictChanges | Trigger::VerdictReady)
                    && step.produces.is_none()
                {
                    out.push(Diagnostic::error(
                        "edge-verdict-no-artifact",
                        step.id.clone(),
                        format!(
                            "step `{}` has a `{}` edge but writes no artifact; the verdict travels \
                             in the file it produces",
                            step.id,
                            edge.when.as_str()
                        ),
                        "add a `produces` path so the verdict file exists",
                    ));
                }
            }
            let mut seen = BTreeSet::new();
            for edge in &step.edges {
                if !seen.insert(edge.key()) {
                    out.push(Diagnostic::error(
                        "edge-duplicate",
                        step.id.clone(),
                        format!(
                            "step `{}` declares the edge `{}` twice",
                            step.id,
                            edge.key()
                        ),
                        "remove one of the duplicate edges",
                    ));
                }
            }
            let mut triggers = BTreeSet::new();
            for edge in &step.edges {
                if !triggers.insert(edge.when.as_str()) {
                    out.push(Diagnostic::error(
                        "edge-duplicate-trigger",
                        step.id.clone(),
                        format!(
                            "step `{}` declares the trigger `{}` twice; the scheduler takes the \
                             first edge for a trigger, so the second could never fire",
                            step.id,
                            edge.when.as_str()
                        ),
                        "keep one edge per trigger",
                    ));
                }
            }
        }

        for step in self.enabled_steps() {
            if step.kind == StepKind::Harness
                && step
                    .skill
                    .as_deref()
                    .is_none_or(|skill| skill.trim().is_empty())
            {
                out.push(Diagnostic::error(
                    "harness-no-skill",
                    step.id.clone(),
                    format!("harness step `{}` has no skill", step.id),
                    format!(
                        "add a shipped `skill` to step `{}` or set `enabled = false`",
                        step.id
                    ),
                ));
            }
            if step.kind == StepKind::Gate
                && step
                    .command
                    .as_deref()
                    .is_none_or(|command| command.trim().is_empty())
            {
                out.push(Diagnostic::error(
                    "gate-no-command",
                    step.id.clone(),
                    format!("gate step `{}` has no command", step.id),
                    format!(
                        "add the repository's check command to `command` on step `{}`, or set \
                         `enabled = false`",
                        step.id
                    ),
                ));
            }
            if step.kind == StepKind::Gate
                && step
                    .command_windows
                    .as_deref()
                    .is_some_and(|command| command.trim().is_empty())
            {
                out.push(Diagnostic::error(
                    "gate-blank-windows-command",
                    step.id.clone(),
                    format!(
                        "gate step `{}` has a blank command_windows; remove it or write the \
                         Windows command",
                        step.id
                    ),
                    format!(
                        "write the Windows command or remove `command_windows` on step `{}`",
                        step.id
                    ),
                ));
            }
            if step.declared_effort().is_some() && step.declared_model().is_none() {
                out.push(Diagnostic::error(
                    "effort-without-model",
                    step.id.clone(),
                    format!(
                        "step `{}` names an effort but no model; an effort is one of a model's \
                         variants",
                        step.id
                    ),
                    format!(
                        "set `model` beside `effort` on step `{}`, or remove `effort`",
                        step.id
                    ),
                ));
            }
        }

        self.collect_lint_findings(out);
    }

    /// Collect the lint findings beyond the validation contract.
    fn collect_lint_findings(&self, out: &mut Vec<Diagnostic>) {
        let enabled: Vec<&Step> = self.enabled_steps().collect();
        // REPLACE placeholders and zero timeouts on enabled gates.
        for step in &enabled {
            if let Some(field) = step.placeholder_command() {
                let write = if field == "command" {
                    "write the repository's own command".to_owned()
                } else {
                    format!("write the repository's own `{field}` command")
                };
                out.push(Diagnostic::error(
                    "replace-placeholder",
                    step.id.clone(),
                    format!(
                        "gate step `{}` still has an unfilled REPLACE: placeholder in `{field}`; \
                         write the repository's own command before saving or adding the flow",
                        step.id
                    ),
                    format!(
                        "{write} (see docs/flow-example/GUIDE.md for recipes), or set \
                         `enabled = false` to park the step"
                    ),
                ));
            }
            if step.kind == StepKind::Gate && step.timeout_secs == Some(0) {
                out.push(Diagnostic::error(
                    "gate-timeout-zero",
                    step.id.clone(),
                    format!(
                        "gate step `{}` has `timeout_secs = 0`, so it is killed before it can pass",
                        step.id
                    ),
                    "set `timeout_secs` to a positive number of seconds, or remove it to use the 900 s default",
                ));
            }
            if step.id.contains('=') {
                out.push(Diagnostic::warning(
                    "step-id-equals",
                    step.id.clone(),
                    format!(
                        "step id `{}` contains `=`; task-window labels in `run.md` split on `=` \
                         and a restart window naming it may be lost on reload",
                        step.id
                    ),
                    "rename the step id without `=`",
                ));
            }
        }

        // `produces` collisions between enabled steps (`produces-reserved` is
        // collected with the structural checks for every step above).
        let artifacts: Vec<(String, String, bool)> = enabled
            .iter()
            .filter_map(|step| {
                let produces = match step.produces.as_deref() {
                    Some(path) => path,
                    None if step.kind == StepKind::Summary => "summary.md",
                    None => return None,
                };
                Some((step.id.clone(), artifact_key(produces), step.per_task))
            })
            .collect();
        let mut reported_collisions: BTreeSet<String> = BTreeSet::new();
        for (index, (left_id, left_key, left_per_task)) in artifacts.iter().enumerate() {
            for (right_id, right_key, right_per_task) in artifacts.iter().skip(index + 1) {
                let collision = if left_per_task == right_per_task {
                    (left_key == right_key).then(|| left_key.clone())
                } else {
                    let (per_task_step, per_task_key, wide_key) = if *left_per_task {
                        (left_id, left_key, right_key)
                    } else {
                        (right_id, right_key, left_key)
                    };
                    (0..=999).find_map(|number| {
                        let expanded = artifact_key(&crate::run::steps::with_task_number(
                            per_task_key,
                            number,
                        ));
                        (expanded == *wide_key)
                            .then(|| format!("{expanded} (task {number:02} of `{per_task_step}`)"))
                    })
                };
                if let Some(path) = collision {
                    let pair = format!("{left_id}|{right_id}");
                    if reported_collisions.insert(pair) {
                        out.push(Diagnostic::error(
                            "produces-collision",
                            path.clone(),
                            format!(
                                "steps `{left_id}` and `{right_id}` both write `{path}` in the \
                                 issue folder; the later writer overwrites the other's artifact"
                            ),
                            format!(
                                "give one of `{left_id}` and `{right_id}` a different `produces` \
                                 path, or disable one of them"
                            ),
                        ));
                    }
                }
            }
        }

        // Duplicate gate commands.
        let mut commands: BTreeMap<String, String> = BTreeMap::new();
        for step in &enabled {
            if step.placeholder_command().is_some() {
                continue;
            }
            let Some(command) = effective_command(step) else {
                continue;
            };
            let normalized = command.split_whitespace().collect::<Vec<_>>().join(" ");
            if normalized.is_empty() {
                continue;
            }
            if let Some(first) = commands.get(&normalized) {
                out.push(Diagnostic::warning(
                    "duplicate-gate-command",
                    step.id.clone(),
                    format!(
                        "gate steps `{first}` and `{}` both run the same command: `{normalized}`",
                        step.id
                    ),
                    format!(
                        "remove one gate, or give `{}` and `{first}` distinct checks if they \
                         measure different things",
                        step.id
                    ),
                ));
            } else {
                commands.insert(normalized, step.id.clone());
            }
        }

        // Edges to non-ancestors and to disabled steps.
        for step in &self.steps {
            if step.edges.is_empty() {
                continue;
            }
            let ancestors = self.ancestors(step);
            for edge in &step.edges {
                let Some(target) = self.step(&edge.to) else {
                    continue;
                };
                if !ancestors.contains(target.id.as_str()) {
                    out.push(Diagnostic::warning(
                        "edge-non-ancestor",
                        step.id.clone(),
                        format!(
                            "step `{}` has an edge to `{}`, which is not an ancestor of `{}`; \
                             taking it un-completes `{}` and everything that reads it, so it can \
                             re-run unrelated steps",
                            step.id, edge.to, step.id, edge.to
                        ),
                        format!(
                            "point the edge at a step `{}` depends on, or confirm the wider span \
                             is intended (ADR-0023)",
                            step.id
                        ),
                    ));
                }
                if !target.enabled {
                    out.push(Diagnostic::warning(
                        "edge-target-disabled",
                        step.id.clone(),
                        format!(
                            "step `{}` has an edge to `{}`, which is disabled and never runs",
                            step.id, edge.to
                        ),
                        format!("enable `{}` or remove the edge from `{}`", edge.to, step.id),
                    ));
                }
            }
        }

        // Steps that can never become ready because a dependency is missing or
        // forms a cycle.
        for step in &enabled {
            let mut path = Vec::new();
            if let Some(reason) = self.unreachable_reason(&step.id, &mut path) {
                out.push(Diagnostic::warning(
                    "step-unreachable",
                    step.id.clone(),
                    format!("step `{}` can never become ready: {reason}", step.id),
                    format!(
                        "fix the dependencies of `{}` (remove the cycle or name an existing step) \
                         so the step can start",
                        step.id
                    ),
                ));
            }
        }

        // Per-task gates off the merge path are bypassed after a rebase.
        let has_merge = self
            .steps
            .iter()
            .any(|step| step.enabled && step.kind == StepKind::Merge);
        if has_merge {
            for step in &enabled {
                if step.kind == StepKind::Gate && step.per_task && !self.precedes_merge(step) {
                    out.push(Diagnostic::warning(
                        "gate-off-merge-path",
                        step.id.clone(),
                        format!(
                            "gate step `{}` is per-task but is not an ancestor of a merge step; \
                             the merge queue only re-runs gates the merge depends on, so a merged \
                             tree can bypass this check",
                            step.id
                        ),
                        format!(
                            "make the merge wait for `{}` (place it before the merge or list it \
                             in the merge's `depends_on`), or accept that it only checks the task \
                             branch before the rebase",
                            step.id
                        ),
                    ));
                }
            }
        }
    }

    /// The reason an enabled step can never become ready, if any.
    fn unreachable_reason(&self, id: &str, path: &mut Vec<String>) -> Option<String> {
        if let Some(position) = path.iter().position(|entry| entry == id) {
            let mut cycle = path[position..].to_vec();
            cycle.push(id.to_owned());
            return Some(format!(
                "its dependencies form a cycle: {}",
                cycle.join(" -> ")
            ));
        }
        let step = self.step(id)?;
        path.push(id.to_owned());
        for dependency in self.dependencies(step) {
            match self.step(&dependency) {
                None => {
                    path.pop();
                    return Some(format!("its dependency `{dependency}` is not in the graph"));
                }
                Some(dependency_step) => {
                    if let Some(reason) = self.unreachable_reason(&dependency_step.id, path) {
                        path.pop();
                        return Some(format!(
                            "its dependency `{dependency}` cannot run: {reason}"
                        ));
                    }
                }
            }
        }
        path.pop();
        None
    }

    /// Collected checks for one merge's named repair step (ADR-0020/ADR-0024).
    fn collect_repair_diagnostics(
        &self,
        step: &Step,
        target: &str,
        role: &'static str,
        named_by: &mut BTreeMap<String, (String, &'static str)>,
        out: &mut Vec<Diagnostic>,
    ) {
        if step.kind != StepKind::Merge {
            out.push(Diagnostic::error(
                "repair-not-merge",
                step.id.clone(),
                format!(
                    "step `{}` names a {role} step but is not a merge step; only a merge can \
                     name one",
                    step.id
                ),
                format!(
                    "remove `{role}` step name from `{}` or make it a merge step",
                    step.id
                ),
            ));
            return;
        }
        let Some((target_index, target_step)) = self
            .steps
            .iter()
            .enumerate()
            .find(|(_, candidate)| candidate.id == target)
        else {
            out.push(Diagnostic::error(
                "repair-step-missing",
                step.id.clone(),
                format!(
                    "merge step `{}` names {role} step `{target}`, which is not in the graph",
                    step.id
                ),
                format!(
                    "add step `{target}` or remove the {role} name from `{}`",
                    step.id
                ),
            ));
            return;
        };
        if target_step.id == step.id {
            out.push(Diagnostic::error(
                "repair-step-self",
                step.id.clone(),
                format!("merge step `{}` names itself as its {role} step", step.id),
                format!("name a harness step after the merge, not the merge itself"),
            ));
            return;
        }
        if !target_step.enabled {
            out.push(Diagnostic::error(
                "repair-step-disabled",
                step.id.clone(),
                format!(
                    "merge step `{}` names {role} step `{target}`, which is disabled; the step \
                     that handles a {role} must be enabled",
                    step.id
                ),
                format!(
                    "set `enabled = true` on step `{target}` or remove it from `{}`",
                    step.id
                ),
            ));
            return;
        }
        if !target_step.per_task {
            out.push(Diagnostic::error(
                "repair-step-not-per-task",
                step.id.clone(),
                format!("{role} step `{target}` must be per_task, because it runs for one task"),
                format!("set `per_task = true` on step `{target}`"),
            ));
            return;
        }
        if target_step.kind != StepKind::Harness {
            out.push(Diagnostic::error(
                "repair-step-not-harness",
                step.id.clone(),
                format!(
                    "{role} step `{target}` must be a harness step, because it runs in a session"
                ),
                format!("set `kind = \"harness\"` on step `{target}`"),
            ));
            return;
        }
        if !step.enabled {
            out.push(Diagnostic::error(
                "repair-step-merge-disabled",
                step.id.clone(),
                format!(
                    "{role} step `{target}` is enabled but merge step `{}` is disabled; enabling \
                     it alone would run it as an ordinary step",
                    step.id
                ),
                format!("enable merge step `{}` or disable `{target}`", step.id),
            ));
            return;
        }
        let merge_index = self
            .steps
            .iter()
            .position(|candidate| candidate.id == step.id)
            .unwrap_or(self.steps.len());
        if target_index <= merge_index {
            out.push(Diagnostic::error(
                "repair-step-order",
                step.id.clone(),
                format!(
                    "{role} step `{target}` must be declared after merge step `{}`, so the \
                     scheduler has no task to give it",
                    step.id
                ),
                format!("move step `{target}` after merge step `{}`", step.id),
            ));
            return;
        }
        if !self
            .dependencies(target_step)
            .iter()
            .any(|dependency| dependency == &step.id)
        {
            out.push(Diagnostic::error(
                "repair-step-dependency",
                step.id.clone(),
                format!(
                    "{role} step `{target}` must wait for merge step `{}`; otherwise the \
                     scheduler would give it ordinary work",
                    step.id
                ),
                format!("make step `{target}` depend on merge step `{}`", step.id),
            ));
            return;
        }
        let mut ancestors = BTreeSet::new();
        self.ancestors_into(step, &mut ancestors);
        if ancestors.contains(target) {
            out.push(Diagnostic::error(
                "repair-step-ancestor",
                step.id.clone(),
                format!(
                    "merge step `{}` names {role} step `{target}`, which is a step it waits for; \
                     the {role} step runs inside the merge's turn",
                    step.id
                ),
                format!(
                    "remove `{target}` from merge step `{}`'s transitive dependencies",
                    step.id
                ),
            ));
            return;
        }
        if let Some((first, first_role)) =
            named_by.insert(target.to_owned(), (step.id.clone(), role))
        {
            if first_role == role {
                out.push(Diagnostic::error(
                    "repair-step-duplicate",
                    step.id.clone(),
                    format!(
                        "{role} step `{target}` is named by merge steps `{first}` and `{}`; a \
                         merge names one {role} step",
                        step.id
                    ),
                    format!("keep one merge's {role} step and remove the other reference"),
                ));
            } else {
                out.push(Diagnostic::error(
                    "repair-step-duplicate",
                    step.id.clone(),
                    format!(
                        "step `{target}` is named as the {first_role} step of merge `{first}` and \
                         as the {role} step of merge `{}`; a repair step belongs to at most one \
                         merge, in one role",
                        step.id
                    ),
                    format!("give each merge its own repair step"),
                ));
            }
        }
    }

    /// One merge's named repair step, checked against the shape that lets it
    /// run inside the merge's turn.
    ///
    /// ADR-0020 names the step for a conflict and ADR-0024 for a failed
    /// per-task gate; the shape is the same, so it is checked once. `role` is
    /// the word a person reads in the refusal.
    fn validate_named_repair_step<'a>(
        &'a self,
        step: &'a Step,
        target: &'a str,
        role: &'a str,
        named_by: &mut BTreeMap<&'a str, (&'a str, &'a str)>,
    ) -> Result<()> {
        if step.kind != StepKind::Merge {
            return Err(Error::Workflow(format!(
                "step `{}` names a {role} step but is not a merge step; only a merge can name \
                 one",
                step.id
            )));
        }
        let Some((target_index, target_step)) = self
            .steps
            .iter()
            .enumerate()
            .find(|(_, candidate)| candidate.id == target)
        else {
            return Err(Error::Workflow(format!(
                "merge step `{}` names {role} step `{target}`, which is not in the graph",
                step.id
            )));
        };
        if target_step.id == step.id {
            return Err(Error::Workflow(format!(
                "merge step `{}` names itself as its {role} step",
                step.id
            )));
        }
        if !target_step.enabled {
            return Err(Error::Workflow(format!(
                "merge step `{}` names {role} step `{target}`, which is disabled; the step that \
                 handles a {role} must be enabled",
                step.id
            )));
        }
        if !target_step.per_task {
            return Err(Error::Workflow(format!(
                "{role} step `{target}` must be per_task, because it runs for one task"
            )));
        }
        if target_step.kind != StepKind::Harness {
            return Err(Error::Workflow(format!(
                "{role} step `{target}` must be a harness step, because it runs in a session"
            )));
        }
        if !step.enabled {
            return Err(Error::Workflow(format!(
                "{role} step `{target}` is enabled but merge step `{}` is disabled; enabling \
                 it alone would run it as an ordinary step",
                step.id
            )));
        }
        let merge_index = self
            .steps
            .iter()
            .position(|candidate| candidate.id == step.id)
            .unwrap_or(self.steps.len());
        if target_index <= merge_index {
            return Err(Error::Workflow(format!(
                "{role} step `{target}` must be declared after merge step `{}`, so the \
                 scheduler has no task to give it",
                step.id
            )));
        }
        if !self
            .dependencies(target_step)
            .iter()
            .any(|dependency| dependency == &step.id)
        {
            return Err(Error::Workflow(format!(
                "{role} step `{target}` must wait for merge step `{}`; otherwise the scheduler \
                 would give it ordinary work",
                step.id
            )));
        }
        let mut ancestors = BTreeSet::new();
        self.ancestors_into(step, &mut ancestors);
        if ancestors.contains(target) {
            return Err(Error::Workflow(format!(
                "merge step `{}` names {role} step `{target}`, which is a step it waits for; \
                 the {role} step runs inside the merge's turn",
                step.id
            )));
        }
        if let Some((first, first_role)) = named_by.insert(target, (&step.id, role)) {
            let message = if first_role == role {
                format!(
                    "{role} step `{target}` is named by merge steps `{first}` and `{}`; a merge \
                     names one {role} step",
                    step.id
                )
            } else {
                format!(
                    "step `{target}` is named as the {first_role} step of merge `{first}` and as \
                     the {role} step of merge `{}`; a repair step belongs to at most one merge, \
                     in one role",
                    step.id
                )
            };
            return Err(Error::Workflow(message));
        }
        Ok(())
    }

    /// The steps a run may actually start: the enabled ones.
    ///
    /// A disabled step is transparent, so a dependent of a disabled step waits
    /// for what the disabled step waited for. [`Workflow::resolve`] is the
    /// dependency set that makes that true.
    pub fn enabled_steps(&self) -> impl Iterator<Item = &Step> {
        self.steps.iter().filter(|step| step.enabled)
    }

    /// The workflow's result gate: the question a cleanup step waits for.
    ///
    /// The gate is found from the graph, never from a guessed id: a cleanup
    /// step names the approval it runs after, and [`Workflow::dependencies`]
    /// is the one resolver for what it waits for (walked through the chain, so
    /// a disabled wrapper cannot hide the gate). When the cleanup omits
    /// `depends_on` (every earlier step) an earlier question such as
    /// `approve-plan` is also in the closure; the canonical `approve-result`
    /// role wins if it is there, otherwise the question declared last among
    /// them is the gate. A workflow with no enabled cleanup falls back to the
    /// canonical `approve-result` question role.
    pub fn result_gate(&self) -> Option<&Step> {
        let cleanup = self
            .steps
            .iter()
            .find(|step| step.enabled && step.kind == StepKind::Cleanup);
        let Some(cleanup) = cleanup else {
            return self.steps.iter().find(|step| {
                step.enabled && step.kind == StepKind::Question && step.id == "approve-result"
            });
        };
        let mut candidates: Vec<&Step> = Vec::new();
        let mut seen = BTreeSet::new();
        let mut pending = self.dependencies(cleanup);
        while let Some(id) = pending.pop() {
            if !seen.insert(id.clone()) {
                continue;
            }
            let Some(step) = self.step(&id) else {
                continue;
            };
            if step.enabled && step.kind == StepKind::Question {
                candidates.push(step);
            }
            pending.extend(self.dependencies(step));
        }
        if candidates.is_empty() {
            return None;
        }
        if let Some(canonical) = candidates.iter().find(|step| step.id == "approve-result") {
            return Some(*canonical);
        }
        self.steps
            .iter()
            .rev()
            .find(|step| candidates.iter().any(|candidate| candidate.id == step.id))
    }

    /// The steps `step` waits for, as the file declares them.
    ///
    /// An omitted `depends_on` means every step declared before this one
    /// (ADR-0018): the default is the file's own order, and naming steps is
    /// what narrows it. A step the graph does not carry waits for nothing,
    /// which is what a graph being edited in memory needs.
    pub fn dependencies(&self, step: &Step) -> Vec<String> {
        match &step.depends_on {
            Some(named) => named.clone(),
            None => {
                // a step the graph does not carry has nothing above it: the
                // editor draws a graph mid-edit, and a step being added is not
                // in it yet
                if self.step(&step.id).is_none() {
                    return Vec::new();
                }
                self.steps
                    .iter()
                    .take_while(|other| other.id != step.id)
                    .map(|other| other.id.clone())
                    .collect()
            }
        }
    }

    /// The dependencies of `step` with disabled steps resolved away.
    ///
    /// A disabled step never runs, so waiting for it would wait forever. Its
    /// dependents inherit its own dependencies instead, transitively, which is
    /// what lets a person switch a step off without breaking the pipeline.
    pub fn resolve(&self, step: &Step) -> Vec<String> {
        let mut resolved = Vec::new();
        let mut seen = BTreeSet::new();
        self.resolve_into(step, &mut resolved, &mut seen);
        resolved
    }

    /// Collect `step`'s enabled dependencies into `out`, depth first.
    fn resolve_into(&self, step: &Step, out: &mut Vec<String>, seen: &mut BTreeSet<String>) {
        for dependency in self.dependencies(step) {
            let Some(dependency) = self.step(&dependency) else {
                continue;
            };
            // Mark every visited step, disabled ones included: an unvalidated
            // graph being edited mid-edit may have a cycle through disabled
            // steps, and a disabled dependency is recursed through rather than
            // returned. Marking only enabled ids would loop forever.
            if !seen.insert(dependency.id.clone()) {
                continue;
            }
            if dependency.enabled {
                out.push(dependency.id.clone());
            } else {
                self.resolve_into(dependency, out, seen);
            }
        }
    }

    /// The enabled gate steps `step` depends on, transitively, in declaration
    /// order.
    ///
    /// A merge step runs the gates above it, so it needs the whole chain and not
    /// only its direct dependencies: a merge that depends on `test` and sits
    /// below a `lint` gate must run `lint` too. [`Workflow::resolve`] cannot
    /// answer this, because it flattens disabled steps and stops at enabled
    /// ones.
    ///
    /// Every enabled gate ancestor is returned, per-task or not; the merge
    /// queue is the caller that narrows the result to [`Step::per_task`] steps,
    /// because only those measure the task branch it rebases (ADR-0019).
    ///
    /// The result is the file's step order — the engine's tie-break between
    /// independent steps — with each step once. A disabled step is transparent
    /// the same way it is in [`Workflow::resolve`]: it is not returned, but what
    /// it depends on still is. A cycle cannot reach here
    /// ([`Workflow::validate`] refuses one), but the walk is guarded so a graph
    /// being edited in memory cannot make it recurse forever.
    pub fn gate_ancestors(&self, step: &Step) -> Vec<&Step> {
        let reached = self.ancestors(step);
        self.steps
            .iter()
            .filter(|candidate| {
                candidate.id != step.id
                    && candidate.enabled
                    && candidate.kind == StepKind::Gate
                    && reached.contains(candidate.id.as_str())
            })
            .collect()
    }

    /// Whether a merge step the graph may run waits for `step`, directly or
    /// through what it waits for.
    ///
    /// Such a step runs before anything lands, so its answer cannot depend on
    /// a task the merge queue is itself going to unblock: a task `Blocked by:`
    /// another waits for that blocker to be *resolved*, and only the merge
    /// step resolves one. [`crate::run`] uses this to read the join above the
    /// queue against the tasks that can start now, instead of the whole lane.
    pub fn precedes_merge(&self, step: &Step) -> bool {
        self.steps.iter().any(|candidate| {
            candidate.enabled
                && candidate.kind == StepKind::Merge
                && candidate.id != step.id
                && self.ancestors(candidate).contains(step.id.as_str())
        })
    }

    /// The step an edge points at, when the graph carries it.
    pub fn edge_target(&self, edge: &Edge) -> Option<&Step> {
        self.step(&edge.to)
    }

    /// Every edge in the graph, as `(sender, edge)` pairs in declaration order.
    ///
    /// The drawn graph and the editor both need the whole set, and neither may
    /// walk `step.edges` on its own: this is the one place that says what the
    /// file's edges are.
    pub fn edges(&self) -> Vec<(&Step, &Edge)> {
        self.steps
            .iter()
            .flat_map(|step| step.edges.iter().map(move |edge| (step, edge)))
            .collect()
    }

    /// The steps between `target` and `sender` that taking an edge re-runs.
    ///
    /// This is the target, every step on a path from it down to the sender, and
    /// the sender itself. What sits beside that path is left alone — it never
    /// saw the work — and so is what sits below the sender, which has not run
    /// yet.
    ///
    /// A target that is not an ancestor of the sender (a sibling branch, or a
    /// step reachable only through the edge) has no such path. The span is the
    /// target **and every step that reads it**, transitively: un-completing the
    /// target alone would leave the steps it already fed marked done, so the
    /// round would change a file none of them re-read. The sender is not
    /// marked done when it takes an edge, so it re-enters on its own
    /// dependencies rather than being named here.
    pub fn edge_span(&self, sender: &str, target: &str) -> Vec<String> {
        let upstream = self.upstream_of(sender);
        if !upstream.contains(target) {
            let mut span: Vec<String> = self.downstream_of(target).into_iter().collect();
            span.sort_by_key(|id| {
                self.steps
                    .iter()
                    .position(|step| &step.id == id)
                    .unwrap_or(usize::MAX)
            });
            return span;
        }
        // Declaration order, so the span reads the way the file does and a
        // resumed run replays it in the same order it was first cleared.
        let mut span: Vec<String> = upstream
            .into_iter()
            .filter(|id| self.upstream_of(id).contains(target))
            .collect();
        span.sort_by_key(|id| {
            self.steps
                .iter()
                .position(|step| &step.id == id)
                .unwrap_or(usize::MAX)
        });
        span
    }

    /// Every enabled per-task step that is `id` itself or reads `id`,
    /// transitively, in declaration order.
    ///
    /// This is the lane a task's Restart from code reopens: the code step and
    /// the per-task steps downstream of it, without the plan, the run-wide
    /// joins or any other task. The walk goes through [`Workflow::resolve`], so
    /// a disabled step is transparent exactly as it is for an edge's span.
    pub fn per_task_downstream_of(&self, id: &str) -> Vec<String> {
        let reached = self.downstream_of(id);
        let mut reopened: Vec<String> = self
            .steps
            .iter()
            .filter(|step| step.enabled && step.per_task && reached.contains(&step.id))
            .map(|step| step.id.clone())
            .collect();
        if let Some(position) = reopened.iter().position(|step| step == id) {
            let code = reopened.remove(position);
            reopened.insert(0, code);
        }
        reopened
    }

    /// Every step `id` waits for, transitively, `id` itself included.
    fn upstream_of(&self, id: &str) -> BTreeSet<String> {
        let mut reached = BTreeSet::new();
        let mut pending = vec![id.to_owned()];
        while let Some(id) = pending.pop() {
            if !reached.insert(id.clone()) {
                continue;
            }
            if let Some(step) = self.step(&id) {
                pending.extend(self.dependencies(step));
            }
        }
        reached
    }

    /// Every step that reads `id`, transitively — `id` itself included.
    ///
    /// The reverse of [`Workflow::upstream_of`], read through
    /// [`Workflow::resolve`] so a disabled step is transparent: a step that
    /// waits on a disabled step is downstream of what that step waited for.
    /// The edge span is the reader: when a branch is redone, everything that
    /// consumed it has to see the new result.
    fn downstream_of(&self, id: &str) -> BTreeSet<String> {
        let mut reached = BTreeSet::new();
        reached.insert(id.to_owned());
        loop {
            let mut added = false;
            for step in &self.steps {
                if reached.contains(&step.id) {
                    continue;
                }
                if self
                    .resolve(step)
                    .iter()
                    .any(|dependency| reached.contains(dependency))
                {
                    reached.insert(step.id.clone());
                    added = true;
                }
            }
            if !added {
                return reached;
            }
        }
    }

    /// Collect every step `step` depends on, transitively, into `reached`.
    fn ancestors_into<'a>(&'a self, step: &Step, reached: &mut BTreeSet<&'a str>) {
        for dependency in self.dependencies(step) {
            let Some(dependency) = self.step(&dependency) else {
                continue;
            };
            // A step already reached is also the guard against a cycle.
            if reached.insert(dependency.id.as_str()) {
                self.ancestors_into(dependency, reached);
            }
        }
    }

    /// Every step `step` depends on, transitively.
    fn ancestors<'a>(&'a self, step: &Step) -> BTreeSet<&'a str> {
        let mut reached = BTreeSet::new();
        self.ancestors_into(step, &mut reached);
        reached
    }

    /// Whether the graph has at least one enabled step.
    ///
    /// A workflow with nothing switched on is refused at preparation: a run
    /// that starts and immediately succeeds without doing anything is the worst
    /// way to learn that every step is off.
    pub fn has_enabled_step(&self) -> bool {
        self.steps.iter().any(|step| step.enabled)
    }

    /// The steps that can run now: enabled, not done, and with every resolved
    /// dependency done.
    ///
    /// The result keeps declaration order, which is the engine's tie-break
    /// between independent steps.
    pub fn ready<'a>(&'a self, done: &BTreeSet<String>) -> Vec<&'a Step> {
        self.steps
            .iter()
            .filter(|step| {
                step.enabled
                    && !done.contains(&step.id)
                    && self
                        .resolve(step)
                        .iter()
                        .all(|dependency| done.contains(dependency))
            })
            .collect()
    }

    /// The graph's waves: the enabled steps grouped by how far they sit from
    /// the roots, in the order a run reaches them.
    ///
    /// A wave is what the editor draws as one band and what the engine may run
    /// at once. Disabled steps are not in any wave — they never run — but they
    /// still shape the depth of what follows them, so switching one off does
    /// not silently reorder the rest.
    pub fn waves(&self) -> Vec<Vec<&Step>> {
        let mut depth: BTreeMap<&str, usize> = BTreeMap::new();
        // Declaration order is a topological order only by accident, so the
        // depth is computed by walking each step's resolved dependencies.
        for step in &self.steps {
            self.depth_of(step, &mut depth, &mut BTreeSet::new());
        }
        let mut waves: Vec<Vec<&Step>> = Vec::new();
        for step in self.enabled_steps() {
            let level = depth.get(step.id.as_str()).copied().unwrap_or(0);
            while waves.len() <= level {
                waves.push(Vec::new());
            }
            waves[level].push(step);
        }
        waves
    }

    /// The depth of `step`: one past the deepest of its dependencies.
    fn depth_of<'a>(
        &'a self,
        step: &'a Step,
        depth: &mut BTreeMap<&'a str, usize>,
        visiting: &mut BTreeSet<&'a str>,
    ) -> usize {
        if let Some(known) = depth.get(step.id.as_str()) {
            return *known;
        }
        // `validate` refuses a cycle, so this guard only keeps a malformed
        // graph from recursing forever while the editor is mid-edit.
        if !visiting.insert(step.id.as_str()) {
            return 0;
        }
        let mut level = 0;
        for dependency in self.dependencies(step) {
            if let Some(dependency) = self.step(&dependency) {
                level = level.max(self.depth_of(dependency, depth, visiting) + 1);
            }
        }
        visiting.remove(step.id.as_str());
        depth.insert(step.id.as_str(), level);
        level
    }

    /// Reject a graph with a cycle, naming the cycle it found.
    fn check_acyclic(&self) -> Result<()> {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Mark {
            Active,
            Done,
        }

        fn visit(
            id: &str,
            edges: &BTreeMap<String, Vec<String>>,
            marks: &mut BTreeMap<String, Mark>,
            stack: &mut Vec<String>,
        ) -> Result<()> {
            match marks.get(id) {
                Some(Mark::Done) => return Ok(()),
                Some(Mark::Active) => return Err(cycle_error(stack, id)),
                None => {}
            }
            marks.insert(id.to_owned(), Mark::Active);
            stack.push(id.to_owned());
            if let Some(dependencies) = edges.get(id) {
                for dependency in dependencies {
                    match marks.get(dependency) {
                        Some(Mark::Done) => {}
                        Some(Mark::Active) => return Err(cycle_error(stack, dependency)),
                        None => visit(dependency, edges, marks, stack)?,
                    }
                }
            }
            stack.pop();
            marks.insert(id.to_owned(), Mark::Done);
            Ok(())
        }

        // The edges the run actually waits on, not only the ones the file names:
        // an omitted set is "everything declared before", so a step that names a
        // *later* step can close a loop through that default.
        let edges: BTreeMap<String, Vec<String>> = self
            .steps
            .iter()
            .map(|step| {
                let dependencies = self
                    .dependencies(step)
                    .iter()
                    .map(|id| (*id).to_owned())
                    .collect();
                (step.id.clone(), dependencies)
            })
            .collect();
        let mut marks: BTreeMap<String, Mark> = BTreeMap::new();
        let mut stack: Vec<String> = Vec::new();
        for step in &self.steps {
            visit(&step.id, &edges, &mut marks, &mut stack)?;
        }
        Ok(())
    }
}

/// The raw reason inside an engine error, without the enum's display prefix.
fn workflow_error_reason(error: &Error) -> String {
    match error {
        Error::Workflow(reason) => reason.clone(),
        Error::Unsupported(reason) => (*reason).to_owned(),
        other => other.to_string(),
    }
}

/// The command an enabled gate runs on this platform, trimmed.
fn effective_command(step: &Step) -> Option<&str> {
    if step.kind != StepKind::Gate {
        return None;
    }
    let windows = step
        .command_windows
        .as_deref()
        .filter(|command| !command.trim().is_empty());
    let selected = if cfg!(windows) {
        windows.or(step.command.as_deref())
    } else {
        step.command.as_deref()
    };
    selected
        .map(str::trim)
        .filter(|command| !command.is_empty())
}

/// A produces path normalized for comparison: `.` components dropped and
/// separators shown as `/` so the same file has one key on every platform.
fn artifact_key(path: &str) -> String {
    Path::new(path)
        .components()
        .filter(|component| !matches!(component, Component::CurDir))
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// Why a `produces` path colliding with an engine-owned file is refused, shared
/// by [`Workflow::validate`] and [`Workflow::diagnostics`].
fn produces_reserved_reason(step_id: &str, key: &str) -> String {
    let what = if key == "run.md" {
        "the engine writes as the run record"
    } else {
        "the engine writes as the pinned workflow"
    };
    format!("step `{step_id}` produces `{key}`, which {what}; a step artifact would overwrite it")
}

/// Why a step id carrying `-task-` is refused, shared by validation and
/// diagnostics.
fn step_id_task_marker_reason(step_id: &str) -> String {
    format!(
        "step id `{step_id}` contains `-task-`; per-task evidence and session files use \
         `<step>-task-NN`, so a run-wide `{step_id}` would collide with a per-task step's \
         files and attempt counters"
    )
}

/// The cycle as a readable path, for [`Error::Workflow`].
fn cycle_error(stack: &[String], id: &str) -> Error {
    let start = stack.iter().position(|entry| entry == id).unwrap_or(0);
    let mut cycle: Vec<&str> = stack
        .get(start..)
        .unwrap_or_default()
        .iter()
        .map(String::as_str)
        .collect();
    cycle.push(id);
    Error::Workflow(format!("cycle in the graph: {}", cycle.join(" -> ")))
}

/// A step kind's word, for an error a person reads.
fn kind_word(kind: StepKind) -> &'static str {
    match kind {
        StepKind::Harness => "harness",
        StepKind::Gate => "gate",
        StepKind::Merge => "merge",
        StepKind::Question => "question",
        StepKind::Summary => "summary",
        StepKind::Cleanup => "cleanup",
    }
}

/// The question-shape findings for one step (ADR-0034).
///
/// [`Workflow::validate`] and [`Workflow::diagnostics`] share this one list so
/// a graph is refused with exactly the words the editor and doctor show. The
/// checks are structural: they apply whether or not the step is enabled.
fn question_shape_findings(step: &Step) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let id = step.id.as_str();
    if step.kind != StepKind::Question {
        if step.ask.is_some() {
            out.push(Diagnostic::error(
                "non-question-field",
                step.id.clone(),
                format!("step `{id}` carries `ask` but is not a question step"),
                format!("remove `ask` or set `kind = \"question\"` on step `{id}`"),
            ));
        }
        if step.options.is_some() {
            out.push(Diagnostic::error(
                "non-question-field",
                step.id.clone(),
                format!("step `{id}` carries `options` but is not a question step"),
                format!("remove `options` or set `kind = \"question\"` on step `{id}`"),
            ));
        }
        return out;
    }
    let ask_word = step.ask.as_deref().unwrap_or(DEFAULT_QUESTION_ASK);
    let Some(ask) = QuestionAsk::parse(ask_word) else {
        out.push(Diagnostic::error(
            "question-ask-unknown",
            step.id.clone(),
            format!(
                "question step `{id}` asks `{ask_word}`, which is not a question shape; use \
                 `approve`, `select`, `multi` or `text`"
            ),
            format!(
                "set `ask` on question step `{id}` to `approve`, `select`, `multi` or `text`, \
                 or remove it for `approve`"
            ),
        ));
        return out;
    };
    match ask {
        QuestionAsk::Approve | QuestionAsk::Text => {
            if step.options.is_some() {
                let why = if ask == QuestionAsk::Approve {
                    "`approve` offers only `yes` and `no`"
                } else {
                    "a `text` question takes free text, not options"
                };
                out.push(Diagnostic::error(
                    "question-options-not-allowed",
                    step.id.clone(),
                    format!(
                        "question step `{id}` asks `{}` and carries `options`, but {why}",
                        ask.as_str()
                    ),
                    format!("remove `options` from question step `{id}`"),
                ));
            }
        }
        QuestionAsk::Select | QuestionAsk::Multi => {
            let kind = ask.as_str();
            match step.options.as_deref() {
                None => out.push(Diagnostic::error(
                    "question-options-missing",
                    step.id.clone(),
                    format!("question step `{id}` asks `{kind}` but declares no `options`"),
                    format!(
                        "add `options = [\"A\", \"B\"]` to question step `{id}` (1 to \
                         {MAX_QUESTION_OPTIONS} unique, trimmed choices)"
                    ),
                )),
                Some([]) => out.push(Diagnostic::error(
                    "question-options-empty",
                    step.id.clone(),
                    format!("question step `{id}` asks `{kind}` with an empty `options` list"),
                    format!(
                        "list 1 to {MAX_QUESTION_OPTIONS} unique, non-empty options on question \
                         step `{id}`"
                    ),
                )),
                Some(options) => {
                    if options.len() > MAX_QUESTION_OPTIONS {
                        out.push(Diagnostic::error(
                            "question-options-count",
                            step.id.clone(),
                            format!(
                                "question step `{id}` lists {} options; at most \
                                 {MAX_QUESTION_OPTIONS} are allowed",
                                options.len()
                            ),
                            format!(
                                "keep the {MAX_QUESTION_OPTIONS} options the question most needs \
                                 and remove the rest"
                            ),
                        ));
                    }
                    let mut seen: BTreeSet<&str> = BTreeSet::new();
                    for (index, option) in options.iter().enumerate() {
                        let trimmed = option.trim();
                        if trimmed.is_empty() {
                            out.push(Diagnostic::error(
                                "question-options-empty-entry",
                                step.id.clone(),
                                format!(
                                    "question step `{id}` has an empty option at index {index}"
                                ),
                                format!(
                                    "remove the empty option or write a value on question step \
                                     `{id}`"
                                ),
                            ));
                            continue;
                        }
                        if option != trimmed {
                            out.push(Diagnostic::error(
                                "question-options-untrimmed",
                                step.id.clone(),
                                format!(
                                    "question step `{id}` option `{option}` has leading or \
                                     trailing whitespace; write options trimmed"
                                ),
                                format!("trim option `{option}` to `{trimmed}`"),
                            ));
                        }
                        let length = option.chars().count();
                        if length > MAX_QUESTION_OPTION_CHARS {
                            out.push(Diagnostic::error(
                                "question-options-too-long",
                                step.id.clone(),
                                format!(
                                    "question step `{id}` option `{trimmed}` is {length} \
                                     characters; the limit is {MAX_QUESTION_OPTION_CHARS}"
                                ),
                                format!(
                                    "shorten the option to at most {MAX_QUESTION_OPTION_CHARS} \
                                     characters"
                                ),
                            ));
                        }
                        if option.contains(',') {
                            out.push(Diagnostic::error(
                                "question-options-character",
                                step.id.clone(),
                                format!(
                                    "question step `{id}` option `{option}` contains a comma; \
                                     options are comma-separated in the question file and multi \
                                     answers"
                                ),
                                format!("remove the comma from option `{option}`"),
                            ));
                        } else if option.chars().any(|character| {
                            character == '\n' || character == '\r' || character.is_control()
                        }) {
                            out.push(Diagnostic::error(
                                "question-options-character",
                                step.id.clone(),
                                format!(
                                    "question step `{id}` option `{option:?}` contains a line \
                                     break or control character"
                                ),
                                format!(
                                    "remove the line break or control character from option \
                                     `{option:?}`"
                                ),
                            ));
                        }
                        if !seen.insert(option.as_str()) {
                            out.push(Diagnostic::error(
                                "question-options-duplicate",
                                step.id.clone(),
                                format!(
                                    "question step `{id}` lists the option `{option}` more than \
                                     once"
                                ),
                                format!(
                                    "keep one `{option}` on question step `{id}` and remove the \
                                     duplicate"
                                ),
                            ));
                        }
                    }
                }
            }
        }
    }
    if ask.is_typed() {
        for edge in &step.edges {
            if matches!(edge.when, Trigger::AnswerYes | Trigger::AnswerNo) {
                out.push(Diagnostic::error(
                    "edge-typed-answer",
                    step.id.clone(),
                    format!(
                        "question step `{id}` asks `{}`, which has no yes/no answer, so it \
                         cannot raise `{}`",
                        ask.as_str(),
                        edge.when.as_str()
                    ),
                    format!(
                        "remove the `{}` edge from question step `{id}`; a typed question \
                         proceeds to its dependents once a valid answer is recorded",
                        edge.when.as_str()
                    ),
                ));
            }
        }
    }
    out
}

/// The kind of step a trigger belongs to, for an error a person reads.
fn trigger_owner(trigger: Trigger) -> &'static str {
    match trigger {
        Trigger::VerdictChanges | Trigger::VerdictReady => "harness",
        Trigger::GateFailed | Trigger::GatePassed => "gate",
        Trigger::AnswerNo | Trigger::AnswerYes => "question",
        Trigger::Blocked => "harness",
    }
}

/// The refusal for a file whose schema this engine does not read.
fn schema_refusal(schema: u32) -> Error {
    Error::Workflow(format!(
        "schema {schema} is not supported; this engine understands schema {SCHEMA}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Workflow {
        Workflow::parse(text).expect("workflow parses")
    }

    fn ids(steps: &[&Step]) -> Vec<String> {
        steps.iter().map(|step| step.id.clone()).collect()
    }

    fn step(id: &str, kind: StepKind, depends_on: &[&str]) -> Step {
        Step {
            id: id.to_owned(),
            kind,
            enabled: true,
            skill: (kind == StepKind::Harness).then(|| "skill".to_owned()),
            harness: None,
            model: None,
            effort: None,
            agent: None,
            disable_mcp: false,
            command: (kind == StepKind::Gate).then(|| "cargo test".to_owned()),
            command_windows: None,
            cwd: None,
            timeout_secs: None,
            depends_on: Some(depends_on.iter().map(|dep| (*dep).to_owned()).collect()),
            produces: None,
            edges: Vec::new(),
            per_task: false,
            ask: None,
            options: None,
            mode: None,
            push: false,
            on_conflict: None,
            on_gate_failed: None,
        }
    }

    /// A step whose `depends_on` is omitted: it waits for every step declared
    /// before it.
    fn linked(id: &str, kind: StepKind) -> Step {
        let mut step = step(id, kind, &[]);
        step.depends_on = None;
        step
    }

    fn workflow(steps: Vec<Step>) -> Workflow {
        Workflow {
            schema: SCHEMA,
            name: "test".to_owned(),
            revision: 1,
            max_parallel: DEFAULT_MAX_PARALLEL,
            steps,
            repo_map_cmd: None,
            repo_map: Default::default(),
            env: BTreeMap::new(),
            reviewer_read_only: true,
        }
    }

    #[test]
    fn a_valid_graph_validates() {
        let workflow = parse(
            r#"
schema = 3
name = "implement"
revision = 1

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

[[step]]
id = "test"
kind = "gate"
command = "cargo test"
"#,
        );
        workflow.validate().expect("valid");
        assert_eq!(workflow.steps.len(), 3);
        assert!(workflow.steps[1].per_task);
        assert!(!workflow.steps[0].per_task);
        assert_eq!(workflow.steps[0].produces.as_deref(), Some("spec.md"));
        assert_eq!(workflow.steps[2].command.as_deref(), Some("cargo test"));
        assert_eq!(workflow.max_parallel, DEFAULT_MAX_PARALLEL);
        // a step that names nothing waits for the ones before it
        assert_eq!(
            workflow.dependencies(&workflow.steps[2]),
            vec!["analyze".to_owned(), "code".to_owned()]
        );
    }

    #[test]
    fn a_step_is_enabled_unless_the_file_says_otherwise() {
        let workflow = parse(
            r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "on"
kind = "harness"
skill = "analyze"

[[step]]
id = "off"
kind = "harness"
skill = "analyze"
enabled = false
"#,
        );
        assert!(workflow.steps[0].enabled);
        assert!(!workflow.steps[1].enabled);
        assert!(workflow.has_enabled_step());
    }

    #[test]
    fn a_workflow_with_every_step_disabled_has_no_enabled_step() {
        let mut off = step("a", StepKind::Harness, &[]);
        off.enabled = false;
        let workflow = workflow(vec![off]);
        workflow
            .validate()
            .expect("a disabled graph is still a graph");
        assert!(!workflow.has_enabled_step());
    }

    #[test]
    fn a_disabled_step_is_transparent_to_its_dependents() {
        let mut middle = step("middle", StepKind::Harness, &["first"]);
        middle.enabled = false;
        let workflow = workflow(vec![
            step("first", StepKind::Harness, &[]),
            middle,
            step("last", StepKind::Harness, &["middle"]),
        ]);
        let last = workflow.step("last").expect("last");
        assert_eq!(workflow.resolve(last), vec!["first".to_owned()]);
    }

    #[test]
    fn gate_ancestors_returns_the_whole_chain_in_declaration_order() {
        // `merge` depends on `test`, `test` on `lint`: the merge needs both
        // gates, not only its direct dependency.
        let mut merge = step("merge", StepKind::Merge, &["test"]);
        merge.per_task = true;
        let workflow = workflow(vec![
            step("code", StepKind::Harness, &[]),
            step("lint", StepKind::Gate, &["code"]),
            step("test", StepKind::Gate, &["lint"]),
            merge,
        ]);
        workflow.validate().expect("valid");
        let merge = workflow.step("merge").expect("merge");
        assert_eq!(
            ids(&workflow.gate_ancestors(merge)),
            vec!["lint".to_owned(), "test".to_owned()]
        );
    }

    #[test]
    fn gate_ancestors_keeps_the_files_order_not_the_dependency_order() {
        // A file may declare a gate above the gate it depends on; the answer
        // keeps the file's order, because that is the engine's tie-break.
        let mut merge = step("merge", StepKind::Merge, &["test"]);
        merge.per_task = true;
        let workflow = workflow(vec![
            step("test", StepKind::Gate, &["lint"]),
            step("lint", StepKind::Gate, &[]),
            merge,
        ]);
        workflow.validate().expect("valid");
        let merge = workflow.step("merge").expect("merge");
        assert_eq!(
            ids(&workflow.gate_ancestors(merge)),
            vec!["test".to_owned(), "lint".to_owned()]
        );
    }

    #[test]
    fn gate_ancestors_excludes_a_gate_the_merge_does_not_depend_on() {
        let mut merge = step("merge", StepKind::Merge, &["test"]);
        merge.per_task = true;
        let workflow = workflow(vec![
            step("code", StepKind::Harness, &[]),
            step("format", StepKind::Gate, &[]),
            step("test", StepKind::Gate, &["code"]),
            merge,
        ]);
        workflow.validate().expect("valid");
        let merge = workflow.step("merge").expect("merge");
        assert_eq!(
            ids(&workflow.gate_ancestors(merge)),
            vec!["test".to_owned()]
        );
    }

    #[test]
    fn gate_ancestors_skips_a_disabled_gate_and_keeps_what_it_waited_for() {
        // A disabled gate will not run, so it is not returned; what it waited
        // for still is, the same way `resolve` treats a disabled step.
        let mut off = step("test", StepKind::Gate, &["lint"]);
        off.enabled = false;
        let mut merge = step("merge", StepKind::Merge, &["test"]);
        merge.per_task = true;
        let workflow = workflow(vec![step("lint", StepKind::Gate, &[]), off, merge]);
        workflow.validate().expect("valid");
        let merge = workflow.step("merge").expect("merge");
        assert_eq!(
            ids(&workflow.gate_ancestors(merge)),
            vec!["lint".to_owned()]
        );
    }

    #[test]
    fn a_chain_of_disabled_steps_resolves_to_the_last_enabled_ancestor() {
        let mut one = step("one", StepKind::Harness, &["root"]);
        one.enabled = false;
        let mut two = step("two", StepKind::Harness, &["one"]);
        two.enabled = false;
        let workflow = workflow(vec![
            step("root", StepKind::Harness, &[]),
            one,
            two,
            step("end", StepKind::Harness, &["two"]),
        ]);
        let end = workflow.step("end").expect("end");
        assert_eq!(workflow.resolve(end), vec!["root".to_owned()]);
    }

    #[test]
    fn a_disabled_step_never_becomes_ready() {
        let mut off = step("off", StepKind::Harness, &[]);
        off.enabled = false;
        let workflow = workflow(vec![off, step("on", StepKind::Harness, &[])]);
        assert_eq!(
            ids(&workflow.ready(&BTreeSet::new())),
            vec!["on".to_owned()]
        );
    }

    #[test]
    fn waves_group_steps_by_depth() {
        let workflow = workflow(vec![
            step("analyze", StepKind::Harness, &[]),
            step("split", StepKind::Harness, &["analyze"]),
            step("docs", StepKind::Harness, &["analyze"]),
            step("code", StepKind::Harness, &["split", "docs"]),
        ]);
        let waves: Vec<Vec<String>> = workflow
            .waves()
            .iter()
            .map(|wave| wave.iter().map(|step| step.id.clone()).collect())
            .collect();
        assert_eq!(
            waves,
            vec![
                vec!["analyze".to_owned()],
                vec!["split".to_owned(), "docs".to_owned()],
                vec!["code".to_owned()],
            ]
        );
    }

    #[test]
    fn a_merge_step_parses_and_validates() {
        let workflow = parse(
            r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"
depends_on = ["code"]
"#,
        );
        workflow.validate().expect("a per-task merge step is valid");
        assert_eq!(workflow.steps[1].kind, StepKind::Merge);
        assert!(workflow.steps[1].per_task);
        assert_eq!(workflow.steps[1].mode.as_deref(), Some("local"));
    }

    #[test]
    fn a_merge_step_must_be_per_task() {
        let mut merge = step("merge", StepKind::Merge, &[]);
        merge.per_task = false;
        let error = workflow(vec![merge]).validate().expect_err("not per_task");
        assert!(error.to_string().contains("must be per_task"), "{error}");
    }

    #[test]
    fn a_merge_step_carries_no_skill() {
        let mut merge = step("merge", StepKind::Merge, &[]);
        merge.per_task = true;
        merge.skill = Some("merge".to_owned());
        let error = workflow(vec![merge]).validate().expect_err("skill");
        assert!(error.to_string().contains("carries no skill"), "{error}");
    }

    #[test]
    fn a_merge_step_carries_no_command() {
        let mut merge = step("merge", StepKind::Merge, &[]);
        merge.per_task = true;
        merge.command = Some("cargo test".to_owned());
        let error = workflow(vec![merge]).validate().expect_err("command");
        assert!(error.to_string().contains("is not a gate step"), "{error}");
    }

    #[test]
    fn a_gate_step_needs_a_command() {
        let mut gate = step("check", StepKind::Gate, &[]);
        gate.command = None;
        let error = workflow(vec![gate]).validate().expect_err("command");
        assert!(error.to_string().contains("has no command"), "{error}");
    }

    #[test]
    fn a_disabled_gate_step_without_a_command_validates() {
        // A step that will not run is not a reason to refuse the run: a
        // half-written gate step can be parked while it is off.
        let mut parked = step("check", StepKind::Gate, &[]);
        parked.command = None;
        parked.enabled = false;
        let graph = workflow(vec![parked, step("code", StepKind::Harness, &[])]);
        graph
            .validate()
            .expect("a disabled step is not asked for its content");

        let mut on = graph.clone();
        on.steps[0].enabled = true;
        let error = on
            .validate()
            .expect_err("switching it on asks for its command");
        assert!(
            error
                .to_string()
                .contains("gate step `check` has no command"),
            "{error}"
        );
    }

    #[test]
    fn an_enabled_gate_cannot_keep_a_replace_placeholder() {
        let mut gate = step("check", StepKind::Gate, &[]);
        gate.command = Some("REPLACE: the repository's test command".to_owned());
        let graph = workflow(vec![gate]);
        // The generic graph validation accepts the example skeleton's shape.
        graph
            .validate()
            .expect("generic validation accepts a placeholder");
        let error = graph
            .validate_no_placeholders()
            .expect_err("the save/add check refuses a placeholder");
        let message = error.to_string();
        assert!(message.contains("gate step `check`"), "{message}");
        assert!(message.contains("REPLACE:"), "{message}");
        assert!(message.contains("command"), "{message}");
    }

    #[test]
    fn a_disabled_gate_may_keep_its_placeholder_and_enabling_it_is_refused() {
        // The shipped default menu is saved with every step off: a parked
        // placeholder is the menu itself, not a gate that will run.
        let mut parked = step("check", StepKind::Gate, &[]);
        parked.command = Some("REPLACE: the repository's test command".to_owned());
        parked.enabled = false;
        let graph = workflow(vec![parked, step("code", StepKind::Harness, &[])]);
        graph
            .validate()
            .expect("a disabled placeholder gate is parked, not run");
        graph
            .validate_no_placeholders()
            .expect("a parked placeholder gate is allowed");

        let mut on = graph.clone();
        on.steps[0].enabled = true;
        on.validate().expect("structural validation still passes");
        let error = on
            .validate_no_placeholders()
            .expect_err("an enabled placeholder gate is refused");
        assert!(error.to_string().contains("REPLACE:"), "{error}");
    }

    #[test]
    fn a_windows_gate_command_cannot_keep_a_replace_placeholder() {
        let mut gate = step("check", StepKind::Gate, &[]);
        gate.command = Some("cargo test".to_owned());
        gate.command_windows = Some("REPLACE: the repository's Windows test command".to_owned());
        let graph = workflow(vec![gate]);
        graph
            .validate()
            .expect("generic validation accepts a placeholder");
        let error = graph.validate_no_placeholders().expect_err("placeholder");
        let message = error.to_string();
        assert!(message.contains("command_windows"), "{message}");
        assert!(message.contains("REPLACE:"), "{message}");
    }

    #[test]
    fn a_non_gate_step_carries_no_command() {
        let mut harness = step("code", StepKind::Harness, &[]);
        harness.command = Some("cargo test".to_owned());
        let error = workflow(vec![harness]).validate().expect_err("command");
        assert!(error.to_string().contains("is not a gate step"), "{error}");
    }

    #[test]
    fn a_non_gate_step_carries_no_windows_command() {
        let mut harness = step("code", StepKind::Harness, &[]);
        harness.command_windows = Some("dotnet test".to_owned());
        let error = workflow(vec![harness])
            .validate()
            .expect_err("command_windows");
        assert!(
            error.to_string().contains("command_windows")
                && error.to_string().contains("is not a gate step"),
            "{error}"
        );
    }

    #[test]
    fn a_gate_step_may_carry_a_windows_command_that_round_trips() {
        let graph = parse(
            "schema = 3\nname = \"x\"\nrevision = 1\n\n\
             [[step]]\nid = \"test\"\nkind = \"gate\"\ncommand = \"dotnet test\"\n\
             command_windows = \"dotnet test --no-build\"\n",
        );
        graph.validate().expect("valid");
        assert_eq!(
            graph
                .step("test")
                .and_then(|step| step.command_windows.as_deref()),
            Some("dotnet test --no-build")
        );
        #[cfg(not(windows))]
        assert_eq!(
            graph
                .step("test")
                .expect("test")
                .gate()
                .expect("gate")
                .command,
            "dotnet test",
            "on Unix the default command runs"
        );
        #[cfg(windows)]
        assert_eq!(
            graph
                .step("test")
                .expect("test")
                .gate()
                .expect("gate")
                .command,
            "dotnet test --no-build",
            "on Windows the override runs"
        );
        let text = graph.to_toml().expect("serializes");
        assert!(
            text.contains("command_windows = \"dotnet test --no-build\""),
            "{text}"
        );
        let again = parse(&text);
        assert_eq!(again, graph, "the override round-trips through the file");

        let mut blank = step("test", StepKind::Gate, &[]);
        blank.command = Some("dotnet test".to_owned());
        blank.command_windows = Some("   ".to_owned());
        let error = workflow(vec![blank])
            .validate()
            .expect_err("blank override");
        assert!(
            error.to_string().contains("blank command_windows"),
            "{error}"
        );
    }

    #[test]
    fn the_workflow_env_table_is_validated_and_round_trips() {
        let graph = parse(
            "schema = 3\nname = \"x\"\nrevision = 1\n\n\
             [env]\nPATH = \"/flow/bin\"\nDOTNET_CLI_TELEMETRY_OPTOUT = \"1\"\n\n\
             [[step]]\nid = \"test\"\nkind = \"gate\"\ncommand = \"dotnet test\"\n",
        );
        graph.validate().expect("valid");
        assert_eq!(graph.env.get("PATH").map(String::as_str), Some("/flow/bin"));
        let text = graph.to_toml().expect("serializes");
        assert!(text.contains("[env]"), "{text}");
        assert!(text.contains("PATH = \"/flow/bin\""), "{text}");
        assert_eq!(parse(&text), graph, "env round-trips through the file");

        let bad_key = parse(
            "schema = 3\nname = \"x\"\nrevision = 1\n\n\
             [env]\n\"BAD=KEY\" = \"x\"\n\n\
             [[step]]\nid = \"test\"\nkind = \"gate\"\ncommand = \"dotnet test\"\n",
        );
        let error = bad_key.validate().expect_err("a key with = is refused");
        assert!(error.to_string().contains("env key"), "{error}");

        let mut bad_value = graph.clone();
        bad_value.env.insert("BAD".to_owned(), "a\0b".to_owned());
        let error = bad_value.validate().expect_err("a NUL value is refused");
        assert!(error.to_string().contains("NUL"), "{error}");
    }

    #[test]
    fn only_a_gate_step_carries_a_folder_or_timeout() {
        for kind in [
            StepKind::Harness,
            StepKind::Question,
            StepKind::Merge,
            StepKind::Cleanup,
        ] {
            for field in ["cwd", "timeout_secs"] {
                let mut candidate = step("fielded", kind, &[]);
                candidate.per_task = kind == StepKind::Merge;
                if field == "cwd" {
                    candidate.cwd = Some(".".to_owned());
                } else {
                    candidate.timeout_secs = Some(30);
                }
                let error = workflow(vec![candidate])
                    .validate()
                    .expect_err("a non-gate step has nothing to run in a folder");
                let text = error.to_string();
                assert!(
                    text.contains("step `fielded` carries") && text.contains(field),
                    "{kind:?}/{field}: {text}"
                );
                assert!(
                    text.contains("is not a gate step"),
                    "{kind:?}/{field}: {text}"
                );
            }
        }

        let mut gate = step("check", StepKind::Gate, &[]);
        gate.cwd = Some("crates/inner".to_owned());
        gate.timeout_secs = Some(30);
        workflow(vec![gate])
            .validate()
            .expect("a gate carries its folder and timeout");
    }

    #[test]
    fn an_effort_needs_a_model() {
        let mut harness = step("code", StepKind::Harness, &[]);
        harness.effort = Some("high".to_owned());
        let error = workflow(vec![harness]).validate().expect_err("effort");
        assert!(error.to_string().contains("no model"), "{error}");
    }

    #[test]
    fn an_empty_harness_model_or_effort_is_unset() {
        let mut harness = step("code", StepKind::Harness, &[]);
        harness.harness = Some(String::new());
        harness.model = Some("   ".to_owned());
        harness.effort = Some(String::new());
        workflow(vec![harness])
            .validate()
            .expect("empty fields name nothing");

        let mut gate = step("check", StepKind::Gate, &[]);
        gate.harness = Some(String::new());
        gate.model = Some(String::new());
        gate.effort = Some(String::new());
        workflow(vec![gate])
            .validate()
            .expect("empty fields name nothing on a gate either");

        let mut harness = step("code", StepKind::Harness, &[]);
        harness.effort = Some("high".to_owned());
        harness.model = Some(String::new());
        let error = workflow(vec![harness])
            .validate()
            .expect_err("an empty model is no model for an effort");
        assert!(error.to_string().contains("no model"), "{error}");
    }

    #[test]
    fn a_harness_step_may_name_a_harness_model_and_effort() {
        let mut harness = step("code", StepKind::Harness, &[]);
        harness.harness = Some("dsh".to_owned());
        harness.model = Some("opencode-go/deepseek-v4.1-flash".to_owned());
        harness.effort = Some("high".to_owned());
        workflow(vec![harness]).validate().expect("valid");
    }

    #[test]
    fn a_non_harness_step_carries_no_model() {
        let mut gate = step("check", StepKind::Gate, &[]);
        gate.model = Some("some-model".to_owned());
        let error = workflow(vec![gate]).validate().expect_err("model");
        assert!(
            error.to_string().contains("is not a harness step"),
            "{error}"
        );
    }

    #[test]
    fn a_non_harness_step_carries_no_agent() {
        for kind in [
            StepKind::Gate,
            StepKind::Question,
            StepKind::Merge,
            StepKind::Cleanup,
        ] {
            let mut candidate = step("agented", kind, &[]);
            candidate.per_task = kind == StepKind::Merge;
            candidate.agent = Some("build".to_owned());
            let error = workflow(vec![candidate])
                .validate()
                .expect_err("a non-harness step has no session to run an agent in");
            let text = error.to_string();
            assert!(
                text.contains("agent") && text.contains("is not a harness step"),
                "{kind:?}: {text}"
            );
        }
    }

    #[test]
    fn a_harness_step_may_name_an_agent() {
        let mut harness = step("code", StepKind::Harness, &[]);
        harness.agent = Some("build".to_owned());
        workflow(vec![harness]).validate().expect("valid");
    }

    #[test]
    fn an_agent_name_outside_the_grammar_is_refused() {
        for agent in [
            "build reviewer",
            "build/reviewer",
            "build:reviewer",
            "@build",
            ".build",
            "-build",
            "build!",
            "büild",
            &"a".repeat(65),
        ] {
            let mut harness = step("agented", StepKind::Harness, &[]);
            harness.agent = Some(agent.to_owned());
            let error = workflow(vec![harness])
                .validate()
                .expect_err("an agent name outside the grammar is refused");
            let text = error.to_string();
            assert!(
                text.contains("`agented`") && text.contains("agent"),
                "{agent:?}: {text}"
            );
        }
    }

    #[test]
    fn an_agent_name_is_trimmed_and_an_empty_one_is_unset() {
        let mut harness = step("code", StepKind::Harness, &[]);
        harness.agent = Some("  warp-flow-demo  ".to_owned());
        workflow(vec![harness.clone()])
            .validate()
            .expect("surrounding whitespace is ignored");
        assert_eq!(harness.declared_agent(), Some("warp-flow-demo"));

        let mut harness = step("code", StepKind::Harness, &[]);
        harness.agent = Some("   ".to_owned());
        workflow(vec![harness])
            .validate()
            .expect("an empty agent names nothing");

        let mut gate = step("check", StepKind::Gate, &[]);
        gate.agent = Some(String::new());
        workflow(vec![gate])
            .validate()
            .expect("an empty agent names nothing on a gate either");
    }

    #[test]
    fn an_agent_round_trips_through_toml() {
        let workflow = parse(
            r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
agent = "warp-flow-demo-7f3a"
"#,
        );
        workflow.validate().expect("valid");
        let text = toml::to_string_pretty(&workflow).expect("serializes");
        assert!(text.contains(r#"agent = "warp-flow-demo-7f3a""#), "{text}");
        let again = Workflow::parse(&text).expect("re-parses");
        assert_eq!(again.steps[0].agent.as_deref(), Some("warp-flow-demo-7f3a"));
        assert_eq!(again, workflow);
    }

    #[test]
    fn only_a_harness_step_carries_a_skill() {
        for kind in [
            StepKind::Gate,
            StepKind::Question,
            StepKind::Merge,
            StepKind::Cleanup,
        ] {
            let mut candidate = step("skilled", kind, &[]);
            candidate.per_task = kind == StepKind::Merge;
            candidate.skill = Some("code".to_owned());
            let error = workflow(vec![candidate])
                .validate()
                .expect_err("a non-harness step has no session to hand a skill");
            let text = error.to_string();
            assert!(
                text.contains("skill") && text.contains("skilled"),
                "{kind:?}: {text}"
            );
            if matches!(kind, StepKind::Gate | StepKind::Question) {
                assert!(text.contains("is not a harness step"), "{kind:?}: {text}");
            }
        }
    }

    #[test]
    fn a_merge_policy_belongs_to_the_merge_step() {
        let mut harness = step("code", StepKind::Harness, &[]);
        harness.push = true;
        let error = workflow(vec![harness]).validate().expect_err("push");
        assert!(error.to_string().contains("is not a merge step"), "{error}");
    }

    #[test]
    fn the_pr_merge_mode_is_opt_in_and_refuses_push() {
        let mut merge = step("merge", StepKind::Merge, &[]);
        merge.per_task = true;
        merge.mode = Some("pr".to_owned());
        workflow(vec![merge.clone()]).validate().expect("pr");
        merge.push = true;
        let error = workflow(vec![merge.clone()])
            .validate()
            .expect_err("pr + push");
        assert!(
            error.to_string().contains("mode") && error.to_string().contains("push"),
            "{error}"
        );
        merge.push = false;
        merge.mode = Some("bogus".to_owned());
        let error = workflow(vec![merge]).validate().expect_err("unknown mode");
        assert!(error.to_string().contains("unknown mode"), "{error}");
    }

    #[test]
    fn zero_parallelism_is_rejected() {
        let mut workflow = workflow(vec![step("a", StepKind::Harness, &[])]);
        workflow.max_parallel = 0;
        let error = workflow.validate().expect_err("max_parallel");
        assert!(error.to_string().contains("max_parallel is 0"), "{error}");
    }

    #[test]
    fn duplicate_ids_are_rejected() {
        let workflow = workflow(vec![
            step("a", StepKind::Harness, &[]),
            step("a", StepKind::Harness, &[]),
        ]);
        let error = workflow.validate().expect_err("duplicate");
        assert!(
            error.to_string().contains("duplicate step id `a`"),
            "{error}"
        );
    }

    #[test]
    fn a_missing_dependency_is_rejected() {
        let workflow = workflow(vec![step("a", StepKind::Harness, &["nope"])]);
        let error = workflow.validate().expect_err("missing dependency");
        assert!(
            error
                .to_string()
                .contains("step `a` depends on unknown step `nope`"),
            "{error}"
        );
    }

    #[test]
    fn a_cycle_is_reported_with_its_path() {
        let workflow = workflow(vec![
            step("a", StepKind::Harness, &["b"]),
            step("b", StepKind::Harness, &["a"]),
        ]);
        let error = workflow.validate().expect_err("cycle");
        assert!(
            error
                .to_string()
                .contains("cycle in the graph: a -> b -> a"),
            "{error}"
        );
    }

    #[test]
    fn a_harness_step_needs_a_skill() {
        let mut harness = step("a", StepKind::Harness, &[]);
        harness.skill = None;
        let error = workflow(vec![harness]).validate().expect_err("skill");
        assert!(error.to_string().contains("has no skill"), "{error}");
    }

    #[test]
    fn an_empty_graph_is_rejected() {
        let error = workflow(Vec::new()).validate().expect_err("empty");
        assert!(error.to_string().contains("no steps"), "{error}");
    }

    #[test]
    fn an_older_schema_is_refused_without_migration_instructions() {
        for schema in [0, 1, 2] {
            let mut workflow = workflow(vec![step("a", StepKind::Harness, &[])]);
            workflow.schema = schema;
            let error = workflow.validate().expect_err("schema");
            assert_eq!(
                error.to_string(),
                format!(
                    "invalid workflow: schema {schema} is not supported; this engine understands schema {SCHEMA}"
                )
            );
        }
    }

    #[test]
    fn a_real_schema_one_file_fails_without_migration_prose() {
        // The file as it actually existed: a gate step named a gate in
        // `.flow/flow.toml` with `gate = "fmt"`, a key this schema does not
        // have. The parser refuses it outright, with no migration instructions.
        let error = Workflow::parse(
            r#"
schema = 1
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"

[[step]]
id = "fmt"
kind = "gate"
gate = "fmt"
depends_on = ["code"]
"#,
        )
        .expect_err("a schema-1 file is refused");
        let text = error.to_string();
        assert!(text.contains("unknown field"), "{text}");
        assert!(!text.contains("migrate"), "{text}");
        assert!(!text.contains("upgrade"), "{text}");
        assert!(!text.contains("flow.toml"), "{text}");
    }

    #[test]
    fn a_future_schema_is_rejected() {
        let mut workflow = workflow(vec![step("a", StepKind::Harness, &[])]);
        workflow.schema = SCHEMA + 1;
        let error = workflow.validate().expect_err("schema");
        assert_eq!(
            error.to_string(),
            format!(
                "invalid workflow: schema {} is not supported; this engine understands schema {SCHEMA}",
                SCHEMA + 1
            )
        );
    }

    #[test]
    fn a_written_workflow_reads_back_the_same() {
        let graph = workflow(vec![
            step("analyze", StepKind::Harness, &[]),
            step("check", StepKind::Gate, &["analyze"]),
        ]);
        let text = graph.to_toml().expect("write");
        assert!(text.starts_with("schema = 3\n"), "{text}");
        assert!(text.contains("name = \"test\""), "{text}");
        assert!(text.contains("[[step]]"), "{text}");
        let back = parse(&text);
        assert_eq!(back, graph);
    }

    #[test]
    fn an_invalid_graph_cannot_be_written() {
        let error = workflow(Vec::new())
            .to_toml()
            .expect_err("an empty graph is refused");
        assert!(error.to_string().contains("no steps"), "{error}");
    }

    #[test]
    fn saving_bumps_the_revision_and_a_no_op_save_does_not() {
        let dir = crate::test_support::TempDir::new();
        let path = crate::layout::workflow_file(dir.path());
        let graph = workflow(vec![step("analyze", StepKind::Harness, &[])]);
        graph.write(&path).expect("write");
        let before = fs::read(&path).expect("the file's bytes");

        // the same graph saved again is not a revision
        let saved = graph.save(&path).expect("save");
        assert_eq!(saved.revision, graph.revision);
        assert_eq!(
            fs::read(&path).expect("the file's bytes"),
            before,
            "a no-op save writes nothing"
        );
        assert_eq!(
            Workflow::read(&path).expect("read").revision,
            graph.revision
        );

        // a changed step is
        let mut changed = graph.clone();
        changed.steps[0].produces = Some("spec.md".to_owned());
        let saved = changed.save(&path).expect("save");
        assert_eq!(saved.revision, graph.revision + 1);
        let on_disk = Workflow::read(&path).expect("read");
        assert_eq!(on_disk.revision, graph.revision + 1);
        assert_eq!(on_disk.steps[0].produces.as_deref(), Some("spec.md"));
    }

    #[test]
    fn saving_only_the_parallelism_budget_appends_a_revision() {
        // The parallelism budget is part of the graph: a save that widens it is
        // a change, not a no-op the editor silently throws away.
        let dir = crate::test_support::TempDir::new();
        let path = crate::layout::workflow_file(dir.path());
        let graph = workflow(vec![step("analyze", StepKind::Harness, &[])]);
        graph.write(&path).expect("write");

        let mut wider = graph.clone();
        wider.max_parallel = graph.max_parallel + 1;
        let saved = wider.save(&path).expect("save");
        assert_eq!(saved.revision, graph.revision + 1);
        let on_disk = Workflow::read(&path).expect("read");
        assert_eq!(on_disk.revision, graph.revision + 1);
        assert_eq!(on_disk.max_parallel, graph.max_parallel + 1);
    }

    #[test]
    fn a_save_refuses_to_overwrite_an_external_edit() {
        let dir = crate::test_support::TempDir::new();
        let path = crate::layout::workflow_file(dir.path());
        let loaded = workflow(vec![step("analyze", StepKind::Harness, &[])]);
        loaded.write(&path).expect("write");

        // Another writer edits the same file and appends its own revision.
        let mut external = loaded.clone();
        external.steps[0].produces = Some("external.md".to_owned());
        let external_saved = external.save(&path).expect("external save");
        assert_eq!(external_saved.revision, loaded.revision + 1);

        // This caller still holds the revision it loaded and edits its copy:
        // its save must refuse instead of overwriting the external edit or
        // reusing the revision the external writer took.
        let mut mine = loaded.clone();
        mine.steps[0].produces = Some("mine.md".to_owned());
        let error = mine.save(&path).expect_err("an external edit is refused");
        let message = error.to_string();
        assert!(
            message.contains("the file changed on disk; reload"),
            "{message}"
        );
        let on_disk = Workflow::read(&path).expect("read");
        assert_eq!(
            on_disk, external_saved,
            "the refused save leaves the external edit untouched"
        );
    }

    #[test]
    fn a_save_appends_to_the_revision_on_disk() {
        let dir = crate::test_support::TempDir::new();
        let path = crate::layout::workflow_file(dir.path());
        let mut graph = workflow(vec![step("analyze", StepKind::Harness, &[])]);
        graph.revision = 7;
        graph.write(&path).expect("write");

        let mut edited = Workflow::read(&path).expect("read");
        edited.steps[0].produces = Some("spec.md".to_owned());
        let saved = edited.save(&path).expect("save");
        assert_eq!(
            saved.revision, 8,
            "the next revision is the file's revision plus one"
        );
        let on_disk = Workflow::read(&path).expect("read");
        assert_eq!(on_disk.revision, 8);
        assert_eq!(on_disk.steps[0].produces.as_deref(), Some("spec.md"));
    }

    #[test]
    fn an_unknown_field_is_rejected_at_parse_time() {
        let error = Workflow::parse(
            r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "a"
kind = "harness"
skill = "analyze"
depends-on = ["b"]
"#,
        )
        .expect_err("unknown field");
        assert!(error.to_string().contains("unknown field"), "{error}");
    }

    #[test]
    fn ready_follows_declaration_order_and_dependencies() {
        let workflow = workflow(vec![
            step("analyze", StepKind::Harness, &[]),
            step("split", StepKind::Harness, &["analyze"]),
            step("plan", StepKind::Question, &[]),
        ]);
        let mut done = BTreeSet::new();
        assert_eq!(
            ids(&workflow.ready(&done)),
            vec!["analyze".to_owned(), "plan".to_owned()]
        );
        done.insert("analyze".to_owned());
        assert_eq!(
            ids(&workflow.ready(&done)),
            vec!["split".to_owned(), "plan".to_owned()]
        );
        done.insert("split".to_owned());
        assert_eq!(ids(&workflow.ready(&done)), vec!["plan".to_owned()]);
        done.insert("plan".to_owned());
        assert!(workflow.ready(&done).is_empty());
    }

    /// A chain `analyze -> code -> review` where `review` may send work back.
    fn rework_graph() -> Workflow {
        let mut analyze = step("analyze", StepKind::Harness, &[]);
        analyze.produces = Some("spec.md".to_owned());
        let mut code = step("code", StepKind::Harness, &["analyze"]);
        code.produces = Some("code.md".to_owned());
        let mut review = step("review", StepKind::Harness, &["code"]);
        review.produces = Some("review.md".to_owned());
        review.edges = vec![edge("code", Trigger::VerdictChanges, Some(3))];
        workflow(vec![analyze, code, review])
    }

    /// One edge with the fields a test cares about.
    fn edge(to: &str, when: Trigger, max: Option<u32>) -> Edge {
        Edge {
            to: to.to_owned(),
            when,
            max,
            on_exhausted: None,
        }
    }

    #[test]
    fn an_edge_keeps_the_graph_acyclic() {
        let graph = rework_graph();
        graph.validate().expect("an edge is not a dependency");
        // The walk the validator makes still sees a chain, not a loop.
        let review = graph.step("review").expect("review");
        assert_eq!(
            graph
                .edge_target(&review.edges[0])
                .map(|step| step.id.as_str()),
            Some("code")
        );
    }

    #[test]
    fn an_edge_may_point_at_any_step_not_only_an_ancestor() {
        // The diagram this engine must draw has a back-edge from a join to one
        // of its branches, and from a chain's end to its start. Neither target
        // is "the step it waits for" in the old sense, and both are legal now.
        let mut root = step("root", StepKind::Harness, &[]);
        root.produces = Some("root.md".to_owned());
        let mut left = step("left", StepKind::Harness, &["root"]);
        left.produces = Some("left.md".to_owned());
        let mut right = step("right", StepKind::Harness, &["root"]);
        right.produces = Some("right.md".to_owned());
        let mut join = step("join", StepKind::Harness, &["left", "right"]);
        join.produces = Some("join.md".to_owned());
        // a sibling branch, not an ancestor of `join`'s own dependency chain
        join.edges = vec![edge("right", Trigger::VerdictChanges, Some(2))];
        let graph = workflow(vec![root, left, right, join]);
        graph
            .validate()
            .expect("a sibling branch is a legal target");
        assert_eq!(
            graph.edge_span("join", "right"),
            vec!["right".to_owned(), "join".to_owned()],
            "the span is the target and the sender, not the whole graph"
        );
    }

    #[test]
    fn an_edge_span_is_the_path_between_the_target_and_the_sender() {
        let graph = rework_graph();
        assert_eq!(
            graph.edge_span("review", "code"),
            vec!["code".to_owned(), "review".to_owned()],
            "code rebuilds the work and review judges it again"
        );
        // A target the sender does not wait for has no path: the span is the
        // target alone, and the scheduler walks forward from there.
        assert_eq!(
            graph.edge_span("review", "analyze"),
            vec!["analyze".to_owned(), "code".to_owned(), "review".to_owned()],
            "analyze is upstream, so the whole chain re-runs"
        );
    }

    #[test]
    fn a_sibling_edge_reruns_the_target_and_everything_that_read_it() {
        // `left` and `right` are siblings under `root`, and `join` reads both.
        // An edge from `left` to `right` is not a path back: the round has to
        // re-run `right` and the join that consumed it, or the join would stay
        // done over a `right.md` nobody rewrote.
        let mut root = step("root", StepKind::Harness, &[]);
        root.produces = Some("root.md".to_owned());
        let mut left = step("left", StepKind::Harness, &["root"]);
        left.produces = Some("left.md".to_owned());
        left.edges = vec![edge("right", Trigger::VerdictChanges, Some(2))];
        let mut right = step("right", StepKind::Harness, &["root"]);
        right.produces = Some("right.md".to_owned());
        let mut join = step("join", StepKind::Harness, &["left", "right"]);
        join.produces = Some("join.md".to_owned());
        let graph = workflow(vec![root, left, right, join]);
        assert_eq!(
            graph.edge_span("left", "right"),
            vec!["right".to_owned(), "join".to_owned()],
            "the target and its reader, in declaration order"
        );
    }

    #[test]
    fn an_edge_must_name_a_real_step() {
        let mut graph = rework_graph();
        graph.steps[2].edges = vec![edge("nowhere", Trigger::VerdictChanges, None)];
        let error = graph.validate().expect_err("unknown target");
        assert!(
            error.to_string().contains("which is not in the graph"),
            "{error}"
        );
    }

    #[test]
    fn a_verdict_edge_must_write_an_artifact() {
        let mut graph = rework_graph();
        graph.steps[2].produces = None;
        let error = graph.validate().expect_err("no produces");
        assert!(error.to_string().contains("writes no artifact"), "{error}");
    }

    #[test]
    fn an_edge_budget_of_zero_is_refused() {
        let mut graph = rework_graph();
        graph.steps[2].edges = vec![edge("code", Trigger::VerdictChanges, Some(0))];
        let error = graph.validate().expect_err("zero budget");
        assert!(error.to_string().contains("budget of 0"), "{error}");
    }

    #[test]
    fn an_edge_budget_falls_back_to_one() {
        let mut graph = rework_graph();
        graph.steps[2].edges = vec![edge("code", Trigger::VerdictChanges, None)];
        graph.validate().expect("a missing budget is allowed");
        assert_eq!(graph.steps[2].edges[0].budget(), 1);
        assert_eq!(graph.steps[2].edges[0].exhausted(), OnExhausted::Block);
    }

    #[test]
    fn a_merge_step_cannot_have_an_edge() {
        let mut merge = step("merge", StepKind::Merge, &["analyze"]);
        merge.per_task = true;
        merge.edges = vec![edge("analyze", Trigger::Blocked, None)];
        let graph = workflow(vec![
            {
                let mut analyze = step("analyze", StepKind::Harness, &[]);
                analyze.produces = Some("spec.md".to_owned());
                analyze
            },
            merge,
        ]);
        let error = graph.validate().expect_err("merge cannot loop");
        assert!(
            error.to_string().contains("either lands or fails"),
            "{error}"
        );
    }

    #[test]
    fn a_trigger_the_sender_cannot_raise_is_refused() {
        // A gate has no artifact, so it can never write a verdict.
        let mut gate = step("test", StepKind::Gate, &["code"]);
        gate.edges = vec![edge("code", Trigger::VerdictChanges, None)];
        let graph = workflow(vec![
            {
                let mut code = step("code", StepKind::Harness, &[]);
                code.produces = Some("code.md".to_owned());
                code
            },
            gate,
        ]);
        let error = graph.validate().expect_err("a gate cannot raise a verdict");
        assert!(
            error
                .to_string()
                .contains("can never raise `verdict_changes`"),
            "{error}"
        );
    }

    #[test]
    fn a_gate_may_loop_back_on_its_exit_code() {
        // The loop the old model could not express at all: the tests fail, so
        // the work goes back to the code step (ADR-0023).
        let mut code = step("code", StepKind::Harness, &[]);
        code.produces = Some("code.md".to_owned());
        let mut test = step("test", StepKind::Gate, &["code"]);
        test.edges = vec![edge("code", Trigger::GateFailed, Some(3))];
        let graph = workflow(vec![code, test]);
        graph.validate().expect("a gate may loop on its exit code");
        assert_eq!(
            graph.edge_span("test", "code"),
            vec!["code".to_owned(), "test".to_owned()]
        );
    }

    #[test]
    fn a_gate_may_loop_on_a_pass_but_not_on_blocked() {
        // `gate_passed` is the other half of the exit code: a gate that goes
        // green can send the work on to another round. `blocked` is a
        // session's word, not an exit code, so a gate cannot raise it.
        let mut code = step("code", StepKind::Harness, &[]);
        code.produces = Some("code.md".to_owned());
        let mut test = step("test", StepKind::Gate, &["code"]);
        test.edges = vec![edge("code", Trigger::GatePassed, Some(1))];
        workflow(vec![code.clone(), test])
            .validate()
            .expect("a gate may loop on a pass");

        let mut test = step("test", StepKind::Gate, &["code"]);
        test.edges = vec![edge("code", Trigger::Blocked, None)];
        let error = workflow(vec![code, test])
            .validate()
            .expect_err("a gate cannot report blocked");
        assert!(
            error.to_string().contains("can never raise `blocked`"),
            "{error}"
        );
        assert!(
            error.to_string().contains("belongs to a harness step"),
            "{error}"
        );
    }

    #[test]
    fn a_step_may_declare_several_edges() {
        let mut code = step("code", StepKind::Harness, &[]);
        code.produces = Some("code.md".to_owned());
        let mut review = step("review", StepKind::Harness, &["code"]);
        review.produces = Some("review.md".to_owned());
        review.edges = vec![
            edge("code", Trigger::VerdictChanges, Some(2)),
            edge("code", Trigger::Blocked, Some(1)),
        ];
        let graph = workflow(vec![code, review]);
        graph.validate().expect("two edges, two triggers");
        assert_eq!(graph.edges().len(), 2);
    }

    #[test]
    fn the_same_edge_twice_is_refused() {
        let mut graph = rework_graph();
        graph.steps[2].edges = vec![
            edge("code", Trigger::VerdictChanges, Some(1)),
            edge("code", Trigger::VerdictChanges, Some(2)),
        ];
        let error = graph.validate().expect_err("one edge written twice");
        assert!(error.to_string().contains("declares the edge"), "{error}");
    }

    #[test]
    fn the_same_trigger_twice_is_refused_even_for_different_targets() {
        let mut code = step("code", StepKind::Harness, &[]);
        code.produces = Some("code.md".to_owned());
        let mut docs = step("docs", StepKind::Harness, &["code"]);
        docs.produces = Some("docs.md".to_owned());
        let mut review = step("review", StepKind::Harness, &["docs"]);
        review.produces = Some("review.md".to_owned());
        review.edges = vec![
            edge("code", Trigger::VerdictChanges, Some(1)),
            edge("docs", Trigger::VerdictChanges, Some(1)),
        ];
        let error = workflow(vec![code, docs, review])
            .validate()
            .expect_err("one trigger cannot select two targets");
        let text = error.to_string();
        assert!(text.contains("step `review`"), "{text}");
        assert!(text.contains("`verdict_changes`"), "{text}");
        assert!(text.contains("twice"), "{text}");
    }

    #[test]
    fn a_step_that_names_nothing_waits_for_the_steps_declared_before_it() {
        let graph = workflow(vec![
            linked("one", StepKind::Harness),
            linked("two", StepKind::Harness),
            linked("three", StepKind::Harness),
        ]);
        graph.validate().expect("a pipeline needs no edges");
        assert!(graph.dependencies(&graph.steps[0]).is_empty());
        assert_eq!(graph.dependencies(&graph.steps[1]), vec!["one".to_owned()]);
        assert_eq!(
            graph.dependencies(&graph.steps[2]),
            vec!["one".to_owned(), "two".to_owned()]
        );
        // the last step waits for both, transitively as well
        assert_eq!(graph.resolve(&graph.steps[2]), vec!["one", "two"]);
    }

    #[test]
    fn a_late_step_that_names_nothing_is_not_in_the_first_wave() {
        // `third` says nothing, so it waits for the two steps declared before
        // it; `aside` says `depends_on = []`, so it starts with the run.
        let graph = workflow(vec![
            linked("first", StepKind::Harness),
            step("aside", StepKind::Harness, &[]),
            linked("third", StepKind::Harness),
        ]);
        graph.validate().expect("valid");
        assert_eq!(ids(&graph.ready(&BTreeSet::new())), vec!["first", "aside"]);
        assert_eq!(
            ids(&graph.ready(&BTreeSet::from(["first".to_owned()]))),
            vec!["aside"],
            "`third` also waits for `aside`"
        );
        assert_eq!(
            ids(&graph.ready(&BTreeSet::from(["first".to_owned(), "aside".to_owned()]))),
            vec!["third"]
        );
        let waves: Vec<Vec<String>> = graph.waves().iter().map(|wave| ids(wave)).collect();
        assert_eq!(
            waves,
            vec![
                vec!["first".to_owned(), "aside".to_owned()],
                vec!["third".to_owned()]
            ]
        );
    }

    #[test]
    fn a_step_that_names_steps_waits_for_exactly_those() {
        let graph = workflow(vec![
            linked("one", StepKind::Harness),
            linked("two", StepKind::Harness),
            // the branch leaves `one` and does not wait for `two`, which is
            // declared before it
            step("branch", StepKind::Harness, &["one"]),
        ]);
        graph.validate().expect("a branch is not a cycle");
        assert_eq!(
            graph.dependencies(&graph.steps[2]),
            vec!["one".to_owned()],
            "naming a step narrows the default"
        );
    }

    #[test]
    fn an_empty_set_is_a_root_wherever_it_is_declared() {
        let graph = workflow(vec![
            linked("one", StepKind::Harness),
            linked("two", StepKind::Harness),
            step("aside", StepKind::Harness, &[]),
        ]);
        graph.validate().expect("two entry points are allowed");
        assert!(
            graph.dependencies(&graph.steps[2]).is_empty(),
            "`depends_on = []` means nothing, not everything before"
        );
        assert!(graph.resolve(&graph.steps[2]).is_empty());
    }

    #[test]
    fn a_forward_dependency_through_the_default_is_a_cycle() {
        // `first` names a step declared after it, and that step names nothing —
        // so it waits for `first`, which waits for it.
        let graph = workflow(vec![
            step("first", StepKind::Harness, &["second"]),
            linked("second", StepKind::Harness),
        ]);
        let error = graph.validate().expect_err("the default closes a loop");
        assert!(error.to_string().contains("cycle"), "{error}");
    }

    #[test]
    fn a_disabled_step_passes_its_own_dependencies_on() {
        let mut graph = workflow(vec![
            linked("one", StepKind::Harness),
            linked("off", StepKind::Harness),
            linked("three", StepKind::Harness),
        ]);
        graph.steps[1].enabled = false;
        graph.validate().expect("a disabled step is not a cycle");
        assert_eq!(
            graph.resolve(&graph.steps[2]),
            vec!["one"],
            "`three` inherits what the disabled step waited for"
        );
    }

    #[test]
    fn an_edge_may_point_at_any_step_declared_before_it() {
        // with an omitted set every earlier step is upstream, so a loop from the
        // last step back to the first is legal without naming it
        let mut graph = workflow(vec![
            linked("analyze", StepKind::Harness),
            linked("code", StepKind::Harness),
            linked("review", StepKind::Harness),
        ]);
        graph.steps[0].produces = Some("spec.md".to_owned());
        graph.steps[2].produces = Some("review.md".to_owned());
        graph.steps[2].edges = vec![edge("analyze", Trigger::VerdictChanges, None)];
        graph.validate().expect("an earlier step is upstream");
    }

    /// A merge and the step it names: the shape ADR-0020 asks for.
    fn merge_with_conflict_step(conflict: Step) -> Workflow {
        let mut graph = workflow(vec![
            linked("code", StepKind::Harness),
            linked("merge", StepKind::Merge),
            conflict,
        ]);
        graph.steps[1].per_task = true;
        graph.steps[1].on_conflict = Some("resolve".to_owned());
        graph
    }

    #[test]
    fn a_merge_may_name_the_step_that_resolves_its_conflict() {
        let mut conflict = linked("resolve", StepKind::Harness);
        conflict.per_task = true;
        merge_with_conflict_step(conflict)
            .validate()
            .expect("the conflict step has the shape ADR-0020 asks for");
    }

    #[test]
    fn a_conflict_step_must_wait_for_its_merge() {
        // A root conflict step would be an ordinary candidate for every ready
        // task, which is the one thing its declaration must prevent.
        let mut conflict = step("resolve", StepKind::Harness, &[]);
        conflict.per_task = true;
        let error = merge_with_conflict_step(conflict)
            .validate()
            .expect_err("a conflict step that does not wait for the merge gets ordinary work");
        assert!(
            error.to_string().contains("must wait for merge step"),
            "{error}"
        );
    }

    #[test]
    fn an_enabled_conflict_step_needs_its_merge_enabled() {
        // With the merge off, `resolve` would inherit the merge's own
        // dependencies and run as an ordinary per-task step.
        let mut conflict = linked("resolve", StepKind::Harness);
        conflict.per_task = true;
        let mut graph = merge_with_conflict_step(conflict);
        graph.steps[1].enabled = false;
        let error = graph
            .validate()
            .expect_err("an enabled resolver beside a disabled merge runs alone");
        assert!(error.to_string().contains("is disabled"), "{error}");
    }

    /// A merge and the step that fixes a failed gate: the shape ADR-0024 asks
    /// for.
    fn merge_with_gate_fix_step(fixer: Step) -> Workflow {
        let mut graph = workflow(vec![
            linked("code", StepKind::Harness),
            linked("merge", StepKind::Merge),
            fixer,
        ]);
        graph.steps[1].per_task = true;
        graph.steps[1].on_gate_failed = Some("fix".to_owned());
        graph
    }

    #[test]
    fn a_merge_may_name_the_step_that_fixes_its_gates() {
        let mut fixer = linked("fix", StepKind::Harness);
        fixer.per_task = true;
        merge_with_gate_fix_step(fixer)
            .validate()
            .expect("the gate-failure step has the shape ADR-0024 asks for");
    }

    #[test]
    fn a_gate_failure_step_must_wait_for_its_merge() {
        // A root fixer would be an ordinary candidate for every ready task,
        // which is the one thing its declaration must prevent.
        let mut fixer = step("fix", StepKind::Harness, &[]);
        fixer.per_task = true;
        let error = merge_with_gate_fix_step(fixer)
            .validate()
            .expect_err("a fixer that does not wait for the merge gets ordinary work");
        assert!(
            error.to_string().contains("must wait for merge step"),
            "{error}"
        );
    }

    #[test]
    fn a_repair_step_belongs_to_one_merge_across_both_roles() {
        let mut merge_a = step("merge-a", StepKind::Merge, &["code"]);
        merge_a.per_task = true;
        merge_a.on_conflict = Some("fix".to_owned());
        let mut merge_b = step("merge-b", StepKind::Merge, &["code"]);
        merge_b.per_task = true;
        merge_b.on_gate_failed = Some("fix".to_owned());
        let mut fix = step("fix", StepKind::Harness, &["merge-a", "merge-b"]);
        fix.per_task = true;
        let graph = workflow(vec![
            step("code", StepKind::Harness, &[]),
            merge_a,
            merge_b,
            fix,
        ]);
        let error = graph
            .validate()
            .expect_err("one step cannot repair two merges in two roles");
        let text = error.to_string();
        assert!(text.contains("`fix`"), "{text}");
        assert!(
            text.contains("conflict") && text.contains("gate-failure"),
            "the refusal names both roles: {text}"
        );
        assert!(
            text.contains("merge-a") && text.contains("merge-b"),
            "the refusal names both merges: {text}"
        );
    }

    #[test]
    fn two_merges_may_not_name_the_same_repair_step_in_the_same_role() {
        let mut merge_a = step("merge-a", StepKind::Merge, &["code"]);
        merge_a.per_task = true;
        merge_a.on_conflict = Some("fix".to_owned());
        let mut merge_b = step("merge-b", StepKind::Merge, &["code"]);
        merge_b.per_task = true;
        merge_b.on_conflict = Some("fix".to_owned());
        let mut fix = step("fix", StepKind::Harness, &["merge-a", "merge-b"]);
        fix.per_task = true;
        let graph = workflow(vec![
            step("code", StepKind::Harness, &[]),
            merge_a,
            merge_b,
            fix,
        ]);
        let error = graph
            .validate()
            .expect_err("one conflict step cannot belong to two merges");
        let text = error.to_string();
        assert!(
            text.contains("conflict step `fix` is named by merge steps `merge-a` and `merge-b`"),
            "{text}"
        );
    }

    #[test]
    fn a_step_id_may_not_carry_the_records_separators() {
        // `run.md`'s table and `running:` list use `|`, `@` and `,`, and an
        // edge key uses `:`. An id carrying one of them writes a row a resume
        // cannot read back as the step it names.
        let graph = parse(
            r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "a|b"
kind = "harness"
skill = "analyze"
"#,
        );
        let error = graph.validate().expect_err("the separator is refused");
        assert!(error.to_string().contains("may not contain"), "{error}");
        assert!(error.to_string().contains("`|`"), "{error}");
    }

    #[test]
    fn a_step_id_may_not_carry_a_path_separator() {
        for id in ["back\\\\slash", "slash/id"] {
            let graph = parse(&format!(
                r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "{id}"
kind = "harness"
skill = "analyze"
"#
            ));
            let error = graph
                .validate()
                .expect_err("a path separator is refused in an id");
            assert!(error.to_string().contains("may not contain"), "{error}");
        }
    }

    #[test]
    fn a_step_id_may_not_collide_with_the_log_tables_markers() {
        for id in ["Step", "-", "---"] {
            let graph = parse(&format!(
                r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "{id}"
kind = "harness"
skill = "analyze"
"#
            ));
            let error = graph
                .validate()
                .expect_err("a log-table marker is not a step id");
            let text = error.to_string();
            assert!(text.contains(&format!("step id `{id}` collides")), "{text}");
            assert!(text.contains("log-table marker"), "{text}");
        }
    }

    #[test]
    fn a_disabled_cycle_resolves_without_recursing_forever() {
        // `validate` refuses this graph, but the editor calls `resolve` on a
        // graph mid-edit, so the disabled cycle must terminate there too.
        let graph = parse(
            r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "one"
kind = "harness"
skill = "code"
enabled = false
depends_on = ["two"]

[[step]]
id = "two"
kind = "harness"
skill = "code"
enabled = false
depends_on = ["one"]
"#,
        );
        assert!(graph.resolve(&graph.steps[0]).is_empty());
        assert!(graph.resolve(&graph.steps[1]).is_empty());
    }

    #[test]
    fn a_produced_artifact_stays_inside_the_issue_folder() {
        for produces in ["../escape.md", "/tmp/escape.md", "tasks/../../escape.md"] {
            let graph = parse(&format!(
                r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"
produces = "{produces}"
"#
            ));
            let error = graph
                .validate()
                .expect_err("a path outside the issue folder is refused");
            assert!(
                error.to_string().contains("relative path inside"),
                "{produces}: {error}"
            );
        }
    }

    #[test]
    fn a_gate_cwd_stays_inside_the_tree_it_measures() {
        for cwd in ["../..", "/tmp/elsewhere", "tasks/../../escape", "", "   "] {
            let mut gate = step("check", StepKind::Gate, &[]);
            gate.cwd = Some(cwd.to_owned());
            let error = workflow(vec![gate])
                .validate()
                .expect_err("a gate folder outside the measured tree is refused");
            let text = error.to_string();
            assert!(text.contains("gate step `check`"), "{cwd:?}: {text}");
            assert!(
                text.contains("relative path inside the measured tree"),
                "{cwd:?}: {text}"
            );
        }

        for cwd in [".", "crates/inner", "./scripts"] {
            let mut gate = step("check", StepKind::Gate, &[]);
            gate.cwd = Some(cwd.to_owned());
            workflow(vec![gate])
                .validate()
                .expect("a folder inside the measured tree is allowed");
        }
    }

    const REVIEW_FLOW: &str = r#"
schema = 3
name = "implement"
revision = 5

[[step]]
id = "code"
kind = "harness"
skill = "code"
harness = "opencode-v2"

[[step]]
id = "review"
kind = "harness"
skill = "review"
harness = "opencode-v2"
produces = "review.md"
"#;

    #[test]
    fn review_keeps_the_harness_and_agent_it_declares() {
        let workflow = Workflow::parse(REVIEW_FLOW).expect("parses");
        let review = workflow.steps.iter().find(|s| s.id == "review").unwrap();
        assert_eq!(review.harness.as_deref(), Some("opencode-v2"));
        assert_eq!(review.agent, None);
        let code = workflow.steps.iter().find(|s| s.id == "code").unwrap();
        assert_eq!(code.harness.as_deref(), Some("opencode-v2"));
        assert_eq!(code.agent, None);
    }

    #[test]
    fn reviewer_read_only_false_leaves_review_as_declared() {
        let text = REVIEW_FLOW.replace(
            "revision = 5
",
            "revision = 5
reviewer_read_only = false
",
        );
        let workflow = Workflow::parse(&text).expect("parses");
        assert!(!workflow.reviewer_read_only);
        let review = workflow.steps.iter().find(|s| s.id == "review").unwrap();
        assert_eq!(review.harness.as_deref(), Some("opencode-v2"));
        assert_eq!(review.agent, None);
    }

    #[test]
    fn a_review_on_another_harness_or_with_its_own_agent_is_left_alone() {
        let dsh = REVIEW_FLOW.replace(
            r#"skill = "review"
harness = "opencode-v2""#,
            r#"skill = "review"
harness = "dsh""#,
        );
        let workflow = Workflow::parse(&dsh).expect("parses");
        let review = workflow.steps.iter().find(|s| s.id == "review").unwrap();
        assert_eq!(review.harness.as_deref(), Some("dsh"));
        assert_eq!(review.agent, None);

        let named = REVIEW_FLOW.replace(
            r#"skill = "review"
harness = "opencode-v2""#,
            r#"skill = "review"
harness = "opencode-v2"
agent = "plan""#,
        );
        let workflow = Workflow::parse(&named).expect("parses");
        let review = workflow.steps.iter().find(|s| s.id == "review").unwrap();
        assert_eq!(review.agent.as_deref(), Some("plan"));
    }

    #[test]
    fn reviewer_read_only_round_trips_only_when_off() {
        let on = Workflow::parse(REVIEW_FLOW).expect("parses");
        let text = toml::to_string_pretty(&on).expect("serializes");
        assert!(!text.contains("reviewer_read_only"));
        let off = Workflow::parse(&REVIEW_FLOW.replace(
            "revision = 5
",
            "revision = 5
reviewer_read_only = false
",
        ))
        .expect("parses");
        let text = toml::to_string_pretty(&off).expect("serializes");
        assert!(text.contains("reviewer_read_only = false"), "{text}");
        let again = Workflow::parse(&text).expect("re-parses");
        assert!(!again.reviewer_read_only);
    }

    #[test]
    fn saving_env_repo_map_and_reviewer_only_changes_appends_a_revision() {
        // The editor owns `[env]`, `repo_map` and the retired
        // `reviewer_read_only` switch too: a save that only changes one of
        // them is a real revision, not a no-op the editor silently drops.
        let dir = crate::test_support::TempDir::new();
        let path = crate::layout::workflow_file(dir.path());
        let graph = workflow(vec![step("analyze", StepKind::Harness, &[])]);
        graph.write(&path).expect("write");

        let mut env_changed = graph.clone();
        env_changed
            .env
            .insert("PATH".to_owned(), "/opt/toolchain/bin".to_owned());
        let saved = env_changed.save(&path).expect("env save");
        assert_eq!(saved.revision, graph.revision + 1);
        let on_disk = Workflow::read(&path).expect("read");
        assert_eq!(
            on_disk.env.get("PATH").map(String::as_str),
            Some("/opt/toolchain/bin")
        );

        let mut cmd_changed = saved.clone();
        cmd_changed.repo_map_cmd = Some("ctags -R".to_owned());
        let saved = cmd_changed.save(&path).expect("repo_map_cmd save");
        assert_eq!(saved.revision, graph.revision + 2);
        assert_eq!(
            Workflow::read(&path).expect("read").repo_map_cmd.as_deref(),
            Some("ctags -R")
        );

        let mut map_changed = saved.clone();
        map_changed.repo_map.enabled = Some(false);
        let saved = map_changed.save(&path).expect("repo_map save");
        assert_eq!(saved.revision, graph.revision + 3);
        assert_eq!(
            Workflow::read(&path).expect("read").repo_map.enabled,
            Some(false)
        );

        let mut reviewer_changed = saved.clone();
        reviewer_changed.reviewer_read_only = false;
        let saved = reviewer_changed.save(&path).expect("reviewer save");
        assert_eq!(saved.revision, graph.revision + 4);
        assert!(!Workflow::read(&path).expect("read").reviewer_read_only);
    }

    #[test]
    fn diagnostics_collect_every_validation_refusal_with_fixes() {
        let workflow = parse(
            r#"
schema = 3
name = "broken"
revision = 1
max_parallel = 0

[[step]]
id = "bad id"
kind = "gate"
command = ""
depends_on = ["missing"]

[[step]]
id = "bad id"
kind = "harness"
skill = "code"
"#,
        );
        // The engine's strict validation keeps stopping at the first refusal.
        assert!(workflow.validate().is_err());
        let findings = workflow.diagnostics();
        assert!(
            findings
                .first()
                .is_some_and(|finding| finding.severity == Severity::Error),
            "blocking findings sort first: {findings:?}"
        );
        let codes: BTreeSet<&str> = findings.iter().map(|finding| finding.code).collect();
        for expected in [
            "max-parallel-zero",
            "step-id-character",
            "unknown-dependency",
            "duplicate-step-id",
            "gate-no-command",
        ] {
            assert!(
                codes.contains(expected),
                "missing `{expected}` in {codes:?}"
            );
        }
        assert!(
            !codes.contains("workflow-invalid"),
            "the collected pass covers every validate refusal without the fallback: {findings:?}"
        );
        assert!(
            findings
                .iter()
                .filter(|finding| finding.severity == Severity::Error)
                .count()
                >= 5,
            "the collected pass reports several errors: {findings:?}"
        );
        assert!(
            findings
                .iter()
                .all(|finding| !finding.message.is_empty() && !finding.fix.is_empty()),
            "every finding has a reason and a concrete fix: {findings:?}"
        );
        assert_eq!(workflow.lint(), findings, "lint is the diagnostics alias");
    }

    #[test]
    fn lint_reports_placeholders_timeouts_collisions_and_non_ancestor_edges() {
        let workflow = parse(
            r#"
schema = 3
name = "linted"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
produces = "out.md"

[[step]]
id = "test"
kind = "gate"
command = "REPLACE: the repository's test command"
timeout_secs = 0
depends_on = ["code"]
produces = "out.md"

[[step]]
id = "lint"
kind = "gate"
command = "cargo test"
depends_on = ["test"]
produces = "run.md"

[[step]]
id = "other"
kind = "gate"
command = "cargo test"
depends_on = ["code"]

[[step.edges]]
to = "test"
when = "gate_failed"
"#,
        );
        // Reserved `produces` is refused by `validate` too (it would overwrite
        // `run.md`), while placeholders, timeout 0 and collisions stay lints
        // for `prepare`/`import_flow` to enforce.
        let error = workflow
            .validate()
            .expect_err("reserved produces is a validation refusal");
        assert!(error.to_string().contains("run.md"), "{error}");
        let findings = workflow.diagnostics();
        let codes: BTreeSet<&str> = findings.iter().map(|finding| finding.code).collect();
        for expected in [
            "replace-placeholder",
            "gate-timeout-zero",
            "produces-collision",
            "produces-reserved",
            "duplicate-gate-command",
            "edge-non-ancestor",
        ] {
            assert!(
                codes.contains(expected),
                "missing `{expected}` in {codes:?}"
            );
        }
        assert!(
            !codes.contains("workflow-invalid"),
            "the collected pass covers produces-reserved without the fallback: {findings:?}"
        );
        let duplicate = findings
            .iter()
            .find(|finding| finding.code == "duplicate-gate-command")
            .expect("duplicate command");
        assert_eq!(duplicate.severity, Severity::Warning);
        assert!(
            duplicate.message.contains("lint") && duplicate.message.contains("other"),
            "{}",
            duplicate.message
        );
        let edge = findings
            .iter()
            .find(|finding| finding.code == "edge-non-ancestor")
            .expect("non-ancestor edge");
        assert_eq!(edge.severity, Severity::Warning);
        assert!(
            edge.message.contains("other") && edge.message.contains("test"),
            "{}",
            edge.message
        );
    }

    #[test]
    fn validate_refuses_reserved_produces_and_task_marker_step_ids() {
        for produces in ["run.md", "./run.md", "workflow.toml", "./workflow.toml"] {
            let workflow = parse(&format!(
                "schema = 3\nname = \"reserved\"\nrevision = 1\n\n[[step]]\n\
                 id = \"report\"\nkind = \"harness\"\nskill = \"code\"\nproduces = \"{produces}\"\n"
            ));
            let error = workflow
                .validate()
                .expect_err("run.md and workflow.toml belong to the engine");
            assert!(error.to_string().contains("overwrite"), "{error}");
            let findings = workflow.diagnostics();
            assert!(
                findings.iter().any(|finding| {
                    finding.code == "produces-reserved"
                        && finding.severity == Severity::Error
                        && finding.message == workflow_error_reason(&error)
                }),
                "diagnostics reports produces-reserved with the same reason: {findings:?}"
            );
        }

        for id in ["code-task-01", "review-task-2", "a-task-b"] {
            let workflow = parse(&format!(
                "schema = 3\nname = \"ids\"\nrevision = 1\n\n[[step]]\n\
                 id = \"{id}\"\nkind = \"harness\"\nskill = \"code\"\n"
            ));
            let error = workflow
                .validate()
                .expect_err("`-task-` in a step id collides with per-task evidence names");
            assert!(error.to_string().contains("-task-"), "{error}");
            let findings = workflow.diagnostics();
            assert!(
                findings
                    .iter()
                    .any(|finding| { finding.code == "step-id-reserved" && finding.subject == id }),
                "step-id-reserved maps to the id field: {findings:?}"
            );
            assert!(
                !findings
                    .iter()
                    .any(|finding| finding.code == "workflow-invalid"),
                "no fallback diagnostic needed: {findings:?}"
            );
        }

        for id in ["code", "code-task", "code-tasks"] {
            let workflow = parse(&format!(
                "schema = 3\nname = \"ids-ok\"\nrevision = 1\n\n[[step]]\n\
                 id = \"{id}\"\nkind = \"harness\"\nskill = \"code\"\n"
            ));
            workflow.validate().expect("id without `-task-` is fine");
        }
    }

    #[test]
    fn lint_marks_steps_with_broken_dependencies_unreachable() {
        let workflow = parse(
            r#"
schema = 3
name = "looping"
revision = 1

[[step]]
id = "a"
kind = "gate"
command = "true"
depends_on = ["b"]

[[step]]
id = "b"
kind = "gate"
command = "false"
depends_on = ["a"]

[[step]]
id = "c"
kind = "gate"
command = "true"
depends_on = ["missing"]
"#,
        );
        assert!(workflow.validate().is_err());
        let findings = workflow.diagnostics();
        let unreachable: BTreeSet<&str> = findings
            .iter()
            .filter(|finding| finding.code == "step-unreachable")
            .map(|finding| finding.subject.as_str())
            .collect();
        assert!(
            unreachable.contains("a") && unreachable.contains("b") && unreachable.contains("c"),
            "a, b and c can never become ready: {findings:?}"
        );
        assert!(
            findings.iter().any(|finding| finding.code == "cycle"),
            "the collected pass also reports the cycle error: {findings:?}"
        );
    }

    #[test]
    fn lint_warns_about_a_per_task_gate_off_the_merge_path() {
        let workflow = parse(
            r#"
schema = 3
name = "off-path"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true

[[step]]
id = "test"
kind = "gate"
command = "true"
per_task = true
depends_on = ["code"]

[[step]]
id = "merge"
kind = "merge"
per_task = true
depends_on = ["code"]
"#,
        );
        workflow
            .validate()
            .expect("the graph is structurally valid");
        let findings = workflow.diagnostics();
        let finding = findings
            .iter()
            .find(|finding| finding.code == "gate-off-merge-path")
            .unwrap_or_else(|| panic!("expected a merge-path warning: {findings:?}"));
        assert_eq!(finding.severity, Severity::Warning);
        assert_eq!(finding.subject, "test");
    }

    #[test]
    fn question_shapes_default_to_approve_and_accept_every_declared_shape() {
        let workflow = parse(
            r#"
schema = 3
name = "questions"
revision = 1

[[step]]
id = "default-approve"
kind = "question"

[[step.edges]]
to = "explicit-approve"
when = "answer_no"
max = 2

[[step]]
id = "explicit-approve"
kind = "question"
ask = "approve"

[[step]]
id = "pick-one"
kind = "question"
ask = "select"
options = ["A", "B"]

[[step]]
id = "pick-many"
kind = "question"
ask = "multi"
options = ["A", "B", "C"]

[[step]]
id = "describe"
kind = "question"
ask = "text"
"#,
        );
        workflow
            .validate()
            .expect("the declared question shapes validate");
        assert_eq!(
            workflow.step("default-approve").unwrap().question_ask(),
            Some(QuestionAsk::Approve)
        );
        assert_eq!(
            workflow.step("pick-one").unwrap().question_ask(),
            Some(QuestionAsk::Select)
        );
        assert_eq!(
            workflow.step("pick-many").unwrap().question_ask(),
            Some(QuestionAsk::Multi)
        );
        assert_eq!(
            workflow.step("describe").unwrap().question_ask(),
            Some(QuestionAsk::Text)
        );
        // Default approve and explicit approve are the same shape, and the
        // answer_no edge is still legal on an approval question.
        assert_eq!(
            workflow.step("default-approve").unwrap().question_ask(),
            workflow.step("explicit-approve").unwrap().question_ask()
        );
        assert!(
            workflow
                .diagnostics()
                .iter()
                .all(|finding| finding.severity != Severity::Error),
            "a valid typed-question graph has no blocking finding"
        );
        // Serialization keeps the new fields only when declared.
        let text = toml::to_string_pretty(&workflow).expect("serializes");
        assert!(text.contains("ask = \"select\""), "{text}");
        assert!(
            text.contains("options = [\n    \"A\",\n    \"B\",\n]")
                || text.contains("options = [\"A\", \"B\"]"),
            "{text}"
        );
        let again = Workflow::parse(&text).expect("re-parses");
        assert_eq!(again, workflow);
    }

    #[test]
    fn question_shape_refusals_are_reported_with_fixes() {
        let workflow = parse(
            r#"
schema = 3
name = "bad-questions"
revision = 1

[[step]]
id = "not-a-question"
kind = "harness"
skill = "code"
ask = "approve"
options = ["A"]

[[step]]
id = "unknown-ask"
kind = "question"
ask = "choose"

[[step]]
id = "missing-options"
kind = "question"
ask = "select"

[[step]]
id = "empty-options"
kind = "question"
ask = "multi"
options = []

[[step]]
id = "approve-options"
kind = "question"
ask = "approve"
options = ["A"]

[[step]]
id = "text-options"
kind = "question"
ask = "text"
options = ["A"]

[[step]]
id = "too-many"
kind = "question"
ask = "select"
options = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15", "16", "17", "18", "19", "20", "21"]

[[step]]
id = "bad-entries"
kind = "question"
ask = "multi"
options = ["", " padded", "A, B", "dup", "dup"]

[[step]]
id = "too-long"
kind = "question"
ask = "select"
options = ["xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"]

[[step]]
id = "typed-edge"
kind = "question"
ask = "select"
options = ["A", "B"]

[[step.edges]]
to = "not-a-question"
when = "answer_no"
"#,
        );
        assert!(workflow.validate().is_err());
        let findings = workflow.diagnostics();
        let codes: BTreeSet<&str> = findings.iter().map(|finding| finding.code).collect();
        for expected in [
            "non-question-field",
            "question-ask-unknown",
            "question-options-missing",
            "question-options-empty",
            "question-options-not-allowed",
            "question-options-count",
            "question-options-empty-entry",
            "question-options-untrimmed",
            "question-options-character",
            "question-options-duplicate",
            "question-options-too-long",
            "edge-typed-answer",
        ] {
            assert!(
                codes.contains(expected),
                "missing `{expected}` in {} findings: {findings:?}",
                findings.len()
            );
        }
        assert!(
            findings.iter().all(|finding| {
                finding.severity == Severity::Error
                    && !finding.fix.trim().is_empty()
                    && !finding.message.trim().is_empty()
            }),
            "every question-shape finding is blocking with a reason and a fix: {findings:?}"
        );
        // Validation stops at the first finding and uses the same words the
        // collected pass shows.
        let refusal = workflow
            .validate()
            .expect_err("the invalid question shapes are refused");
        let reason = workflow_error_reason(&refusal);
        assert!(
            findings.iter().any(|finding| finding.message == reason),
            "validate's first refusal is one of the collected findings: {reason}"
        );
        // The edge typed as answer_no belongs to a typed question, not to the
        // non-question target.
        let typed_edge = findings
            .iter()
            .find(|finding| finding.code == "edge-typed-answer")
            .expect("typed answer edge");
        assert_eq!(typed_edge.subject, "typed-edge");
        assert!(
            typed_edge.message.contains("answer_no") && typed_edge.fix.contains("remove"),
            "{typed_edge:?}"
        );
    }

    #[test]
    fn typed_question_edges_are_refused_for_both_answer_triggers() {
        let workflow = parse(
            r#"
schema = 3
name = "typed-edges"
revision = 1

[[step]]
id = "pick"
kind = "question"
ask = "select"
options = ["A", "B"]

[[step.edges]]
to = "later"
when = "answer_yes"

[[step.edges]]
to = "later"
when = "answer_no"

[[step]]
id = "later"
kind = "question"
"#,
        );
        let findings = workflow.diagnostics();
        let edges: Vec<&Diagnostic> = findings
            .iter()
            .filter(|finding| finding.code == "edge-typed-answer")
            .collect();
        assert_eq!(edges.len(), 2, "{findings:?}");
        assert!(edges.iter().all(|finding| finding.subject == "pick"));
        assert!(workflow.validate().is_err());
    }

    #[test]
    fn disable_mcp_is_serialized_compactly_and_allowed_only_on_harness_steps() {
        let mut workflow = Workflow::parse(
            r#"
schema = 3
name = "mcpflow"
revision = 1

[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"

[[step]]
id = "gate"
kind = "gate"
command = "true"
"#,
        )
        .expect("base flow parses");
        assert!(!workflow.steps[0].disable_mcp);
        assert!(
            !workflow
                .to_toml()
                .expect("serializes")
                .contains("disable_mcp")
        );

        workflow.steps[0].disable_mcp = true;
        workflow.validate().expect("disable_mcp on a harness step");
        assert!(
            !workflow
                .diagnostics()
                .iter()
                .any(|d| d.code == "non-harness-disable-mcp")
        );

        let mut dsh_off = workflow.clone();
        dsh_off.steps[0].harness = Some("dsh".to_owned());
        let dsh_findings = dsh_off.diagnostics();
        assert!(
            dsh_findings.iter().any(|d| {
                d.code == "disable-mcp-unsupported-harness" && d.severity == Severity::Error
            }),
            "dsh cannot switch MCP off at runtime: {dsh_findings:?}"
        );
        assert!(
            crate::prepare::validate_runtime_readiness(&dsh_off, false).is_err(),
            "prepare readiness refuses dsh + disable_mcp before pinning"
        );
        assert!(
            crate::prepare::validate_runtime_readiness(&dsh_off, true).is_ok(),
            "an already pinned dsh + disable_mcp run stays buildable for abandon"
        );
        dsh_off.steps[0].harness = Some("opencode-v2".to_owned());
        assert!(
            !dsh_off
                .diagnostics()
                .iter()
                .any(|d| d.code == "disable-mcp-unsupported-harness"),
            "a harness with runtime MCP management is allowed"
        );
        assert!(crate::prepare::validate_runtime_readiness(&dsh_off, false).is_ok());
        let text = workflow.to_toml().expect("serializes");
        assert!(text.contains("disable_mcp = true"), "{text}");
        let round = Workflow::parse(&text).expect("re-parses");
        assert!(round.steps[0].disable_mcp && !round.steps[1].disable_mcp);

        let mut gate_off = workflow.clone();
        gate_off.steps[1].disable_mcp = true;
        let error = gate_off.validate().expect_err("gate refuses disable_mcp");
        assert!(error.to_string().contains("disable_mcp"), "{error}");
        assert!(
            gate_off
                .diagnostics()
                .iter()
                .any(|d| d.code == "non-harness-disable-mcp")
        );

        let mut summary_off = Workflow::parse(
            r#"
schema = 3
name = "sumflow"
revision = 1

[[step]]
id = "summary"
kind = "summary"
"#,
        )
        .expect("summary flow parses");
        summary_off.steps[0].disable_mcp = true;
        let error = summary_off
            .validate()
            .expect_err("summary refuses disable_mcp");
        assert!(error.to_string().contains("disable_mcp"), "{error}");
    }
}
