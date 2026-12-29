//! The editor's live findings: the engine's collected diagnostics, dressed
//! with the step and field each one is about and a fix hint a person can act on.
//!
//! The engine owns the rules (`Workflow::diagnostics`), so the editor never
//! duplicates a validation check. This module only maps a finding's subject and
//! code to the form field it lives in, and flattens the result into one shape
//! the inspector, the Save guard and the probes all read.

use warp_flow_core::graph::{Diagnostic, Workflow};
use warp_flow_core::isolation::{OutsideReason, Policy, PolicyDelta, policy_delta};

/// One finding as the editor shows it: where it lives and what to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Issue {
    /// The offending step, when the finding is about one step.
    pub step: Option<String>,
    /// The form field or graph setting the finding lives in, when it names one.
    pub field: Option<&'static str>,
    /// The engine's stable finding code.
    pub code: &'static str,
    /// Whether this finding blocks Save (the engine marks it an error).
    pub blocking: bool,
    /// What is wrong, in the engine's own words.
    pub message: String,
    /// What to do about it.
    pub hint: String,
}

impl Issue {
    /// The location a person reads: `step `code` · `command`` or `repo_map`.
    pub fn location(&self) -> String {
        match (&self.step, self.field) {
            (Some(step), Some(field)) => format!("step `{step}` · `{field}`"),
            (Some(step), None) => format!("step `{step}`"),
            (None, Some(field)) => format!("`{field}`"),
            (None, None) => "flow".to_owned(),
        }
    }

    /// One line for the error band: location, reason and the concrete fix.
    pub fn line(&self) -> String {
        let weight = if self.blocking { "" } else { "warning: " };
        format!(
            "{weight}{}: {} — fix: {}",
            self.location(),
            self.message,
            self.hint
        )
    }
}

/// Every finding for `graph`, with the flow's committed policy when it has one.
///
/// Blocking findings sort before warnings, as the engine returns them. The
/// policy is checked separately because it lives in another file: a policy that
/// disagrees with the graph's steps is a blocking finding of the same weight as
/// the engine's own.
pub(crate) fn issues(graph: &Workflow, policy: Option<&Policy>) -> Vec<Issue> {
    issues_with_policy(graph, policy, false)
}

/// Every finding for `graph`, with the flow's committed policy when it has
/// one, and whether the person explicitly chose to sync that policy to the
/// current graph.
///
/// A policy whose `steps` and assignments still disagree with the edited graph
/// is a blocking finding before Save, naming each step and what the explicit
/// **Update policy to match flow** resolution does. Once that explicit choice
/// is active the delta findings clear; any remaining policy error is still
/// reported.
pub(crate) fn issues_with_policy(
    graph: &Workflow,
    policy: Option<&Policy>,
    resolved: bool,
) -> Vec<Issue> {
    let mut out: Vec<Issue> = graph
        .diagnostics()
        .into_iter()
        .map(from_diagnostic)
        .collect();
    if let Some(policy) = policy {
        let delta = policy_delta(policy, graph);
        if !resolved && !delta.is_empty() {
            out.extend(delta_issues(graph, policy, &delta));
        } else if let Err(error) = policy.validate(graph, &graph.name) {
            out.push(Issue {
                step: None,
                field: Some("policy"),
                code: "policy-mismatch",
                blocking: true,
                message: format!("the flow and its agent policy disagree: {error}"),
                hint: "update the flow's agent isolation (Edit with Agent, click Update policy \
                       to match flow, or remove and add isolation) so its steps and skills match \
                       the graph"
                    .to_owned(),
            });
        }
    }
    out.sort_by_key(|issue| !issue.blocking);
    out
}

