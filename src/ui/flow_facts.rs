//! The read-only vocabulary of a repository flow: flow facts, one step's
//! facts, and the Loops legend.
//!
//! Flow detail (`ui::flow_detail`) and the Flow compose example preview render
//! from this one module, so a label, a default or a loop line cannot drift
//! between them. Everything here is a pure function of the store's
//! [`FlowView`], the engine's [`Workflow`], [`Step`] and [`Edge`]: no
//! filesystem, git, run state or model opinion is read. `based_on` is not a
//! persisted flow-file fact in V1 and is never produced here.
//!
//! Two rules the read-only surfaces must not get wrong:
//!
//! - **Declared and resolved dependencies are different facts.** A step's
//!   `depends_on` is one of three states — omitted (every step above), `[]`
//!   (nothing) or a list — and [`Workflow::dependencies`] is the one resolver
//!   for what the run waits for. The inspector shows both, never a guess read
//!   from `step.depends_on` alone.
//! - **The Loops legend is every declared edge.** [`Workflow::edges`] is the
//!   whole set and the graph paints every edge as a loop, including one whose
//!   target is not an ancestor of its sender. An ancestor-filtered legend would
//!   disagree with the picture.

use std::ffi::OsStr;
use std::path::{Component, Path};

use warp_flow_core::graph::{
    DEFAULT_QUESTION_ASK, Edge, OnExhausted, Step, StepKind, Trigger, Workflow,
};
use warp_flow_core::layout;

use crate::store::FlowView;
use crate::ui::graph::kind_word;

/// The timeout the engine gives a gate step that declares none. Kept here as
/// the displayed default only: the engine's `Step::gate` remains the owner of
/// the real value.
const DEFAULT_GATE_TIMEOUT_SECS: u64 = 900;

/// One label/value row in the read-only presentation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fact {
    /// A stable key for the debug selector, unique within its surface.
    pub key: String,
    /// The visible label and the prefix of the accessible name.
    pub label: String,
    /// The value exactly as the presentation shows it.
    pub value: String,
    /// Whether the value is a name, command or path and draws in the code face.
    pub mono: bool,
}

impl Fact {
    /// A plain value row.
    pub fn new(key: impl Into<String>, label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            value: value.into(),
            mono: false,
        }
    }

    /// Draw the value in the code face.
    pub fn mono(mut self, mono: bool) -> Self {
        self.mono = mono;
        self
    }

    /// The accessible name: `Label: value`.
    pub fn accessible(&self) -> String {
        format!("{}: {}", self.label, self.value)
    }
}

/// One group of facts inside the step inspector.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactSection {
    /// A stable key for the section's debug selector.
    pub key: &'static str,
    /// The heading a person reads.
    pub title: &'static str,
    /// The rows in the order the inspector draws them.
    pub facts: Vec<Fact>,
}

/// One declared back-edge, with the effective budget and exhaustion policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EdgeFact {
    /// The step that declares and sends the edge.
    pub sender: String,
    /// The step the edge goes back to.
    pub to: String,
    /// What makes the edge fire.
    pub when: Trigger,
    /// The file's `max`, when it wrote one.
    pub max: Option<u32>,
    /// The file's `on_exhausted`, when it wrote one.
    pub on_exhausted: Option<OnExhausted>,
    /// The budget the engine uses: `max`, else the engine's own default
    /// (`DEFAULT_EDGE_MAX`, one).
    pub budget: u32,
    /// The policy the engine uses when the budget is spent: `on_exhausted`,
    /// else [`OnExhausted::Block`].
    pub exhausted: OnExhausted,
}

impl EdgeFact {
    fn of(sender: &Step, edge: &Edge) -> Self {
        Self {
            sender: sender.id.clone(),
            to: edge.to.clone(),
            when: edge.when,
            max: edge.max,
            on_exhausted: edge.on_exhausted,
            budget: edge.budget(),
            exhausted: edge.exhausted(),
        }
    }

    /// The trigger's file word, such as `answer_no`.
    pub fn when_word(&self) -> &'static str {
        self.when.as_str()
    }

    /// The effective budget, marking a value the file left to the default.
    pub fn budget_word(&self) -> String {
        if self.max.is_some() {
            self.budget.to_string()
        } else {
            format!("{} (default)", self.budget)
        }
    }

    /// The effective exhaustion policy, marking a default.
    pub fn exhausted_word(&self) -> String {
        let word = self.exhausted.as_str();
        if self.on_exhausted.is_some() {
            word.to_owned()
        } else {
            format!("{word} (default)")
        }
    }

    /// One Loops legend line: sender, target, trigger, budget and exhaustion.
    pub fn line(&self) -> String {
        format!(
            "{} → {} · when {} · max {} · on exhaustion {}",
            self.sender,
            self.to,
            self.when_word(),
            self.budget_word(),
            self.exhausted_word()
        )
    }
}

