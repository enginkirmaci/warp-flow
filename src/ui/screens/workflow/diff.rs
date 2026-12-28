//! What changed between two workflow revisions, split by consequence.
//!
//! A revision diff and the pinned-run banner both answer the same question:
//! what would run differently? The task's own list is the execution side —
//! harness, model, effort, commands, dependencies, edges, budgets and merge
//! roles — plus every other field the scheduler or a step reads (kind, enabled,
//! skill, agent, produces, cadence, parallelism, environment, repo map and the
//! order steps are declared in). A difference no step reads is metadata only:
//! the revision number itself, the schema, the embedded flow name and the
//! retired reviewer switch. The split is kept in one place so the banner, the
//! revision card and their probes all read the same vocabulary.

use std::collections::BTreeSet;

use warp_flow_core::graph::{DEFAULT_QUESTION_ASK, Edge, Step, StepKind, Workflow};
use warp_flow_core::repo_map::RepoMapMode;

/// A difference between two graphs, with execution-affecting fields kept apart
/// from metadata-only ones.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct WorkflowDiff {
    /// Lines that change what a run executes or how it schedules its steps.
    pub execution: Vec<String>,
    /// Lines that only rename or number the document.
    pub metadata: Vec<String>,
}

impl WorkflowDiff {
    /// Whether the two graphs are the same in every field.
    pub fn is_empty(&self) -> bool {
        self.execution.is_empty() && self.metadata.is_empty()
    }

    /// Whether something that changes execution differs.
    pub fn affects_execution(&self) -> bool {
        !self.execution.is_empty()
    }
}

/// Compare two graphs field by field.
pub(crate) fn diff_workflows(before: &Workflow, after: &Workflow) -> WorkflowDiff {
    let mut diff = WorkflowDiff::default();

    // Document metadata: the revision a run pins, the schema, the name the
    // file carries, and the retired reviewer switch no step reads.
    if before.schema != after.schema {
        diff.metadata
            .push(format!("schema: {} → {}", before.schema, after.schema));
    }
    if before.revision != after.revision {
        diff.metadata.push(format!(
            "revision: {} → {}",
            before.revision, after.revision
        ));
    }
    if before.name != after.name {
        diff.metadata
            .push(format!("name: `{}` → `{}`", before.name, after.name));
    }
    if before.reviewer_read_only != after.reviewer_read_only {
        diff.metadata.push(format!(
            "reviewer_read_only (retired): {} → {}",
            before.reviewer_read_only, after.reviewer_read_only
        ));
    }

    // Graph-level execution settings.
    if before.max_parallel != after.max_parallel {
        diff.execution.push(format!(
            "max_parallel: {} → {}",
            before.max_parallel, after.max_parallel
        ));
    }
    if before.repo_map_cmd != after.repo_map_cmd {
        diff.execution.push(format!(
            "repo_map_cmd: {} → {}",
            opt_text(before.repo_map_cmd.as_deref()),
            opt_text(after.repo_map_cmd.as_deref())
        ));
    }
    for (field, left, right) in [
        (
            "enabled",
            option_text(before.repo_map.enabled.map(|enabled| enabled.to_string())),
            option_text(after.repo_map.enabled.map(|enabled| enabled.to_string())),
        ),
        (
            "mode",
            option_text(before.repo_map.mode.map(|mode| mode_word(mode).to_owned())),
            option_text(after.repo_map.mode.map(|mode| mode_word(mode).to_owned())),
        ),
        (
            "command",
            opt_text(before.repo_map.command.as_deref()),
            opt_text(after.repo_map.command.as_deref()),
        ),
        (
            "max_bytes",
            option_text(before.repo_map.max_bytes.map(|value| value.to_string())),
            option_text(after.repo_map.max_bytes.map(|value| value.to_string())),
        ),
        (
            "timeout_secs",
            option_text(before.repo_map.timeout_secs.map(|value| value.to_string())),
            option_text(after.repo_map.timeout_secs.map(|value| value.to_string())),
        ),
    ] {
        if left != right {
            diff.execution
                .push(format!("repo_map.{field}: {left} → {right}"));
        }
    }
    for key in before
        .env
        .keys()
        .chain(after.env.keys())
        .collect::<BTreeSet<_>>()
    {
        let left = before.env.get(key);
        let right = after.env.get(key);
        if left != right {
            diff.execution.push(format!(
                "env.{key}: {} → {}",
                opt_text(left.map(String::as_str)),
                opt_text(right.map(String::as_str))
            ));
        }
    }

    // Step list: membership and order first, then the fields of every step
    // both graphs carry with the same id.
    let before_ids: Vec<&str> = before.steps.iter().map(|step| step.id.as_str()).collect();
    let after_ids: Vec<&str> = after.steps.iter().map(|step| step.id.as_str()).collect();
    let before_set: BTreeSet<&str> = before_ids.iter().copied().collect();
    let after_set: BTreeSet<&str> = after_ids.iter().copied().collect();
    for id in &after_set {
        if !before_set.contains(id) {
            diff.execution.push(format!("step `{id}` added"));
        }
    }
    for id in &before_set {
        if !after_set.contains(id) {
            diff.execution.push(format!("step `{id}` removed"));
        }
    }
    if before_ids != after_ids && before_set == after_set {
        diff.execution.push(format!(
            "step order: {} → {}",
            list_text(&before_ids),
            list_text(&after_ids)
        ));
    }
    for before_step in &before.steps {
        let Some(after_step) = after
            .steps
            .iter()
            .find(|candidate| candidate.id == before_step.id)
        else {
            continue;
        };
        diff_step(&mut diff.execution, before_step, after_step);
    }

    diff
}