/// Blocking findings for a policy delta: each step says whether it joins or
/// leaves the flow agent, and a manual other agent is explained before Save.
fn delta_issues(graph: &Workflow, policy: &Policy, delta: &PolicyDelta) -> Vec<Issue> {
    let agent = &policy.agent;
    let mut issues = Vec::new();
    let mut manual: Vec<&str> = Vec::new();
    for entry in &delta.outside {
        if let OutsideReason::ManualAgent(other) = &entry.reason {
            manual.push(entry.step.as_str());
            let in_policy = delta.remove.iter().any(|id| id == &entry.step);
            let message = if in_policy {
                format!(
                    "step `{}` names agent `{other}`, not this flow's agent `{agent}`; it would \
                     run outside the flow's isolation and the policy still assigns it to `{agent}`",
                    entry.step
                )
            } else {
                format!(
                    "step `{}` names agent `{other}` manually and would run outside this flow's \
                     agent `{agent}`",
                    entry.step
                )
            };
            issues.push(Issue {
                step: Some(entry.step.clone()),
                field: Some("agent"),
                code: "policy-manual-agent",
                blocking: true,
                message,
                hint: if in_policy {
                    format!(
                        "pick `{agent}` for the step, or click Update policy to match flow to \
                         remove it from `{agent}` and keep `{other}` outside the flow agent, or \
                         use Remove isolation"
                    )
                } else {
                    format!(
                        "pick `{agent}` for the step, or click Update policy to match flow to \
                         acknowledge keeping `{other}` outside the flow agent, or use Remove \
                         isolation"
                    )
                },
            });
        }
    }
    for id in &delta.add {
        let names_flow_agent =
            graph.step(id).and_then(|step| step.agent.as_deref()) == Some(agent.as_str());
        let message = if names_flow_agent {
            format!(
                "the flow and its agent policy disagree: step `{id}` names the flow's agent \
                 `{agent}`, but the policy does not assign it; it would not run in the flow's \
                 isolation"
            )
        } else {
            format!(
                "the flow and its agent policy disagree: step `{id}` is not assigned to the \
                 flow's agent `{agent}`; it would run on the harness's default agent"
            )
        };
        issues.push(Issue {
            step: Some(id.clone()),
            field: Some("policy"),
            code: "policy-delta",
            blocking: true,
            message,
            hint: "click Update policy to match flow in Agent isolation to join this step to \
                   the flow agent, or give the step another manual agent"
                .to_owned(),
        });
    }
    for id in &delta.remove {
        if manual.contains(&id.as_str()) {
            // The manual-agent finding above already names the conflict and
            // says the sync removes the step from the policy.
            continue;
        }
        let why = match graph.steps.iter().find(|step| step.id == *id) {
            None => format!("the flow no longer has step `{id}`"),
            Some(step) if step.kind != warp_flow_core::graph::StepKind::Harness => {
                format!("step `{id}` is no longer a harness step")
            }
            Some(_) => format!("step `{id}` does not name the flow's agent `{agent}`"),
        };
        issues.push(Issue {
            step: Some(id.clone()),
            field: Some("policy"),
            code: "policy-delta",
            blocking: true,
            message: format!(
                "the flow and its agent policy disagree: the policy assigns step `{id}` to \
                 `{agent}`, but {why}; update or remove the policy before saving"
            ),
            hint: "click Update policy to match flow in Agent isolation to remove this step \
                   from the policy, or restore the step"
                .to_owned(),
        });
    }
    for entry in &delta.outside {
        if !matches!(entry.reason, OutsideReason::Unassigned) {
            continue;
        }
        // An unassigned step the policy does not list is already reported by
        // the `add` finding above; an unassigned policy step is not in `add`.
        if delta.add.iter().any(|id| id == &entry.step) {
            continue;
        }
        issues.push(Issue {
            step: Some(entry.step.clone()),
            field: Some("policy"),
            code: "policy-delta",
            blocking: true,
            message: format!(
                "the flow and its agent policy disagree: the policy assigns step `{}` to \
                 `{agent}`, but the step names no agent; it would run on the harness's default \
                 agent",
                entry.step
            ),
            hint: "click Update policy to match flow in Agent isolation to assign this step \
                   back to the flow agent, or give the step another manual agent"
                .to_owned(),
        });
    }
    issues
}

/// The blocking findings alone, in the order the error band lists them.
pub(crate) fn blockers(issues: &[Issue]) -> Vec<&Issue> {
    issues.iter().filter(|issue| issue.blocking).collect()
}

/// The findings about one step, for the inspector's step-level callout.
pub(crate) fn for_step<'a>(issues: &'a [Issue], step: &str) -> Vec<&'a Issue> {
    issues
        .iter()
        .filter(|issue| issue.step.as_deref() == Some(step))
        .collect()
}

fn from_diagnostic(finding: Diagnostic) -> Issue {
    let field = field_of(&finding);
    let step = step_of(&finding);
    Issue {
        step,
        field,
        code: finding.code,
        blocking: finding.severity.is_blocking(),
        message: finding.message,
        hint: finding.fix,
    }
}

/// Findings whose subject is the graph itself, not one step.
fn graph_wide(code: &str) -> bool {
    matches!(
        code,
        "workflow-invalid"
            | "schema-unsupported"
            | "empty-graph"
            | "repo-map-invalid"
            | "max-parallel-zero"
            | "env-key-invalid"
            | "env-value-nul"
            | "cycle"
            | "produces-collision"
    )
}

fn step_of(finding: &Diagnostic) -> Option<String> {
    if graph_wide(finding.code) || finding.subject.trim().is_empty() {
        None
    } else {
        Some(finding.subject.clone())
    }
}