/// Every declared edge in the graph, in declaration order, with its sender.
///
/// [`Workflow::edges`] is the one source: this is not filtered by ancestors or
/// by which edges happen to be reachable from a selected step.
pub fn edge_facts(workflow: &Workflow) -> Vec<EdgeFact> {
    workflow
        .edges()
        .into_iter()
        .map(|(sender, edge)| EdgeFact::of(sender, edge))
        .collect()
}

/// The Loops legend: all declared edges, sender included, in declaration order.
pub fn loop_facts(workflow: &Workflow) -> Vec<EdgeFact> {
    edge_facts(workflow)
}

/// One step's complete read-only reading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepReading {
    /// The step the inspector is showing.
    pub id: String,
    /// The step's kind, for the header glyph and word.
    pub kind: StepKind,
    /// The grouped rows, in the order the inspector draws them.
    pub sections: Vec<FactSection>,
    /// The outgoing declared edges this step sends, in declaration order.
    pub edges: Vec<EdgeFact>,
}

impl StepReading {
    /// One row by its stable key, for a probe that checks a value.
    pub fn fact(&self, key: &str) -> Option<&Fact> {
        self.sections
            .iter()
            .flat_map(|section| section.facts.iter())
            .find(|fact| fact.key == key)
    }

    /// One section by its stable key.
    pub fn section(&self, key: &str) -> Option<&FactSection> {
        self.sections.iter().find(|section| section.key == key)
    }
}

/// A declared optional text field: empty or whitespace-only reads as unset,
/// the same rule the engine applies to `skill`, `harness`, `model` and
/// `effort`.
fn declared(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.trim().is_empty())
}

fn declared_fact(
    key: &'static str,
    label: &'static str,
    value: Option<&str>,
    fallback: &str,
) -> Fact {
    match declared(value) {
        Some(value) => Fact::new(key, label, value).mono(true),
        None => Fact::new(key, label, fallback),
    }
}

fn general_facts(step: &Step) -> Vec<Fact> {
    vec![
        Fact::new("id", "Id", step.id.clone()).mono(true),
        Fact::new("kind", "Kind", kind_word(step.kind)),
        Fact::new(
            "enabled",
            "Enabled",
            if step.enabled { "enabled" } else { "disabled" },
        ),
        Fact::new(
            "per_task",
            "Per task",
            if step.per_task { "yes" } else { "no" },
        ),
        declared_fact("produces", "Produces", step.produces.as_deref(), "not set"),
    ]
}

fn harness_facts(step: &Step) -> Vec<Fact> {
    let mut facts = vec![
        declared_fact("skill", "Skill", step.skill.as_deref(), "not set"),
        declared_fact("harness", "Harness", step.harness.as_deref(), "not set"),
        declared_fact("agent", "Agent", step.agent.as_deref(), "not set"),
        declared_fact("model", "Model", step.model.as_deref(), "not set"),
        declared_fact("effort", "Effort", step.effort.as_deref(), "not set"),
    ];
    if step.disable_mcp {
        facts.push(Fact::new("disable_mcp", "Disable MCP", "yes"));
    }
    facts
}

fn gate_facts(step: &Step) -> Vec<Fact> {
    let timeout = match step.timeout_secs {
        Some(secs) => format!("{secs}s"),
        None => format!("{DEFAULT_GATE_TIMEOUT_SECS}s (default)"),
    };
    let mut facts = vec![declared_fact(
        "command",
        "Command",
        step.command.as_deref(),
        "not set",
    )];
    if declared(step.command_windows.as_deref()).is_some() {
        facts.push(declared_fact(
            "command_windows",
            "Windows command",
            step.command_windows.as_deref(),
            "not set",
        ));
    }
    facts.push(declared_fact(
        "cwd",
        "Folder",
        step.cwd.as_deref(),
        "the tree root",
    ));
    facts.push(Fact::new("timeout", "Timeout", timeout));
    facts
}

fn question_facts(step: &Step) -> Vec<Fact> {
    let mut facts = vec![Fact::new(
        "ask",
        "Ask",
        step.ask.as_deref().unwrap_or(DEFAULT_QUESTION_ASK),
    )];
    if let Some(options) = step.options.as_ref().filter(|options| !options.is_empty()) {
        facts.push(Fact::new("options", "Options", options.join(", ")).mono(true));
    }
    facts
}

