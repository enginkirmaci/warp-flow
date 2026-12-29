//! The isolation chat: a separate external session that edits a flow's agent
//! policy in a private temporary workspace.
//!
//! One turn seeds the workspace with `workflow.toml` and `policy.toml`, asks
//! the harness to rewrite only the policy for the person's request, then reads
//! the file back. [`accept_proposal`] is the engine's gate: the agent id and
//! flow are fixed, the steps must exist and be harness steps, and every listed
//! skill must be one the standard local skill folders actually provide. The
//! proposal is not applied here; the app shows its diff and applies it through
//! [`super::save_policy_and_flow`] with the person's approval.

use std::fmt;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::author::{self, DraftCancel, DraftError};
use crate::door::{CatalogHarness, DoorClient, DoorTimeouts};
use crate::graph::{StepKind, Workflow};
use crate::isolation::materialize::{self, MachineEnv};
use crate::isolation::{Policy, assign_flow_agent, clear_flow_agent, is_valid_skill_name};
use crate::{Error, Result};

/// The policy file the session edits, inside its temporary workspace.
pub const POLICY_FILE: &str = "policy.toml";

/// The read-only flow copy the session reads for the steps and skills.
pub const WORKFLOW_FILE: &str = "workflow.toml";

/// How many earlier requests the prompt carries.
const HISTORY_LIMIT: usize = 8;

/// A counter for unique temporary workspaces in this process.
static NEXT_TOKEN: AtomicU64 = AtomicU64::new(0);

/// One isolation chat turn: the flow, its current policy (or the last
/// unapplied proposal), the person's request and earlier requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatRequest {
    /// The target repository root, for the prompt and skill lookup.
    pub repo_root: PathBuf,
    /// The flow's identity (its name or named id).
    pub flow: String,
    /// The flow graph the policy must fit.
    pub workflow: Workflow,
    /// The policy the session starts from.
    pub policy: Policy,
    /// What the person asked to change.
    pub message: String,
    /// Earlier requests in this chat, oldest first.
    pub history: Vec<String>,
}

/// A validated policy proposal from an isolation session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatReply {
    /// The proposed policy; the app bumps the revision when it saves.
    pub policy: Policy,
    /// The harness's own session id.
    pub session: String,
    /// Teardown notes that did not stop the session from finishing.
    pub cleanup_warnings: Vec<String>,
}

/// Why an isolation chat turn failed.
#[derive(Debug)]
pub enum ChatError {
    /// The external session could not run or did not finish.
    Session(String),
    /// The workspace or the proposed policy could not be read or accepted.
    Policy(Error),
}