/// The form field or graph setting a finding lives in.
fn field_of(finding: &Diagnostic) -> Option<&'static str> {
    let message = finding.message.as_str();
    let field = match finding.code {
        "schema-unsupported" => "schema",
        "empty-graph" => "steps",
        "workflow-invalid" => "",
        "repo-map-invalid" => "repo_map",
        "max-parallel-zero" => "max_parallel",
        "env-key-invalid" | "env-value-nul" => "env",
        "step-id-empty" | "step-id-character" | "step-id-reserved" | "step-id-equals"
        | "duplicate-step-id" => "id",
        "produces-path-invalid"
        | "summary-produces-invalid"
        | "produces-reserved"
        | "produces-collision" => "produces",
        "cleanup-per-task" | "summary-per-task" => "per_task",
        "cleanup-carries-field" | "summary-carries-field" => {
            carried_field(message).unwrap_or("kind")
        }
        "non-gate-field" => non_gate_field(message),
        "non-question-field" => {
            if message.contains("`options`") {
                "options"
            } else {
                "ask"
            }
        }
        "gate-cwd-invalid" => "cwd",
        // The core message lists every non-harness field together ("names a
        // harness, model, effort or agent"), so guessing from substrings always
        // labels `agent`. Leave the field unset; the message names the fields.
        "non-harness-field" => "",
        "agent-name-invalid" => "agent",
        "merge-not-per-task" => "per_task",
        "merge-carries-skill" | "non-harness-skill" | "harness-no-skill" => "skill",
        "non-harness-disable-mcp" | "disable-mcp-unsupported-harness" => "disable_mcp",
        "merge-mode-unknown" | "merge-mode-push-conflict" | "non-merge-policy" => "mode",
        "unknown-dependency" | "self-dependency" | "cycle" => "depends_on",
        "edge-self"
        | "edge-unknown-target"
        | "edge-merge"
        | "edge-cleanup"
        | "edge-budget-zero"
        | "edge-trigger-mismatch"
        | "edge-typed-answer"
        | "edge-verdict-no-artifact"
        | "edge-duplicate"
        | "edge-duplicate-trigger"
        | "edge-non-ancestor"
        | "edge-target-disabled" => "edges",
        "gate-no-command"
        | "gate-blank-windows-command"
        | "replace-placeholder"
        | "duplicate-gate-command" => {
            if message.contains("command_windows") {
                "command_windows"
            } else {
                "command"
            }
        }
        "gate-timeout-zero" => "timeout_secs",
        "question-ask-unknown" => "ask",
        "question-options-missing"
        | "question-options-empty"
        | "question-options-not-allowed"
        | "question-options-count"
        | "question-options-empty-entry"
        | "question-options-untrimmed"
        | "question-options-too-long"
        | "question-options-character"
        | "question-options-duplicate" => "options",
        "effort-without-model" => "effort",
        "gate-off-merge-path" => "depends_on",
        "step-unreachable" => "enabled",
        "repair-not-merge" | "repair-step-duplicate" => {
            if message.contains("gate-failure") {
                "on_gate_failed"
            } else {
                "on_conflict"
            }
        }
        "repair-step-missing"
        | "repair-step-self"
        | "repair-step-disabled"
        | "repair-step-not-per-task"
        | "repair-step-not-harness"
        | "repair-step-merge-disabled"
        | "repair-step-order"
        | "repair-step-dependency"
        | "repair-step-ancestor" => {
            if message.contains("gate-failure") {
                "on_gate_failed"
            } else {
                "on_conflict"
            }
        }
        _ => "",
    };
    (!field.is_empty()).then_some(field)
}

fn carried_field(message: &str) -> Option<&'static str> {
    for field in [
        "command_windows",
        "command",
        "skill",
        "harness",
        "model",
        "effort",
        "disable_mcp",
        "mode",
        "push",
        "produces",
        "edges",
        "on_conflict",
        "on_gate_failed",
    ] {
        if message.contains(&format!("`{field}`")) {
            return Some(field);
        }
    }
    None
}

fn non_gate_field(message: &str) -> &'static str {
    if message.contains("command_windows") {
        "command_windows"
    } else if message.contains("`cwd`") {
        "cwd"
    } else if message.contains("timeout_secs") {
        "timeout_secs"
    } else {
        "command"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use warp_flow_core::graph::Severity;

    fn diagnostic(code: &'static str, message: &str) -> Diagnostic {
        Diagnostic {
            code,
            severity: Severity::Error,
            subject: "code".to_owned(),
            message: message.to_owned(),
            fix: "fix".to_owned(),
        }
    }

    #[test]
    fn non_harness_field_does_not_blame_agent_for_shared_message() {
        let finding = diagnostic(
            "non-harness-field",
            "step `code` of kind `gate` names a harness, model, effort or agent",
        );
        assert_eq!(field_of(&finding), None);
        let model_only = diagnostic(
            "non-harness-field",
            "step `code` of kind `gate` names model `m` (harness, model, effort or agent)",
        );
        assert_eq!(field_of(&model_only), None);
    }

    #[test]
    fn step_id_reserved_maps_to_id() {
        let finding = diagnostic("step-id-reserved", "step `code` uses a reserved id");
        assert_eq!(field_of(&finding), Some("id"));
    }

    #[test]
    fn disable_mcp_is_recognized_in_carried_field_findings() {
        assert_eq!(
            carried_field("step carries `disable_mcp`"),
            Some("disable_mcp")
        );
        let finding = diagnostic(
            "summary-carries-field",
            "summary step carries `disable_mcp`",
        );
        assert_eq!(field_of(&finding), Some("disable_mcp"));
        let finding = diagnostic(
            "cleanup-carries-field",
            "cleanup step carries `disable_mcp`",
        );
        assert_eq!(field_of(&finding), Some("disable_mcp"));
    }
}