fn merge_facts(step: &Step) -> Vec<Fact> {
    vec![
        declared_fact(
            "on_conflict",
            "On conflict",
            step.on_conflict.as_deref(),
            "not set",
        ),
        declared_fact(
            "on_gate_failed",
            "On gate failure",
            step.on_gate_failed.as_deref(),
            "not set",
        ),
        match declared(step.mode.as_deref()) {
            Some(mode) => Fact::new("mode", "Mode", mode),
            None => Fact::new("mode", "Mode", "local (default)"),
        },
        Fact::new("push", "Push", if step.push { "yes" } else { "no" }),
    ]
}

fn dependency_facts(workflow: &Workflow, step: &Step) -> Vec<Fact> {
    let declared = match &step.depends_on {
        None => "all above (default)".to_owned(),
        Some(named) if named.is_empty() => "nothing".to_owned(),
        Some(named) => named.join(", "),
    };
    let declared = Fact::new("depends-declared", "Declared", declared).mono(
        step.depends_on
            .as_ref()
            .is_some_and(|named| !named.is_empty()),
    );

    // `Workflow::dependencies` is the resolver, not `step.depends_on` and not
    // `Workflow::resolve`: the inspector reports what the file's dependency
    // edge set is, while a run's own wait list goes through the engine.
    let resolved = workflow.dependencies(step);
    let resolved = if resolved.is_empty() {
        Fact::new("depends-resolved", "Resolved", "nothing")
    } else {
        Fact::new("depends-resolved", "Resolved", resolved.join(", ")).mono(true)
    };
    vec![declared, resolved]
}

fn edge_section_facts(edges: &[EdgeFact]) -> Vec<Fact> {
    if edges.is_empty() {
        return vec![Fact::new("edges", "Sends", "no loops")];
    }
    let mut facts = vec![Fact::new(
        "edges",
        "Sends",
        crate::ui::plural(edges.len(), "loop"),
    )];
    for (index, edge) in edges.iter().enumerate() {
        let number = index + 1;
        facts.push(
            Fact::new(
                format!("edge-{index}-to"),
                format!("Loop {number} target"),
                edge.to.clone(),
            )
            .mono(true),
        );
        facts.push(
            Fact::new(
                format!("edge-{index}-when"),
                format!("Loop {number} trigger"),
                edge.when_word(),
            )
            .mono(true),
        );
        facts.push(Fact::new(
            format!("edge-{index}-budget"),
            format!("Loop {number} budget"),
            edge.budget_word(),
        ));
        facts.push(Fact::new(
            format!("edge-{index}-exhausted"),
            format!("Loop {number} on exhaustion"),
            edge.exhausted_word(),
        ));
    }
    facts
}

/// Every read-only fact of one step, grouped by what it describes.
///
/// Sections that cannot apply to the step's kind are omitted, except the
/// dependency and outgoing-edge groups, which every step has: a step with no
/// loops says so rather than leaving a reader to wonder.
pub fn step_reading(workflow: &Workflow, step: &Step) -> StepReading {
    let outgoing: Vec<EdgeFact> = edge_facts(workflow)
        .into_iter()
        .filter(|edge| edge.sender == step.id)
        .collect();

    let mut sections = vec![FactSection {
        key: "step",
        title: "Step",
        facts: general_facts(step),
    }];
    match step.kind {
        StepKind::Harness => sections.push(FactSection {
            key: "harness",
            title: "Harness",
            facts: harness_facts(step),
        }),
        StepKind::Gate => sections.push(FactSection {
            key: "gate",
            title: "Gate",
            facts: gate_facts(step),
        }),
        StepKind::Merge => sections.push(FactSection {
            key: "merge",
            title: "Merge",
            facts: merge_facts(step),
        }),
        StepKind::Question => sections.push(FactSection {
            key: "question",
            title: "Question",
            facts: question_facts(step),
        }),
        StepKind::Summary | StepKind::Cleanup => {}
    }
    sections.push(FactSection {
        key: "dependencies",
        title: "Dependencies",
        facts: dependency_facts(workflow, step),
    });
    sections.push(FactSection {
        key: "edges",
        title: "Loops this step sends",
        facts: edge_section_facts(&outgoing),
    });

    StepReading {
        id: step.id.clone(),
        kind: step.kind,
        sections,
        edges: outgoing,
    }
}

/// The steps/gates counts of `flow`: the parsed graph's real counts when the
/// flow is valid, else the store summary. Shared by the header's one meta line
/// and the inspector's `Size` fact, so the two cannot disagree.
pub fn flow_size(flow: &FlowView) -> String {
    let (steps, gates) = flow_counts(flow);
    format!(
        "{} · {}",
        crate::ui::plural(steps, "step"),
        crate::ui::plural(gates, "gate")
    )
}