/// One step's fields, for a step both revisions declare under the same id.
fn diff_step(out: &mut Vec<String>, before: &Step, after: &Step) {
    let id = after.id.as_str();
    let mut field = |name: &str, left: String, right: String| {
        if left != right {
            out.push(format!("step `{id}` · `{name}`: {left} → {right}"));
        }
    };
    field(
        "kind",
        kind_word(before.kind).to_owned(),
        kind_word(after.kind).to_owned(),
    );
    field(
        "enabled",
        before.enabled.to_string(),
        after.enabled.to_string(),
    );
    field(
        "skill",
        opt_text(before.skill.as_deref()),
        opt_text(after.skill.as_deref()),
    );
    field(
        "harness",
        opt_text(before.harness.as_deref()),
        opt_text(after.harness.as_deref()),
    );
    field(
        "agent",
        opt_text(before.agent.as_deref()),
        opt_text(after.agent.as_deref()),
    );
    field(
        "model",
        opt_text(before.model.as_deref()),
        opt_text(after.model.as_deref()),
    );
    field(
        "effort",
        opt_text(before.effort.as_deref()),
        opt_text(after.effort.as_deref()),
    );
    field(
        "command",
        opt_text(before.command.as_deref()),
        opt_text(after.command.as_deref()),
    );
    field(
        "command_windows",
        opt_text(before.command_windows.as_deref()),
        opt_text(after.command_windows.as_deref()),
    );
    field(
        "cwd",
        opt_text(before.cwd.as_deref()),
        opt_text(after.cwd.as_deref()),
    );
    field(
        "timeout_secs",
        option_text(before.timeout_secs.map(|secs| secs.to_string())),
        option_text(after.timeout_secs.map(|secs| secs.to_string())),
    );
    field(
        "depends_on",
        depends_text(&before.depends_on),
        depends_text(&after.depends_on),
    );
    field(
        "produces",
        opt_text(before.produces.as_deref()),
        opt_text(after.produces.as_deref()),
    );
    // A question's shape and options decide what the card asks and which
    // answers the engine accepts, so they are execution-affecting. An omitted
    // `ask` is the default `approve`; writing it explicitly changes nothing.
    field("ask", ask_text(before), ask_text(after));
    field(
        "options",
        options_text(&before.options),
        options_text(&after.options),
    );
    field("edges", edges_text(&before.edges), edges_text(&after.edges));
    field(
        "per_task",
        before.per_task.to_string(),
        after.per_task.to_string(),
    );
    // An omitted merge mode means `local`, so writing the default explicitly
    // is not an execution change (ADR-0035).
    let mode_text = |step: &Step| {
        if step.kind == StepKind::Merge {
            format!("`{}`", step.merge_mode())
        } else {
            opt_text(step.mode.as_deref())
        }
    };
    field("mode", mode_text(before), mode_text(after));
    field("push", before.push.to_string(), after.push.to_string());
    field(
        "disable_mcp",
        before.disable_mcp.to_string(),
        after.disable_mcp.to_string(),
    );
    field(
        "on_conflict",
        opt_text(before.on_conflict.as_deref()),
        opt_text(after.on_conflict.as_deref()),
    );
    field(
        "on_gate_failed",
        opt_text(before.on_gate_failed.as_deref()),
        opt_text(after.on_gate_failed.as_deref()),
    );
}

fn kind_word(kind: StepKind) -> &'static str {
    match kind {
        StepKind::Harness => "harness",
        StepKind::Gate => "gate",
        StepKind::Question => "question",
        StepKind::Merge => "merge",
        StepKind::Summary => "summary",
        StepKind::Cleanup => "cleanup",
    }
}

fn mode_word(mode: RepoMapMode) -> &'static str {
    match mode {
        RepoMapMode::Auto => "auto",
        RepoMapMode::Command => "command",
        RepoMapMode::Ctags => "ctags",
        RepoMapMode::Manifest => "manifest",
        RepoMapMode::Off => "off",
    }
}

fn opt_text(value: Option<&str>) -> String {
    match value.filter(|value| !value.is_empty()) {
        Some(value) => format!("`{value}`"),
        None => "unset".to_owned(),
    }
}

fn ask_text(step: &Step) -> String {
    format!("`{}`", step.ask.as_deref().unwrap_or(DEFAULT_QUESTION_ASK))
}

fn options_text(options: &Option<Vec<String>>) -> String {
    match options {
        None => "unset".to_owned(),
        Some(options) => format!("[{}]", list_text(options)),
    }
}

fn option_text(value: Option<String>) -> String {
    match value {
        Some(value) => value,
        None => "unset".to_owned(),
    }
}

fn depends_text(value: &Option<Vec<String>>) -> String {
    match value {
        None => "omitted (all above)".to_owned(),
        Some(named) if named.is_empty() => "[] (root)".to_owned(),
        Some(named) => format!("[{}]", list_text(named)),
    }
}

fn edges_text(edges: &[Edge]) -> String {
    if edges.is_empty() {
        return "none".to_owned();
    }
    edges
        .iter()
        .map(|edge| {
            format!(
                "to `{}` when `{}` max {} on_exhausted {}",
                edge.to,
                edge.when.as_str(),
                edge.budget(),
                edge.exhausted().as_str()
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn list_text(items: &[impl AsRef<str>]) -> String {
    items
        .iter()
        .map(|item| format!("`{}`", item.as_ref()))
        .collect::<Vec<_>>()
        .join(", ")
}