impl fmt::Display for ChatError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Session(message) => formatter.write_str(message),
            Self::Policy(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for ChatError {}

impl From<Error> for ChatError {
    fn from(error: Error) -> Self {
        Self::Policy(error)
    }
}

impl From<DraftError> for ChatError {
    fn from(error: DraftError) -> Self {
        Self::Session(error.to_string())
    }
}

/// The prompt for one isolation turn.
///
/// Pure, so the contract can be checked without a door or a session. The
/// session works in a temporary folder and must not touch the repository.
pub fn compose_prompt(request: &ChatRequest, available_skills: &[String]) -> String {
    let workflow_toml = request.workflow.to_toml().unwrap_or_default();
    let policy_toml = request.policy.to_toml().unwrap_or_default();
    let harness: Vec<String> = request
        .workflow
        .steps
        .iter()
        .filter(|step| step.kind == StepKind::Harness)
        .map(|step| {
            format!(
                "{} (skill: {})",
                step.id,
                step.skill.as_deref().unwrap_or("none")
            )
        })
        .collect();
    let skills = if available_skills.is_empty() {
        "none found".to_owned()
    } else {
        available_skills.join(", ")
    };
    let history = if request.history.is_empty() {
        "none".to_owned()
    } else {
        request
            .history
            .iter()
            .rev()
            .take(HISTORY_LIMIT)
            .rev()
            .map(|message| format!("- {message}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    format!(
        "You are the flow isolation editor for the `warp-flow` desktop app. Work only in this \
         temporary workspace; this is a non-interactive session, so do not ask questions.\n\n\
         The repository is `{repo}` and the flow is `{flow}`. The flow graph is at `{WORKFLOW_FILE}` \
         and the current agent policy is at `{POLICY_FILE}`. The flow's harness steps are: {steps}.\n\n\
         Your job: change the agent policy in `{POLICY_FILE}` to satisfy the person's request. \
         Write the complete updated policy back to `{POLICY_FILE}` in the same schema. Do not \
         modify `{WORKFLOW_FILE}` and do not write any other file.\n\n\
         Rules:\n\
         - Keep `schema = 1`, `flow = \"{flow}\"`, `revision` and `agent = \"{agent}\"` unchanged.\n\
         - `steps` must list one or more harness step ids from the flow above. The app writes \
         those steps' `agent` to `{agent}`; a harness step you leave out runs as the harness \
         default.\n\
         - `skills` is an allowlist of external skills. `[\"*\"]` allows every skill \
         installed on the machine at install time; use it when the person wants all installed \
         skills. Otherwise list only names from the available list, or `[]` to allow none. \
         Never combine `*` with named skills.\n\
         - `[capabilities]` has six booleans, all false unless the person asks: web, subagents, \
         workflow, plan_mode, plugins, present.\n\
         - Change only what the person asked for; keep everything else as it is.\n\n\
         Available skills: {skills}\n\n\
         Earlier requests in this conversation:\n{history}\n\n\
         Current {POLICY_FILE}:\n```toml\n{policy_toml}```\n\n\
         Current {WORKFLOW_FILE}:\n```toml\n{workflow_toml}```\n\n\
         The person's request:\n{message}\n\n\
         After writing the updated {POLICY_FILE}, reply with a short summary of what changed. \
         Do not edit anything else.",
        repo = request.repo_root.display(),
        flow = request.flow,
        steps = if harness.is_empty() {
            "none".to_owned()
        } else {
            harness.join(", ")
        },
        agent = request.policy.agent,
        skills = skills,
        history = history,
        policy_toml = policy_toml,
        workflow_toml = workflow_toml,
        message = request.message,
    )
}

/// The flow for a policy proposal: the previous flow agent is cleared from
/// the steps and `policy.steps` are assigned to `policy.agent`. Other manual
/// agents stay untouched.
pub fn workflow_for_policy(
    workflow: &Workflow,
    current_agent: Option<&str>,
    policy: &Policy,
) -> Workflow {
    let mut adjusted = workflow.clone();
    if let Some(agent) = current_agent {
        clear_flow_agent(&mut adjusted, agent);
    }
    assign_flow_agent(&mut adjusted, policy);
    adjusted
}

/// Accept a policy written by an isolation session.
///
/// The agent id and flow must stay as the current policy has them; the
/// revision is kept at the current one because the app bumps both files
/// together on save. Every step and skill is checked against the flow and the
/// machine's available skills.
///
/// # Errors
///
/// [`Error::Flow`] with a message that says which rule the proposal broke.
pub fn accept_proposal(
    text: &str,
    current: &Policy,
    workflow: &Workflow,
    flow_id: &str,
    available_skills: &[String],
) -> Result<Policy> {
    let mut policy = Policy::parse(strip_fence(text))?;
    if policy.agent != current.agent {
        return Err(Error::Flow(format!(
            "the isolation session changed the agent id from `{}` to `{}`; the flow's agent id \
             is fixed",
            current.agent, policy.agent
        )));
    }
    if policy.flow != flow_id {
        return Err(Error::Flow(format!(
            "the isolation session changed the policy's flow from `{flow_id}` to `{}`; a \
             policy belongs to its flow",
            policy.flow
        )));
    }
    policy.revision = current.revision.max(1);
    let wildcard = policy.skills.iter().any(|skill| skill == "*");
    if wildcard && policy.skills.len() > 1 {
        return Err(Error::Flow(
            "the isolation session used `*` alongside named skills; `*` must be the only entry \
             because it already allows every skill installed on the machine"
                .to_owned(),
        ));
    }
    if !wildcard {
        for skill in &policy.skills {
            if !available_skills.iter().any(|name| name == skill) {
                return Err(Error::Flow(format!(
                    "the isolation session allowed skill `{skill}`, but no skill with that name \
                     is available on this machine{}",
                    if available_skills.is_empty() {
                        " (none were found)".to_owned()
                    } else {
                        format!("; available: {}", available_skills.join(", "))
                    }
                )));
            }
        }
    }
    let adjusted = workflow_for_policy(workflow, Some(&current.agent), &policy);
    policy.validate(&adjusted, flow_id)?;
    Ok(policy)
}

/// Run one isolation chat turn over an already-connected protocol-4 door
/// client.
///
/// The session works in a private temporary folder seeded with the flow and
/// policy; that folder is removed before returning on every path. `client` is
/// moved in and dropped before returning, as in [`author::run_external_session`].
///
/// # Errors
///
/// [`ChatError::Session`] when the external session fails, [`ChatError::Policy`]
/// when the workspace or proposed policy cannot be read or accepted.
pub fn run_chat(
    request: &ChatRequest,
    catalog: &[CatalogHarness],
    env: &MachineEnv,
    client: DoorClient,
    cancel: &DraftCancel,
) -> std::result::Result<ChatReply, ChatError> {
    request.workflow.validate().map_err(ChatError::Policy)?;
    let available = materialize::available_skills(&request.repo_root, env);
    let prompt = compose_prompt(request, &available);
    let workspace = new_workspace()?;
    let cleanup = WorkspaceCleanup(workspace.clone());
    let workflow_path = workspace.join(WORKFLOW_FILE);
    fs::write(
        &workflow_path,
        request.workflow.to_toml().map_err(ChatError::Policy)?,
    )
    .map_err(|error| ChatError::Policy(Error::io(&workflow_path, error)))?;
    let policy_path = workspace.join(POLICY_FILE);
    fs::write(
        &policy_path,
        request.policy.to_toml().map_err(ChatError::Policy)?,
    )
    .map_err(|error| ChatError::Policy(Error::io(&policy_path, error)))?;
    let session = author::run_external_session(
        &workspace,
        catalog,
        DoorTimeouts::default(),
        &prompt,
        client,
        cancel,
    )?;
    let text = fs::read_to_string(&policy_path)
        .map_err(|error| ChatError::Policy(Error::io(&policy_path, error)))?;
    let policy = accept_proposal(
        &text,
        &request.policy,
        &request.workflow,
        &request.flow,
        &available,
    )
    .map_err(ChatError::Policy)?;
    drop(cleanup);
    Ok(ChatReply {
        policy,
        session: session.session,
        cleanup_warnings: session.cleanup_warnings,
    })
}

/// A fresh private workspace for one isolation turn.
fn new_workspace() -> std::result::Result<PathBuf, ChatError> {
    let token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "warp-flow-isolation-{}-{token}",
        std::process::id()
    ));
    if path.exists() {
        fs::remove_dir_all(&path).map_err(|error| ChatError::Policy(Error::io(&path, error)))?;
    }
    fs::create_dir_all(&path).map_err(|error| ChatError::Policy(Error::io(&path, error)))?;
    Ok(path)
}

/// Remove the temporary workspace on every exit path, tolerating brief
/// Windows file locks left by winding-down session children.
struct WorkspaceCleanup(PathBuf);

impl Drop for WorkspaceCleanup {
    fn drop(&mut self) {
        let _ = author::remove_temporary_tree(&self.0);
    }
}

/// Trim a surrounding markdown code fence, if the session added one.
fn strip_fence(text: &str) -> &str {
    let trimmed = text.trim();
    if let Some(rest) = trimmed.strip_prefix("```")
        && let Some(body) = rest.strip_suffix("```")
    {
        // Drop the info string on the opening fence line.
        return body.split_once('\n').map_or("", |(_, body)| body.trim());
    }
    trimmed
}

/// Whether `name` could ever be a valid allowlist entry.
pub fn is_skill_name(name: &str) -> bool {
    is_valid_skill_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workflow(agent: Option<&str>) -> Workflow {
        let agent_line = agent.map_or(String::new(), |agent| format!("agent = \"{agent}\"\n"));
        Workflow::parse(&format!(
            "schema = 3\nname = \"example\"\nrevision = 4\n\n[[step]]\nid = \"code\"\nkind = \
             \"harness\"\nskill = \"code\"\n{agent_line}\n[[step]]\nid = \"check\"\nkind = \
             \"gate\"\ncommand = \"true\"\n"
        ))
        .expect("the workflow parses")
    }

    fn policy(agent: &str) -> Policy {
        Policy::base("example", agent, vec!["code".to_owned()])
    }

    fn request(message: &str) -> ChatRequest {
        ChatRequest {
            repo_root: PathBuf::from("/work/repo"),
            flow: "example".to_owned(),
            workflow: workflow(Some("warp-flow-repo-example-abcdef")),
            policy: policy("warp-flow-repo-example-abcdef"),
            message: message.to_owned(),
            history: vec!["allow planning".to_owned()],
        }
    }

    #[test]
    fn the_prompt_names_the_flow_agent_steps_and_skills() {
        let prompt = compose_prompt(
            &request("enable web and add the code-review skill"),
            &["code-review".to_owned(), "other".to_owned()],
        );
        assert!(prompt.contains("flow is `example`"), "{prompt}");
        assert!(
            prompt.contains("`warp-flow-repo-example-abcdef`"),
            "{prompt}"
        );
        assert!(prompt.contains("code (skill: code)"), "{prompt}");
        assert!(
            prompt.contains("Available skills: code-review, other"),
            "{prompt}"
        );
        assert!(prompt.contains("Do not modify `workflow.toml`"), "{prompt}");
        assert!(
            prompt.contains("enable web and add the code-review skill"),
            "{prompt}"
        );
        assert!(prompt.contains("- allow planning"), "{prompt}");
        assert!(prompt.contains("non-interactive"), "{prompt}");
        assert!(prompt.contains("policy.toml"), "{prompt}");
        assert!(
            prompt.contains("`[\"*\"]` allows every skill installed on the machine"),
            "{prompt}"
        );
    }

    #[test]
    fn a_proposal_may_change_capabilities_skills_and_assigned_steps() {
        let mut current = policy("warp-flow-repo-example-abcdef");
        current.revision = 4;
        let base = workflow(Some("warp-flow-repo-example-abcdef"));
        let proposed = r#"
schema = 1
flow = "example"
revision = 4
agent = "warp-flow-repo-example-abcdef"
base = "warp-flow@1"
steps = ["code"]
skills = ["code-review"]

[capabilities]
web = true
subagents = false
workflow = false
plan_mode = true
plugins = false
present = false
"#;
        let accepted = accept_proposal(
            proposed,
            &current,
            &base,
            "example",
            &["code-review".to_owned()],
        )
        .expect("the proposal is accepted");
        assert_eq!(accepted.revision, 4);
        assert!(accepted.capabilities.web && accepted.capabilities.plan_mode);
        assert_eq!(accepted.skills, vec!["code-review".to_owned()]);
        let flow = workflow_for_policy(&base, Some(&current.agent), &accepted);
        assert_eq!(flow.steps[0].agent.as_deref(), Some(current.agent.as_str()));
        accepted
            .validate(&flow, "example")
            .expect("accepted policy fits");
    }

    #[test]
    fn a_proposal_can_drop_a_step_from_the_agent() {
        let current = policy("warp-flow-repo-example-abcdef");
        let mut base = workflow(None);
        // Two harness steps: a proposal may assign only one of them.
        base.steps.insert(
            1,
            Workflow::parse(
                "schema = 3\nname = \"example\"\nrevision = 4\n\n[[step]]\nid = \"review\"\nkind = \
                 \"harness\"\nskill = \"review\"\n",
            )
            .expect("parses")
            .steps
            .remove(0),
        );
        let current_flow = workflow_for_policy(&base, None, &current);
        let proposed = r#"
schema = 1
flow = "example"
revision = 4
agent = "warp-flow-repo-example-abcdef"
base = "warp-flow@1"
steps = ["code"]
skills = []

[capabilities]
web = false
subagents = false
workflow = false
plan_mode = false
plugins = false
present = false
"#;
        let accepted = accept_proposal(proposed, &current, &current_flow, "example", &[])
            .expect("the proposal is accepted");
        let adjusted = workflow_for_policy(&current_flow, Some(&current.agent), &accepted);
        assert_eq!(
            adjusted.steps[0].agent.as_deref(),
            Some(current.agent.as_str())
        );
        assert_eq!(adjusted.steps[1].agent, None);
        accepted.validate(&adjusted, "example").expect("fits");
    }

    #[test]
    fn a_proposal_cannot_change_the_agent_id_flow_or_unknown_skill() {
        let current = policy("warp-flow-repo-example-abcdef");
        let base = workflow(Some("warp-flow-repo-example-abcdef"));
        let proposed = |agent: &str, flow: &str, skill: &str| {
            format!(
                "schema = 1\nflow = \"{flow}\"\nrevision = 1\nagent = \"{agent}\"\nbase = \
                 \"warp-flow@1\"\nsteps = [\"code\"]\nskills = [\"{skill}\"]\n\n[capabilities]\n\
                 web = false\nsubagents = false\nworkflow = false\nplan_mode = false\nplugins = \
                 false\npresent = false\n"
            )
        };
        let error = accept_proposal(
            &proposed("warp-flow-other-flow-111111", "example", ""),
            &current,
            &base,
            "example",
            &[],
        )
        .expect_err("the agent id is fixed");
        assert!(error.to_string().contains("agent id"), "{error}");
        let error = accept_proposal(
            &proposed("warp-flow-repo-example-abcdef", "other", ""),
            &current,
            &base,
            "example",
            &[],
        )
        .expect_err("the flow is fixed");
        assert!(error.to_string().contains("flow"), "{error}");
        let error = accept_proposal(
            &proposed("warp-flow-repo-example-abcdef", "example", "missing"),
            &current,
            &base,
            "example",
            &["code-review".to_owned()],
        )
        .expect_err("an unavailable skill is refused");
        assert!(
            error.to_string().contains("no skill with that name"),
            "{error}"
        );
        assert!(!is_skill_name("Not Kebab"));
    }

    #[test]
    fn a_wildcard_proposal_allows_every_installed_skill_and_mixes_are_refused() {
        let current = policy("warp-flow-repo-example-abcdef");
        let base = workflow(Some("warp-flow-repo-example-abcdef"));
        let proposal = |skills: &str| {
            format!(
                "schema = 1\nflow = \"example\"\nrevision = 1\nagent = \
                 \"warp-flow-repo-example-abcdef\"\nbase = \"warp-flow@1\"\nsteps = [\"code\"]\n\
                 skills = {skills}\n\n[capabilities]\nweb = false\nsubagents = false\nworkflow = \
                 false\nplan_mode = false\nplugins = false\npresent = false\n"
            )
        };
        let accepted = accept_proposal(
            &proposal("[\"*\"]"),
            &current,
            &base,
            "example",
            &["alpha".to_owned(), "beta".to_owned()],
        )
        .expect("the wildcard allows every installed skill");
        assert_eq!(accepted.skills, vec!["*".to_owned()]);
        let error = accept_proposal(
            &proposal("[\"*\", \"alpha\"]"),
            &current,
            &base,
            "example",
            &["alpha".to_owned()],
        )
        .expect_err("a wildcard beside named skills is refused");
        assert!(
            error.to_string().contains("alongside named skills"),
            "{error}"
        );
    }

    #[test]
    fn a_fenced_proposal_is_unwrapped_and_a_broken_one_is_refused() {
        let current = policy("warp-flow-repo-example-abcdef");
        let base = workflow(Some("warp-flow-repo-example-abcdef"));
        let fenced = "```toml\nschema = 1\nflow = \"example\"\nrevision = 1\nagent = \
                      \"warp-flow-repo-example-abcdef\"\nbase = \"warp-flow@1\"\nsteps = \
                      [\"code\"]\nskills = []\n\n[capabilities]\nweb = false\nsubagents = \
                      false\nworkflow = false\nplan_mode = false\nplugins = false\npresent = \
                      false\n```";
        accept_proposal(fenced, &current, &base, "example", &[]).expect("the fenced policy");
        let error = accept_proposal("not toml", &current, &base, "example", &[])
            .expect_err("broken TOML is refused");
        assert!(
            error.to_string().contains("malformed agent policy"),
            "{error}"
        );
    }
}