fn flow_counts(flow: &FlowView) -> (usize, usize) {
    match flow.graph.as_ref() {
        Some(graph) => (
            graph.steps.len(),
            graph
                .steps
                .iter()
                .filter(|step| step.kind == StepKind::Gate)
                .count(),
        ),
        None => (flow.steps, flow.gates),
    }
}

/// The flow facts a person sees in the inspector, below the step's own facts:
/// identity, repository, the relative file, revision and size (steps/gates).
/// `based_on` is deliberately absent — it is transient compose state, never a
/// fact of the flow file.
pub fn flow_facts(repo_name: &str, flow: &FlowView) -> Vec<Fact> {
    let name = flow
        .id
        .clone()
        .or_else(|| flow.graph.as_ref().map(|graph| graph.name.clone()))
        .unwrap_or_else(|| flow.label());
    let revision = flow
        .revision
        .map(|revision| revision.to_string())
        .unwrap_or_else(|| "not recorded".to_owned());
    vec![
        Fact::new("flow", "Flow", name).mono(true),
        Fact::new("repo", "Repository", repo_name),
        Fact::new("path", "File", relative_flow_path(&flow.path)).mono(true),
        Fact::new("revision", "Revision", revision),
        Fact::new("size", "Size", flow_size(flow)),
    ]
}

/// A flow file's path relative to the repository, for display only:
/// `.flow/workflow.toml` or `.flow/<id>.toml`.
///
/// The engine owns flow paths; this never builds one for I/O. It only strips
/// the repository prefix from the path the store already handed over, from the
/// last `.flow` component down. A path outside a `.flow` folder falls back to
/// its file name rather than inventing a folder.
pub fn relative_flow_path(path: &Path) -> String {
    let names: Vec<_> = path
        .components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .collect();
    let folder = OsStr::new(layout::DIR);
    if let Some(start) = names.iter().rposition(|name| *name == folder)
        && names.len() > start + 1
    {
        return names[start..]
            .iter()
            .map(|name| name.to_string_lossy().into_owned())
            .collect::<Vec<String>>()
            .join("/");
    }
    layout::file_name(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn question_reading_names_ask_and_options() {
        let mut workflow = Workflow {
            schema: 3,
            name: "q".to_owned(),
            revision: 1,
            max_parallel: 1,
            steps: vec![Step {
                id: "choose".to_owned(),
                kind: StepKind::Question,
                enabled: true,
                skill: None,
                harness: None,
                model: None,
                effort: None,
                agent: None,
                disable_mcp: false,
                command: None,
                command_windows: None,
                cwd: None,
                timeout_secs: None,
                depends_on: None,
                produces: None,
                edges: Vec::new(),
                per_task: false,
                ask: Some("select".to_owned()),
                options: Some(vec!["a".to_owned(), "b".to_owned()]),
                mode: None,
                push: false,
                on_conflict: None,
                on_gate_failed: None,
            }],
            repo_map_cmd: None,
            repo_map: Default::default(),
            env: Default::default(),
            reviewer_read_only: false,
        };
        let reading = step_reading(&workflow, &workflow.steps[0]);
        assert_eq!(
            reading.fact("ask").map(|f| f.value.as_str()),
            Some("select")
        );
        assert_eq!(
            reading.fact("options").map(|f| f.value.as_str()),
            Some("a, b")
        );

        workflow.steps[0].ask = None;
        workflow.steps[0].options = None;
        let reading = step_reading(&workflow, &workflow.steps[0]);
        assert_eq!(
            reading.fact("ask").map(|f| f.value.as_str()),
            Some("approve")
        );
        assert!(reading.fact("options").is_none());
    }

    #[test]
    fn mcp_and_windows_command_facts_appear_only_when_declared() {
        let step = Step {
            id: "s".to_owned(),
            kind: StepKind::Harness,
            enabled: true,
            skill: Some("code".to_owned()),
            harness: None,
            model: None,
            effort: None,
            agent: None,
            disable_mcp: false,
            command: Some("cargo test".to_owned()),
            command_windows: None,
            cwd: None,
            timeout_secs: None,
            depends_on: None,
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
        assert!(harness_facts(&step).iter().all(|f| f.key != "disable_mcp"));
        let mut step = step;
        step.disable_mcp = true;
        assert!(harness_facts(&step).iter().any(|f| f.key == "disable_mcp"));
        assert!(gate_facts(&step).iter().all(|f| f.key != "command_windows"));
        step.command_windows = Some("cargo test --release".to_owned());
        assert!(gate_facts(&step).iter().any(|f| f.key == "command_windows"));
    }
}
