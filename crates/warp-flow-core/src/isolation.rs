//! Per-flow agent isolation: the policy committed with a flow and the
//! lifecycle of the files that carry it.
//!
//! A flow that wants its own harness agent keeps the agent's policy in
//! `.flow/agents/<agent-id>.toml`, committed beside the flow file. The policy
//! names the flow it belongs to, the steps assigned to its agent, the
//! external skills the agent may use and the capabilities it is granted. The
//! workflow file's `agent` fields and the policy are written together and
//! validated against each other; this module owns that contract.
//!
//! Materializing the policy into an OpenCode agent file or a DSH preset
//! bundle is machine-local work and lives elsewhere.
//!
//! ```text
//! <repo>/.flow/agents/<agent-id>.toml   the flow's agent policy
//! ```
//!
//! An agent id is `warp-flow-<repo>-<flow>-<hash6>`: computed once when the
//! flow's isolation is created and then stored, so every clone of the
//! repository names the same agent. `base` names the base policy the defaults
//! were taken from; a policy revision travels with the flow's revision.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::flows::{self, FlowRef};
use crate::graph::{StepKind, Workflow};
use crate::layout;
use crate::{Error, Result};

pub mod chat;
pub mod materialize;

/// The policy schema this build reads and writes.
pub const SCHEMA: u32 = 1;

/// The base policy the defaults in a written policy were taken from.
pub const BASE: &str = "warp-flow@1";

/// The longest flow-owned agent id, in bytes. It is the same bound a step's
/// `agent` may declare, so an installed agent can always be named by a step.
pub const MAX_AGENT_ID_LEN: usize = 64;

/// The prefix every flow-owned agent id starts with.
const AGENT_ID_PREFIX: &str = "warp-flow-";

/// How many hex characters the agent id's hash suffix carries.
const AGENT_ID_HASH_LEN: usize = 6;

/// The most characters of repository slug an agent id spends when the flow
/// slug fits beside it.
const REPO_SLUG_MAX: usize = 20;

/// The capabilities a flow-owned agent may be granted.
///
/// Every flag is off by default: the agent keeps the core tools a flow step
/// needs to work (shell, files, jobs, compaction) and gets nothing else until
/// the policy grants it. A capability a harness cannot enforce is reported
/// when the policy is materialized, never silently treated as enforced.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    /// Whether the agent may use web fetch and web search tools.
    #[serde(default)]
    pub web: bool,
    /// Whether the agent may start subagents.
    #[serde(default)]
    pub subagents: bool,
    /// Whether the agent may use workflow tools.
    #[serde(default)]
    pub workflow: bool,
    /// Whether the agent may use plan mode.
    #[serde(default)]
    pub plan_mode: bool,
    /// Whether the agent may manage plugins.
    #[serde(default)]
    pub plugins: bool,
    /// Whether the agent may present documents.
    #[serde(default)]
    pub present: bool,
}

/// One flow's agent policy, as committed at `.flow/agents/<agent>.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    /// The policy schema; must be [`SCHEMA`].
    pub schema: u32,
    /// The agent id the flow's steps name.
    pub agent: String,
    /// The flow identity this policy belongs to: a named flow's id or the
    /// legacy flow's embedded name.
    pub flow: String,
    /// The revision written with the flow it belongs to.
    pub revision: u32,
    /// The base policy the defaults came from; must be [`BASE`].
    pub base: String,
    /// The harness steps assigned to this flow's agent.
    pub steps: Vec<String>,
    /// The external skill names the agent may use; empty denies them all.
    #[serde(default)]
    pub skills: Vec<String>,
    /// The capability grants; every field is denied by default.
    #[serde(default)]
    pub capabilities: Capabilities,
}

/// What [`create_flow_with_policy`] wrote.
#[derive(Debug, Clone)]
pub struct CreatedPolicyFlow {
    /// The flow file that was created.
    pub flow: flows::CreatedFlow,
    /// The policy written beside it, at the same revision.
    pub policy: Policy,
}

/// What [`save_policy_and_flow`] wrote or found unchanged.
#[derive(Debug, Clone)]
pub struct SavedPolicyFlow {
    /// The workflow as written, or as found when nothing changed.
    pub workflow: Workflow,
    /// The policy as written, or as found when nothing changed.
    pub policy: Policy,
}

impl Policy {
    /// The base policy for a new flow: schema 1, the given agent and steps,
    /// no external skills and every capability denied.
    pub fn base(flow: &str, agent: &str, steps: Vec<String>) -> Self {
        Self {
            schema: SCHEMA,
            agent: agent.to_owned(),
            flow: flow.to_owned(),
            revision: 1,
            base: BASE.to_owned(),
            steps,
            skills: Vec::new(),
            capabilities: Capabilities::default(),
        }
    }

    /// Parse a policy from TOML. The policy is checked against its flow by
    /// [`Policy::validate`].
    pub fn parse(text: &str) -> Result<Self> {
        toml::from_str(text)
            .map_err(|error| Error::Flow(format!("malformed agent policy: {error}")))
    }

    /// Read a policy from `path`.
    pub fn read(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let text = fs::read_to_string(path).map_err(|error| Error::io(path, error))?;
        Self::parse(&text).map_err(|error| match error {
            Error::Flow(reason) => Error::Flow(format!("{}: {reason}", path.display())),
            other => other,
        })
    }

    /// The canonical TOML for this policy.
    ///
    /// The shape that does not need the flow is checked first, so a file this
    /// build would refuse is never written.
    pub fn to_toml(&self) -> Result<String> {
        self.check_shape()?;
        toml::to_string_pretty(self)
            .map_err(|error| Error::Flow(format!("cannot write this agent policy: {error}")))
    }

    /// Check the policy against the flow it belongs to.
    ///
    /// The policy's steps and the workflow's `agent` fields must agree
    /// exactly: every step the policy assigns names this agent, and no other
    /// harness step names it. A step with a different manual agent is left
    /// alone, and a capability's enforceability is a materialization concern,
    /// not a policy-shape one.
    pub fn validate(&self, workflow: &Workflow, flow_id: &str) -> Result<()> {
        self.check_shape()?;
        if self.flow != flow_id {
            return Err(Error::Flow(format!(
                "agent policy for flow `{}` is filed under flow `{flow_id}`; the policy and the \
                 flow must name the same flow",
                self.flow
            )));
        }
        for step_id in &self.steps {
            let Some(step) = workflow.step(step_id) else {
                return Err(Error::Flow(format!(
                    "agent policy for flow `{flow_id}` assigns step `{step_id}`, which the flow \
                     does not have"
                )));
            };
            if step.kind != StepKind::Harness {
                return Err(Error::Flow(format!(
                    "agent policy for flow `{flow_id}` assigns step `{step_id}`, which is not a \
                     harness step"
                )));
            }
            match step.declared_agent() {
                Some(agent) if agent == self.agent => {}
                Some(other) => {
                    return Err(Error::Flow(format!(
                        "agent policy for flow `{flow_id}` assigns step `{step_id}` to `{}`, but \
                         the step names agent `{other}`",
                        self.agent
                    )));
                }
                None => {
                    return Err(Error::Flow(format!(
                        "agent policy for flow `{flow_id}` assigns step `{step_id}` to `{}`, but \
                         the step names no agent",
                        self.agent
                    )));
                }
            }
        }
        for step in workflow
            .steps
            .iter()
            .filter(|step| step.kind == StepKind::Harness)
        {
            if step.declared_agent() == Some(self.agent.as_str())
                && !self.steps.iter().any(|id| id == &step.id)
            {
                return Err(Error::Flow(format!(
                    "flow `{flow_id}` gives step `{}` this flow's agent `{}`, but the agent policy \
                     does not assign that step; add it to `steps` or use another agent there",
                    step.id, self.agent
                )));
            }
        }
        Ok(())
    }

    /// A stable content hash: the canonical TOML without the `revision`
    /// field. Materialization compares this to tell a changed policy from a
    /// bumped revision.
    pub fn content_hash(&self) -> String {
        let mut canonical = self.clone();
        canonical.revision = 0;
        let bytes = toml::to_string(&canonical).unwrap_or_default();
        format!("{:016x}", fnv1a64(bytes.as_bytes()))
    }

    /// The checks that do not need the flow: schema, agent id, flow name,
    /// base, revision, steps and skills.
    fn check_shape(&self) -> Result<()> {
        if self.schema != SCHEMA {
            return Err(Error::Flow(format!(
                "agent policy for flow `{}` uses schema {}; this build reads schema {SCHEMA}",
                self.flow, self.schema
            )));
        }
        if !is_valid_agent_id(&self.agent) {
            return Err(Error::Flow(format!(
                "agent policy names `{}`, which is not a valid agent id; use \
                 `warp-flow-<repo>-<flow>-<6 hex>` in lowercase ASCII letters, digits and \
                 hyphens, at most {MAX_AGENT_ID_LEN} characters",
                self.agent
            )));
        }
        if self.flow.trim().is_empty() {
            return Err(Error::Flow("agent policy names no flow".to_owned()));
        }
        if self.base != BASE {
            return Err(Error::Flow(format!(
                "agent policy for flow `{}` uses base `{}`; this build understands `{BASE}`",
                self.flow, self.base
            )));
        }
        if self.revision == 0 {
            return Err(Error::Flow(format!(
                "agent policy for flow `{}` has revision 0; a policy revision starts at 1",
                self.flow
            )));
        }
        if self.steps.is_empty() {
            return Err(Error::Flow(format!(
                "agent policy for flow `{}` assigns no steps; list at least one harness step",
                self.flow
            )));
        }
        check_unique("step", &self.steps, &self.flow)?;
        if self.skills.len() > 1 && self.skills.iter().any(|skill| skill == "*") {
            return Err(Error::Flow(format!(
                "agent policy for flow `{}` uses `*` alongside named skills; `*` must be the \
                 only entry because it already allows every skill installed on the machine",
                self.flow
            )));
        }
        for skill in &self.skills {
            if skill == "*" {
                continue;
            }
            if !is_valid_skill_name(skill) {
                return Err(Error::Flow(format!(
                    "agent policy for flow `{}` lists skill `{skill}`, which is not a kebab-case \
                     skill name",
                    self.flow
                )));
            }
        }
        check_unique("skill", &self.skills, &self.flow)?;
        Ok(())
    }
}

/// Refuse a list that names the same item twice.
fn check_unique(kind: &str, values: &[String], flow: &str) -> Result<()> {
    let mut seen = BTreeSet::new();
    for value in values {
        if !seen.insert(value.as_str()) {
            return Err(Error::Flow(format!(
                "agent policy for flow `{flow}` lists {kind} `{value}` more than once"
            )));
        }
    }
    Ok(())
}

/// Whether `id` is a flow-owned agent id.
///
/// A valid id starts with `warp-flow-`, continues with lowercase ASCII
/// letters, digits and hyphens, and ends in a six-character lowercase hex
/// hash. The grammar is narrower than a step's agent name, so an id generated
/// here is always a legal step agent and a legal file stem.
pub fn is_valid_agent_id(id: &str) -> bool {
    if id.len() > MAX_AGENT_ID_LEN {
        return false;
    }
    let Some(rest) = id.strip_prefix(AGENT_ID_PREFIX) else {
        return false;
    };
    let Some((stem, hash)) = rest.rsplit_once('-') else {
        return false;
    };
    !stem.is_empty()
        && stem.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
        && hash.len() == AGENT_ID_HASH_LEN
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

/// Whether `name` is a valid external skill name: lowercase letters and
/// digits in kebab-case, with single hyphens between parts (the grammar DSH's
/// skill provider accepts).
pub fn is_valid_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
}

/// The path of a flow agent's policy: `<repo>/.flow/agents/<agent>.toml`.
pub fn policy_path(repo_root: impl AsRef<Path>, agent_id: &str) -> PathBuf {
    layout::agent_policy_file(repo_root, agent_id)
}

/// The folder a repository keeps agent policies in: `<repo>/.flow/agents`.
pub fn agents_dir(repo_root: impl AsRef<Path>) -> PathBuf {
    layout::agents_dir(repo_root)
}

/// The agent id for a new flow's isolation: `warp-flow-<repo>-<flow>-<hash6>`.
///
/// The hash is computed once from the repository's canonical path and the
/// flow id, then stored in the policy and never recomputed, so every clone of
/// the repository names the same agent. Long repository or flow names are
/// shortened to keep the id within [`MAX_AGENT_ID_LEN`]; the hash always
/// stays.
pub fn new_agent_id(repo_root: impl AsRef<Path>, flow_id: &str) -> String {
    let repo_root = repo_root.as_ref();
    let canonical = fs::canonicalize(repo_root).unwrap_or_else(|_| repo_root.to_path_buf());
    let repo_name = canonical
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let repo_slug = slug(&repo_name, "repo");
    let flow_slug = slug(flow_id, "flow");
    let hash = fnv1a64(format!("{}\0{flow_id}", canonical.display()).as_bytes());
    let suffix = format!("{hash:016x}");
    let hash6 = &suffix[suffix.len() - AGENT_ID_HASH_LEN..];
    let budget = MAX_AGENT_ID_LEN - AGENT_ID_PREFIX.len() - 2 - AGENT_ID_HASH_LEN;
    let (repo_part, flow_part) = fit_slugs(&repo_slug, &flow_slug, budget);
    format!("{AGENT_ID_PREFIX}{repo_part}-{flow_part}-{hash6}")
}

/// The auto-proposed policy for a flow: one agent for every harness step, every
/// external skill installed on the machine at install time (`skills = ["*"]`)
/// and every capability denied.
///
/// Returns `None` when the flow has no harness step to assign: a flow of gates
/// and questions has nothing to run in a session.
pub fn propose_policy(repo_root: impl AsRef<Path>, workflow: &Workflow) -> Option<Policy> {
    let steps: Vec<String> = workflow
        .steps
        .iter()
        .filter(|step| step.kind == StepKind::Harness)
        .map(|step| step.id.clone())
        .collect();
    if steps.is_empty() {
        return None;
    }
    let mut policy = Policy::base(
        &workflow.name,
        &new_agent_id(repo_root, &workflow.name),
        steps,
    );
    policy.skills = vec!["*".to_owned()];
    Some(policy)
}

/// Write the policy's agent onto the harness steps the policy assigns.
pub fn assign_flow_agent(workflow: &mut Workflow, policy: &Policy) {
    for step in &mut workflow.steps {
        if step.kind == StepKind::Harness && policy.steps.iter().any(|id| id == &step.id) {
            step.agent = Some(policy.agent.clone());
        }
    }
}

/// Clear the given agent from the flow's steps, leaving other manual agents
/// alone.
pub fn clear_flow_agent(workflow: &mut Workflow, agent: &str) {
    for step in &mut workflow.steps {
        if step.declared_agent() == Some(agent) {
            step.agent = None;
        }
    }
}

/// Why a harness step would run outside its flow's agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutsideReason {
    /// The step names no agent, so it would run as the harness default.
    Unassigned,
    /// The step names a different agent manually.
    ManualAgent(String),
}

/// One harness step that would run outside the flow agent if saved as edited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutsideStep {
    /// The harness step's id.
    pub step: String,
    /// Why the step would run outside the flow's agent.
    pub reason: OutsideReason,
}

/// The change an edited graph implies for its flow's committed agent policy.
///
/// The committed policy and the working graph are compared without mutating
/// either: the editor shows this delta before Save and a person chooses
/// explicitly whether to sync the policy, remove isolation, or leave the graph
/// unsaved. Never applied silently, because moving a step into or out of the
/// flow agent changes which agent runs it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PolicyDelta {
    /// The flow agent the committed policy names.
    pub agent: String,
    /// Harness steps the policy does not assign that syncing would add to the
    /// flow agent, in graph order.
    pub add: Vec<String>,
    /// Policy-assigned steps that syncing would remove from the flow agent
    /// because they were deleted, re-kinded, or moved to another manual agent,
    /// in policy order.
    pub remove: Vec<String>,
    /// Harness steps that would run outside the flow agent if saved as edited,
    /// in graph order.
    pub outside: Vec<OutsideStep>,
}

impl PolicyDelta {
    /// Whether the graph and its committed policy require a resolution.
    pub fn is_empty(&self) -> bool {
        self.add.is_empty() && self.remove.is_empty() && self.outside.is_empty()
    }

    /// Whether any step would run outside the flow agent.
    pub fn has_outside(&self) -> bool {
        !self.outside.is_empty()
    }
}

/// Compare a committed policy with an edited graph.
///
/// The delta names three things:
/// - `add`: harness steps the explicit policy sync assigns to the flow agent
///   (steps naming the flow agent a policy does not list, and unassigned
///   harness steps a new graph edit created);
/// - `remove`: policy steps the sync drops because the edited graph deleted
///   them, re-kinded them away from a harness step, or gave them another
///   manual agent;
/// - `outside`: harness steps that would run outside the flow agent if saved
///   as edited: unassigned steps (the harness default) and steps naming another
///   agent.
///
/// A policy-assigned step whose `agent` was cleared appears in `outside` and
/// is restored by [`sync_policy_to_flow`], not removed from the policy.
pub fn policy_delta(policy: &Policy, workflow: &Workflow) -> PolicyDelta {
    let agent = policy.agent.as_str();
    let assigned = |id: &str| policy.steps.iter().any(|step| step == id);
    let mut add = Vec::new();
    let mut outside = Vec::new();

    for step in &workflow.steps {
        if step.kind != StepKind::Harness {
            continue;
        }
        match step.declared_agent() {
            Some(name) if name == agent => {
                if !assigned(&step.id) {
                    add.push(step.id.clone());
                }
            }
            Some(other) => {
                outside.push(OutsideStep {
                    step: step.id.clone(),
                    reason: OutsideReason::ManualAgent(other.to_owned()),
                });
            }
            None => {
                if !assigned(&step.id) {
                    add.push(step.id.clone());
                }
                outside.push(OutsideStep {
                    step: step.id.clone(),
                    reason: OutsideReason::Unassigned,
                });
            }
        }
    }

    let mut remove = Vec::new();
    for id in &policy.steps {
        match workflow.steps.iter().find(|step| step.id == *id) {
            None => remove.push(id.clone()),
            Some(step) if step.kind != StepKind::Harness => remove.push(id.clone()),
            Some(step) => match step.declared_agent() {
                Some(name) if name != agent => remove.push(id.clone()),
                _ => {}
            },
        }
    }

    PolicyDelta {
        agent: policy.agent.clone(),
        add,
        remove,
        outside,
    }
}

/// The graph and policy an explicit **Update policy to match flow** would save.
///
/// The graph keeps any manual agent a person picked for a step outside the
/// flow agent; unassigned and flow-agent steps join the flow agent; the policy
/// gains the joining steps and drops the ones that left. Both are validated
/// together before they are returned, so the caller never writes a pair the
/// engine would refuse. Syncing a policy that would assign no steps (for
/// example the flow's last harness step was removed) is refused with the
/// reason; **Remove isolation** is the resolution for that case.
///
/// # Errors
///
/// [`Error::Flow`] or [`Error::Workflow`] when the synced pair would not be
/// valid.
pub fn sync_policy_to_flow(policy: &Policy, workflow: &Workflow) -> Result<(Workflow, Policy)> {
    let delta = policy_delta(policy, workflow);
    let joining: BTreeSet<&str> = delta
        .add
        .iter()
        .map(String::as_str)
        .chain(
            delta
                .outside
                .iter()
                .filter(|entry| matches!(entry.reason, OutsideReason::Unassigned))
                .map(|entry| entry.step.as_str()),
        )
        .collect();
    let leaving: BTreeSet<&str> = delta.remove.iter().map(String::as_str).collect();

    let mut next_workflow = workflow.clone();
    for step in &mut next_workflow.steps {
        if step.kind == StepKind::Harness && joining.contains(step.id.as_str()) {
            step.agent = Some(policy.agent.clone());
        }
    }

    let mut next_policy = policy.clone();
    next_policy
        .steps
        .retain(|step| !leaving.contains(step.as_str()));
    for id in &delta.add {
        if !next_policy.steps.iter().any(|existing| existing == id) {
            next_policy.steps.push(id.clone());
        }
    }

    next_workflow.validate()?;
    next_policy.validate(&next_workflow, &next_workflow.name)?;
    Ok((next_workflow, next_policy))
}

/// A read-only warning that a flow's harness steps would fall back to the
/// harness default agent on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FallbackWarning {
    /// The harness step ids assigned to the flow agent that would run as the
    /// harness default instead.
    pub steps: Vec<String>,
    /// Why the flow agent would not run them.
    pub reason: String,
    /// What a person can do about it before starting the run.
    pub fix: String,
}

/// Whether a session started now would fall back to the harness default agent
/// for the steps `policy` assigns, without touching the machine.
///
/// This is the read-only pre-session check: it reports the same conditions
/// that make dispatch fall back — the agent has not been approved on this
/// machine, or the install plan cannot be built (`plan` fails or would install
/// no harness definition at all). It never approves, materializes or writes
/// anything. `None` means the agent is approved and its plan can install it.
pub fn pre_session_fallback(policy: &Policy, repo_root: &Path) -> Option<FallbackWarning> {
    pre_session_fallback_with_env(policy, repo_root, &materialize::MachineEnv::local())
}

/// [`pre_session_fallback`] against an explicit machine environment.
///
/// Probe and preflight code paths use this to avoid touching the real machine.
pub fn pre_session_fallback_with_env(
    policy: &Policy,
    repo_root: &Path,
    env: &materialize::MachineEnv,
) -> Option<FallbackWarning> {
    if policy.steps.is_empty() {
        return None;
    }
    let steps = policy.steps.clone();
    let install_fix = format!(
        "Install the flow's agent `{}` on this machine from Agent isolation (Install), fix the \
         policy or machine problem above, or remove isolation.",
        policy.agent
    );
    if !materialize::is_approved(env, &policy.agent) {
        let declined = materialize::is_declined(env, &policy.agent);
        let reason = if declined {
            format!(
                "this machine has declined the flow's agent `{}`; its harness step(s) would run \
                 as the harness's default agent instead",
                policy.agent
            )
        } else {
            format!(
                "this machine has not approved the flow's agent `{}`; its harness step(s) would \
                 run as the harness's default agent instead",
                policy.agent
            )
        };
        return Some(FallbackWarning {
            steps,
            reason,
            fix: install_fix,
        });
    }
    match materialize::plan(policy, repo_root, env) {
        Err(error) => Some(FallbackWarning {
            steps,
            reason: format!(
                "the install plan for the flow's agent `{}` fails ({error}); its harness step(s) \
                 would run as the harness's default agent instead",
                policy.agent
            ),
            fix: install_fix,
        }),
        Ok(plan) if plan.opencode.is_none() && plan.dsh.is_none() => Some(FallbackWarning {
            steps,
            reason: format!(
                "the install plan for the flow's agent `{}` would install no harness definition \
                 on this machine ({}); its harness step(s) would run as the harness's default \
                 agent instead",
                policy.agent,
                plan.caveats.join("; ")
            ),
            fix: install_fix,
        }),
        Ok(plan) if plan.dsh.is_some() && !command_on_path("dsh") => Some(FallbackWarning {
            steps,
            reason: format!(
                "the DSH install command `dsh` is not on PATH, so the install plan for the \
                 flow's agent `{}` cannot run; its harness step(s) would run as the harness's \
                 default agent instead",
                policy.agent
            ),
            fix: install_fix,
        }),
        Ok(_) => None,
    }
}

/// Whether an executable named `name` is on `PATH`; read-only and side-effect
/// free, so the pre-session check can predict a missing install command without
/// running it.
fn command_on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    let file = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    std::env::split_paths(&path).any(|folder| {
        folder
            .join(&file)
            .metadata()
            .is_ok_and(|metadata| metadata.is_file())
    })
}

/// The pre-session fallback warning for an issue folder's pinned flow and
/// pinned policy.
///
/// Reads `<issue>/workflow.toml` and `<issue>/agents/<agent>.toml` without
/// changing either. A missing pin, a broken/unreadable pin, or a policy that
/// does not match its pinned flow returns `None`: those runs are refused by
/// `prepare`, not silently fallen back.
pub fn pre_session_fallback_for_issue(issue: &Path) -> Option<FallbackWarning> {
    pre_session_fallback_for_issue_with_env(issue, &materialize::MachineEnv::local())
}

/// [`pre_session_fallback_for_issue`] against an explicit machine environment.
pub fn pre_session_fallback_for_issue_with_env(
    issue: &Path,
    env: &materialize::MachineEnv,
) -> Option<FallbackWarning> {
    let workflow = Workflow::read(layout::pinned_workflow(issue)).ok()?;
    let policy = read_one_pinned_policy(issue)?;
    if policy.validate(&workflow, &workflow.name).is_err() {
        return None;
    }
    let repo_root = repository_root_for_issue(issue);
    pre_session_fallback_with_env(&policy, &repo_root, env)
}

/// Read the single pinned policy beside an issue's pinned workflow, if one is
/// present and valid. Multiple policies or a broken one are a `prepare`
/// refusal, not a fallback condition.
fn read_one_pinned_policy(issue: &Path) -> Option<Policy> {
    let folder = layout::pinned_agents_dir(issue);
    let entries = fs::read_dir(&folder).ok()?;
    let mut policies = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.ends_with(".toml") {
            continue;
        }
        let policy = Policy::read(&path).ok()?;
        if path.file_stem().and_then(|stem| stem.to_str()) != Some(policy.agent.as_str()) {
            return None;
        }
        policies.push(policy);
    }
    match policies.as_slice() {
        [policy] => Some(policy.clone()),
        _ => None,
    }
}

/// The repository root an issue folder belongs to: the nearest ancestor with
/// a `.flow` folder or a `.git` entry, or the repository above `.scratch`.
fn repository_root_for_issue(issue: &Path) -> PathBuf {
    for ancestor in issue.ancestors().skip(1) {
        if layout::dir(ancestor).is_dir() || ancestor.join(".git").exists() {
            return ancestor.to_path_buf();
        }
        if ancestor.file_name().and_then(|name| name.to_str()) == Some(".scratch")
            && let Some(repo) = ancestor.parent()
        {
            return repo.to_path_buf();
        }
    }
    issue.to_path_buf()
}

/// A lowercase `[a-z0-9]` slug with single hyphens, or `fallback` when the
/// text has no usable character.
fn slug(text: &str, fallback: &str) -> String {
    let mut slug = String::new();
    let mut pending_hyphen = false;
    for character in text.chars() {
        if character.is_ascii_alphanumeric() {
            if pending_hyphen && !slug.is_empty() {
                slug.push('-');
            }
            slug.push(character.to_ascii_lowercase());
            pending_hyphen = false;
        } else {
            pending_hyphen = true;
        }
    }
    if slug.is_empty() {
        fallback.to_owned()
    } else {
        slug
    }
}

/// Split the id budget between the repository and flow slugs, keeping the
/// flow whole when it can fit and shortening the longer one otherwise.
fn fit_slugs(repo: &str, flow: &str, budget: usize) -> (String, String) {
    let mut repo_cap = REPO_SLUG_MAX.min(budget);
    let mut flow_cap = budget.saturating_sub(repo_cap);
    if flow.len() > flow_cap {
        flow_cap = flow.len().min(budget.saturating_sub(1));
        repo_cap = budget - flow_cap;
    }
    (
        truncate_slug(repo, repo_cap, "repo"),
        truncate_slug(flow, flow_cap, "flow"),
    )
}

fn truncate_slug(slug: &str, max: usize, fallback: &str) -> String {
    if slug.len() <= max {
        return slug.to_owned();
    }
    let cut = slug[..max].trim_end_matches('-');
    if cut.is_empty() {
        fallback.to_owned()
    } else {
        cut.to_owned()
    }
}

/// FNV-1a, 64-bit: a small, dependency-free stable hash for ids and policy
/// content.
fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Add a new flow together with its agent policy.
///
/// The flow is created by [`flows::create_flow`] (the first flow in the
/// legacy slot, later ones named) at revision 1; the policy is written beside
/// it at revision 1. The policy is validated against the flow before anything
/// is written. If the policy file cannot be written, the newly created flow
/// file is removed again; if a policy file already exists at the agent's path
/// the flow is not created.
///
/// # Errors
///
/// The validation error, [`Error::Flow`] for an existing flow or policy, and
/// [`Error::Io`] for a filesystem failure.
pub fn create_flow_with_policy(
    repo_root: impl AsRef<Path>,
    workflow: &Workflow,
    policy: &Policy,
) -> Result<CreatedPolicyFlow> {
    let repo_root = repo_root.as_ref();
    workflow.validate()?;
    policy.validate(workflow, &workflow.name)?;

    let path = policy_path(repo_root, &policy.agent);
    if path.exists() {
        return Err(Error::Flow(format!(
            "an agent policy for `{}` already exists at {}",
            policy.agent,
            path.display()
        )));
    }
    let flow = flows::create_flow(repo_root, workflow)?;
    let mut saved = policy.clone();
    saved.revision = flow.workflow.revision;
    if let Err(error) = write_new_policy(&path, &saved) {
        let _ = fs::remove_file(&flow.path);
        return Err(error);
    }
    Ok(CreatedPolicyFlow {
        flow,
        policy: saved,
    })
}

/// Write a policy at a path that must not exist yet: a complete temporary
/// file is hard-linked into place, so two creators cannot overwrite each
/// other or leave a partial file behind.
fn write_new_policy(path: &Path, policy: &Policy) -> Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);

    let text = policy.to_toml()?;
    let Some(name) = path.file_name() else {
        return Err(Error::Flow(format!(
            "cannot create the agent policy for `{}`: {} has no file name",
            policy.agent,
            path.display()
        )));
    };
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|error| Error::io(parent, error))?;
    let temporary = parent.join(format!(
        ".{}.tmp.{}.{}",
        name.to_string_lossy(),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    if let Err(error) = fs::write(&temporary, text) {
        let _ = fs::remove_file(&temporary);
        return Err(Error::io(&temporary, error));
    }
    let claimed = fs::hard_link(&temporary, path);
    let _ = fs::remove_file(&temporary);
    match claimed {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(Error::Flow(format!(
                "an agent policy for `{}` already exists at {}",
                policy.agent,
                path.display()
            )))
        }
        Err(error) => Err(Error::Flow(format!(
            "cannot write the agent policy for `{}` at {}: {error}",
            policy.agent,
            path.display()
        ))),
    }
}

/// Remove a flow's agent policy and clear its agent from the flow's steps,
/// bumping the flow revision.
///
/// The caller's graph must be based on the file's current revision. The policy
/// file is removed first and restored if the flow write fails, so a failed
/// removal never leaves a policy without its flow assignment.
///
/// # Errors
///
/// [`Error::Flow`] when the flow has no policy for `agent` or the policy
/// belongs to another agent or flow, [`Error::Workflow`] when the file changed
/// on disk, and [`Error::Io`] for a filesystem failure.
pub fn remove_policy_and_flow(
    repo_root: impl AsRef<Path>,
    flow: &FlowRef,
    workflow: &Workflow,
    agent: &str,
) -> Result<Workflow> {
    let repo_root = repo_root.as_ref();
    let flow_id = match flow {
        FlowRef::Legacy => workflow.name.clone(),
        FlowRef::Named(id) if id == &workflow.name => id.clone(),
        FlowRef::Named(id) => {
            return Err(Error::Flow(format!(
                "flow file `{id}` cannot hold workflow `{}`; a named flow's name must equal its \
                 id",
                workflow.name
            )));
        }
    };
    let flow_file = flows::flow_path(repo_root, flow);
    let current = Workflow::read(&flow_file)?;
    if current.revision != workflow.revision {
        return Err(Error::Workflow(format!(
            "{}: the file changed on disk; reload before saving",
            flow_file.display()
        )));
    }
    let policy_file = policy_path(repo_root, agent);
    let previous = match fs::read(&policy_file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::Flow(format!(
                "flow `{flow_id}` has no agent policy at {}",
                policy_file.display()
            )));
        }
        Err(error) => return Err(Error::io(&policy_file, error)),
    };
    let policy = Policy::parse(&String::from_utf8_lossy(&previous))?;
    if policy.flow != flow_id || policy.agent != agent {
        return Err(Error::Flow(format!(
            "agent policy at {} belongs to agent `{}` of flow `{}`, not `{agent}` of `{flow_id}`",
            policy_file.display(),
            policy.agent,
            policy.flow
        )));
    }
    let mut next = workflow.clone();
    clear_flow_agent(&mut next, agent);
    next.revision = current.revision.saturating_add(1);
    next.validate()?;
    fs::remove_file(&policy_file).map_err(|error| Error::io(&policy_file, error))?;
    if let Err(error) = next.write(&flow_file) {
        let _ = fs::write(&policy_file, &previous);
        return Err(error);
    }
    Ok(next)
}

/// Save a flow and its agent policy together, bumping both revisions.
///
/// `flow` is the slot the flow occupies and `workflow` is the graph with the
/// assigned steps already naming `policy.agent`; its `revision` is the base
/// this save expects on disk. The policy's revision is overwritten with the
/// flow's new revision. When neither the graph nor the policy content changed,
/// nothing is written and the files on disk are returned as they are.
///
/// If the flow write fails after the policy was written, the previous policy
/// bytes are restored (or a newly created policy file is removed).
///
/// # Errors
///
/// The validation error, [`Error::Workflow`] when the file changed on disk
/// since it was read ("reload before saving"), [`Error::Flow`] when another
/// policy already claims the flow, and [`Error::Io`] for a filesystem
/// failure.
pub fn save_policy_and_flow(
    repo_root: impl AsRef<Path>,
    flow: &FlowRef,
    workflow: &Workflow,
    policy: &Policy,
) -> Result<SavedPolicyFlow> {
    let repo_root = repo_root.as_ref();
    workflow.validate()?;
    let flow_id = match flow {
        FlowRef::Legacy => workflow.name.clone(),
        FlowRef::Named(id) if id == &workflow.name => id.clone(),
        FlowRef::Named(id) => {
            return Err(Error::Flow(format!(
                "flow file `{id}` cannot hold workflow `{}`; a named flow's name must equal its \
                 id",
                workflow.name
            )));
        }
    };
    policy.validate(workflow, &flow_id)?;

    let flow_file = flows::flow_path(repo_root, flow);
    let current = match Workflow::read(&flow_file) {
        Ok(current) => Some(current),
        Err(_) if !flow_file.exists() => None,
        Err(error) => return Err(error),
    };

    let policy_file = policy_path(repo_root, &policy.agent);
    let current_policy = match fs::read_to_string(&policy_file) {
        Ok(text) => Some(Policy::parse(&text).map_err(|error| match error {
            Error::Flow(reason) => Error::Flow(format!("{}: {reason}", policy_file.display())),
            other => other,
        })?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(Error::io(&policy_file, error)),
    };
    if let Some(current_policy) = &current_policy
        && current_policy.flow != flow_id
    {
        return Err(Error::Flow(format!(
            "agent policy at {} belongs to flow `{}`, not `{flow_id}`; choose another agent id",
            policy_file.display(),
            current_policy.flow
        )));
    }
    let Some(current) = current else {
        // The editor's first save of a fresh flow creates its file at the
        // graph's next revision, the same rule `Workflow::save` uses when the
        // file does not exist yet. A policy already at this agent's path is
        // never overwritten by a new flow.
        if current_policy.is_some() {
            return Err(Error::Flow(format!(
                "an agent policy for `{}` already exists at {}",
                policy.agent,
                policy_file.display()
            )));
        }
        ensure_no_other_policy(repo_root, &flow_id, &policy_file)?;
        let revision = workflow.revision.saturating_add(1);
        let mut next_workflow = workflow.clone();
        next_workflow.revision = revision;
        let mut next_policy = policy.clone();
        next_policy.revision = revision;
        let text = next_policy.to_toml()?;
        crate::artifact::write_atomic(&policy_file, &text)?;
        if let Err(error) = next_workflow.write(&flow_file) {
            let _ = fs::remove_file(&policy_file);
            return Err(error);
        }
        return Ok(SavedPolicyFlow {
            workflow: next_workflow,
            policy: next_policy,
        });
    };
    let flow_changed = !same_graph_content(&current, workflow);
    let policy_changed = !current_policy
        .as_ref()
        .is_some_and(|current| current.content_hash() == policy.content_hash());
    if !flow_changed && !policy_changed {
        return Ok(SavedPolicyFlow {
            workflow: current,
            policy: current_policy.unwrap_or_else(|| policy.clone()),
        });
    }
    if current.revision != workflow.revision {
        return Err(Error::Workflow(format!(
            "{}: the file changed on disk; reload before saving",
            flow_file.display()
        )));
    }
    ensure_no_other_policy(repo_root, &flow_id, &policy_file)?;

    let revision = current.revision.saturating_add(1);
    let mut next_workflow = workflow.clone();
    next_workflow.revision = revision;
    let mut next_policy = policy.clone();
    next_policy.revision = revision;

    let previous_policy = fs::read(&policy_file).ok();
    let text = next_policy.to_toml()?;
    crate::artifact::write_atomic(&policy_file, &text)?;
    if let Err(error) = next_workflow.write(&flow_file) {
        match &previous_policy {
            Some(previous) => {
                let _ = fs::write(&policy_file, previous);
            }
            None => {
                let _ = fs::remove_file(&policy_file);
            }
        }
        return Err(error);
    }
    Ok(SavedPolicyFlow {
        workflow: next_workflow,
        policy: next_policy,
    })
}

/// Whether two graphs carry the same content, ignoring the revision.
fn same_graph_content(left: &Workflow, right: &Workflow) -> bool {
    let mut left = left.clone();
    let mut right = right.clone();
    left.revision = 0;
    right.revision = 0;
    left == right
}

/// Refuse a save that would leave a second policy claiming the same flow.
fn ensure_no_other_policy(repo_root: &Path, flow_id: &str, policy_file: &Path) -> Result<()> {
    let folder = layout::agents_dir(repo_root);
    let Ok(entries) = fs::read_dir(&folder) else {
        return Ok(());
    };
    for item in entries.flatten() {
        let path = item.path();
        if path.as_path() == policy_file || path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.ends_with(".toml") {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(other) = Policy::parse(&text) else {
            continue;
        };
        if other.flow == flow_id {
            return Err(Error::Flow(format!(
                "flow `{flow_id}` already has an agent policy at {}; remove it before saving \
                 another",
                path.display()
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flows::{FlowRef, FlowSet, create_flow};
    use crate::graph::Workflow;
    use crate::layout;
    use crate::test_support::TempDir;
    use std::fs;
    use std::path::Path;

    const AGENT: &str = "warp-flow-demo-flow-7f3a01";
    const OTHER_AGENT: &str = "warp-flow-demo-flow-7f3a02";

    fn flow_with_agent(name: &str, agent: &str) -> Workflow {
        Workflow::parse(&format!(
            r#"schema = 3
name = "{name}"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
agent = "{agent}"

[[step]]
id = "review"
kind = "harness"
skill = "review"
agent = "{agent}"

[[step]]
id = "check"
kind = "gate"
command = "true"
depends_on = ["review"]
"#
        ))
        .expect("the test workflow parses")
    }

    fn policy_for(name: &str, agent: &str, steps: &[&str]) -> Policy {
        let mut policy = Policy::base(
            name,
            agent,
            steps.iter().map(|step| (*step).to_owned()).collect(),
        );
        policy.revision = 1;
        policy
    }

    fn write_policy(root: &Path, agent: &str, policy: &Policy) -> std::path::PathBuf {
        let path = policy_path(root, agent);
        fs::create_dir_all(path.parent().expect("the agents folder")).expect("agents folder");
        fs::write(&path, policy.to_toml().expect("policy toml")).expect("write the policy");
        path
    }

    #[test]
    fn a_new_agent_id_is_stable_valid_and_specific_to_its_flow() {
        let dir = TempDir::new();
        let first = new_agent_id(dir.path(), "review");
        assert_eq!(first, new_agent_id(dir.path(), "review"));
        assert_ne!(first, new_agent_id(dir.path(), "build"));
        assert_ne!(first, new_agent_id("/tmp/another-repo", "review"));
        assert!(first.starts_with("warp-flow-"), "{first}");
        assert!(is_valid_agent_id(&first), "{first}");
        assert!(crate::graph::is_valid_agent_name(&first), "{first}");
        assert!(first.len() <= MAX_AGENT_ID_LEN, "{first}");
        let hash = first.rsplit('-').next().expect("a hash suffix");
        assert_eq!(hash.len(), 6, "{first}");
        assert!(hash.chars().all(|c| c.is_ascii_hexdigit()), "{first}");
    }

    #[test]
    fn a_long_repo_or_flow_name_is_shortened_but_keeps_the_hash() {
        let dir = TempDir::new();
        let long_repo = dir.path().join("R".repeat(80));
        fs::create_dir_all(&long_repo).expect("long repo dir");
        let long_flow = "f".repeat(48);
        let id = new_agent_id(&long_repo, &long_flow);
        assert!(id.len() <= MAX_AGENT_ID_LEN, "{} chars: {id}", id.len());
        assert!(is_valid_agent_id(&id), "{id}");
        assert!(!id.contains("--"), "{id}");
        let hash = id.rsplit('-').next().expect("a hash suffix");
        assert_eq!(hash.len(), 6, "{id}");
        assert!(hash.chars().all(|c| c.is_ascii_hexdigit()), "{id}");
        let other_repo = dir.path().join("S".repeat(80));
        fs::create_dir_all(&other_repo).expect("other long repo dir");
        assert_ne!(id, new_agent_id(&other_repo, &long_flow));
    }

    #[test]
    fn the_base_policy_is_denied_by_default_and_round_trips() {
        let policy = Policy::base(
            "example",
            AGENT,
            vec!["code".to_owned(), "review".to_owned()],
        );
        assert_eq!(policy.schema, SCHEMA);
        assert_eq!(policy.base, BASE);
        assert_eq!(policy.revision, 1);
        assert!(policy.skills.is_empty());
        assert_eq!(policy.capabilities, Capabilities::default());
        assert!(
            !policy.capabilities.web
                && !policy.capabilities.subagents
                && !policy.capabilities.workflow
                && !policy.capabilities.plan_mode
                && !policy.capabilities.plugins
                && !policy.capabilities.present
        );
        let text = policy.to_toml().expect("serializes");
        for expected in [
            r#"base = "warp-flow@1""#,
            "[capabilities]",
            "web = false",
            "skills = []",
        ] {
            assert!(text.contains(expected), "{expected} missing:\n{text}");
        }
        assert_eq!(Policy::parse(&text).expect("parses"), policy);
    }

    #[test]
    fn a_policy_refuses_unknown_keys_and_an_unknown_capability() {
        let policy = policy_for("example", AGENT, &["code"]);
        let text = policy.to_toml().expect("serializes");
        let extra = text.replace("schema = 1", "schema = 1\nunknown = true");
        assert!(Policy::parse(&extra).is_err());
        let capability = text.replace("web = false", "web = false\ninternet = true");
        assert!(Policy::parse(&capability).is_err());
    }

    #[test]
    fn policy_validation_refuses_a_bad_shape() {
        let workflow = flow_with_agent("example", AGENT);
        let valid = policy_for("example", AGENT, &["code", "review"]);
        valid.validate(&workflow, "example").expect("valid");

        let cases: Vec<(&str, Box<dyn Fn(&mut Policy)>)> = vec![
            ("schema", Box::new(|policy| policy.schema = 2)),
            (
                "agent id",
                Box::new(|policy| policy.agent = "build".to_owned()),
            ),
            (
                "agent id",
                Box::new(|policy| policy.agent = "warp-flow-UPPER-7f3a01".to_owned()),
            ),
            (
                "base",
                Box::new(|policy| policy.base = "warp-flow@9".to_owned()),
            ),
            ("revision", Box::new(|policy| policy.revision = 0)),
            ("step", Box::new(|policy| policy.steps.clear())),
            (
                "step",
                Box::new(|policy| policy.steps = vec!["code".to_owned(), "code".to_owned()]),
            ),
            (
                "skill",
                Box::new(|policy| policy.skills = vec!["Bad_Skill".to_owned()]),
            ),
            (
                "skill",
                Box::new(|policy| {
                    policy.skills = vec!["alpha".to_owned(), "alpha".to_owned()];
                }),
            ),
        ];
        for (needle, change) in cases {
            let mut policy = valid.clone();
            change(&mut policy);
            let error = policy
                .validate(&workflow, "example")
                .expect_err("an invalid policy is refused");
            assert!(error.to_string().contains(needle), "{needle}: {error}");
        }
    }

    #[test]
    fn a_skill_allowlist_may_be_a_single_wildcard() {
        let workflow = flow_with_agent("example", AGENT);
        let mut policy = policy_for("example", AGENT, &["code", "review"]);
        policy.skills = vec!["*".to_owned()];
        policy
            .validate(&workflow, "example")
            .expect("a single wildcard allows every installed skill");
        policy.skills = vec!["*".to_owned(), "alpha".to_owned()];
        let error = policy
            .validate(&workflow, "example")
            .expect_err("a wildcard beside named skills is refused");
        assert!(
            error.to_string().contains("alongside named skills"),
            "{error}"
        );
        policy.skills = vec!["alpha".to_owned()];
        policy
            .validate(&workflow, "example")
            .expect("an explicit allowlist is still accepted");
    }

    #[test]
    fn a_policy_must_name_the_flow_it_is_filed_under() {
        let workflow = flow_with_agent("example", AGENT);
        let policy = policy_for("other", AGENT, &["code", "review"]);
        let error = policy
            .validate(&workflow, "example")
            .expect_err("a policy names its flow");
        let text = error.to_string();
        assert!(text.contains("other") && text.contains("example"), "{text}");
    }

    #[test]
    fn a_policy_and_the_flow_steps_must_assign_the_same_steps() {
        let workflow = flow_with_agent("example", AGENT);

        let mut no_agent = flow_with_agent("example", AGENT);
        no_agent.steps[0].agent = None;
        let error = policy_for("example", AGENT, &["code"])
            .validate(&no_agent, "example")
            .expect_err("assigned without an agent");
        assert!(
            error.to_string().contains("`code`") && error.to_string().contains(AGENT),
            "{error}"
        );

        let mut other_agent = flow_with_agent("example", AGENT);
        other_agent.steps[0].agent = Some("other".to_owned());
        let error = policy_for("example", AGENT, &["code"])
            .validate(&other_agent, "example")
            .expect_err("assigned to another agent");
        assert!(
            error.to_string().contains("`code`") && error.to_string().contains("other"),
            "{error}"
        );

        let error = policy_for("example", AGENT, &["code"])
            .validate(&workflow, "example")
            .expect_err("the flow names this agent on an unassigned step");
        assert!(error.to_string().contains("`review`"), "{error}");

        let error = policy_for("example", AGENT, &["check"])
            .validate(&workflow, "example")
            .expect_err("a gate step cannot run an agent");
        assert!(
            error.to_string().contains("`check`")
                && error.to_string().contains("not a harness step"),
            "{error}"
        );

        let error = policy_for("example", AGENT, &["missing"])
            .validate(&workflow, "example")
            .expect_err("an unknown step");
        assert!(error.to_string().contains("`missing`"), "{error}");

        let mut with_manual = flow_with_agent("example", AGENT);
        with_manual.steps[1].agent = Some("other".to_owned());
        policy_for("example", AGENT, &["code"])
            .validate(&with_manual, "example")
            .expect("the review step keeps its own agent");
    }

    #[test]
    fn the_content_hash_ignores_revision_and_tracks_the_policy() {
        let policy = policy_for("example", AGENT, &["code", "review"]);
        let mut bumped = policy.clone();
        bumped.revision = 7;
        assert_eq!(policy.content_hash(), bumped.content_hash());
        let mut web = policy.clone();
        web.capabilities.web = true;
        assert_ne!(policy.content_hash(), web.content_hash());
        let mut skills = policy.clone();
        skills.skills = vec!["alpha".to_owned()];
        assert_ne!(policy.content_hash(), skills.content_hash());
        let mut steps = policy.clone();
        steps.steps = vec!["code".to_owned()];
        assert_ne!(policy.content_hash(), steps.content_hash());
        let hash = policy.content_hash();
        assert_eq!(hash.len(), 16, "{hash}");
        assert!(hash.chars().all(|c| c.is_ascii_hexdigit()), "{hash}");
    }

    #[test]
    fn agent_ids_follow_the_flow_agent_grammar() {
        let dir = TempDir::new();
        let valid = new_agent_id(dir.path(), "review");
        for id in [valid.as_str(), "warp-flow-warp-notes-example-7f3a01"] {
            assert!(is_valid_agent_id(id), "{id}");
        }
        for id in [
            "",
            "build",
            "warp-flow-",
            "warp-flow-demo",
            "warp-flow-demo-12345",
            "warp-flow-demo-1234567",
            "warp-flow-demo-ABCDEF",
            "warp-flow-demo-7f3a0g",
            "warp-flow-demo/x-7f3a01",
            "warp-flow--7f3a01",
            "warp-flow-Demo-7f3a01",
            "WARP-FLOW-demo-7f3a01",
            &format!("warp-flow-{}-7f3a01", "a".repeat(60)),
        ] {
            assert!(!is_valid_agent_id(id), "{id}");
        }
    }

    #[test]
    fn skill_names_are_kebab_case() {
        for name in ["alpha", "my-skill", "skill-2"] {
            assert!(is_valid_skill_name(name), "{name}");
        }
        for name in [
            "",
            "Alpha",
            "my_skill",
            "my--skill",
            "-skill",
            "skill-",
            "skill name",
            "skill.name",
        ] {
            assert!(!is_valid_skill_name(name), "{name}");
        }
    }

    #[test]
    fn discovery_attaches_the_policy_to_its_flow() {
        let dir = TempDir::new();
        create_flow(dir.path(), &flow_with_agent("example", AGENT)).expect("create the flow");
        write_policy(
            dir.path(),
            AGENT,
            &policy_for("example", AGENT, &["code", "review"]),
        );

        let set = FlowSet::discover(dir.path()).expect("discover");
        assert!(
            set.policy_problems().is_empty(),
            "{:?}",
            set.policy_problems()
        );
        let entry = set.flow("example").expect("the flow");
        assert!(entry.is_valid(), "{:?}", entry.problem);
        assert_eq!(
            entry.policy.as_ref().map(|policy| policy.agent.as_str()),
            Some(AGENT)
        );
        assert!(entry.policy_problem.is_none(), "{:?}", entry.policy_problem);
        let resolved = set.resolve(None).expect("resolve");
        assert_eq!(
            resolved.policy.map(|policy| policy.agent),
            Some(AGENT.to_owned())
        );
        assert_eq!(set.entries().len(), 1, "the agents folder is not a flow");
    }

    #[test]
    fn a_broken_policy_is_a_note_and_leaves_the_flow_usable() {
        let dir = TempDir::new();
        create_flow(dir.path(), &flow_with_agent("example", AGENT)).expect("create the flow");
        let file = policy_path(dir.path(), AGENT);
        fs::create_dir_all(file.parent().expect("the agents folder")).expect("agents folder");
        fs::write(&file, "not = [valid toml").expect("write the broken policy");

        let set = FlowSet::discover(dir.path()).expect("discover");
        let entry = set.flow("example").expect("the flow");
        assert!(entry.is_valid(), "a broken policy does not break the flow");
        assert!(entry.policy.is_none());
        assert!(
            set.policy_problems()
                .iter()
                .any(|problem| problem.contains("agent policy at")),
            "{:?}",
            set.policy_problems()
        );
        set.resolve(None).expect("the flow still resolves");
    }

    #[test]
    fn a_policy_that_drifts_from_the_flow_is_reported_on_that_flow() {
        let dir = TempDir::new();
        create_flow(dir.path(), &flow_with_agent("example", AGENT)).expect("create the flow");
        write_policy(dir.path(), AGENT, &policy_for("example", AGENT, &["code"]));

        let set = FlowSet::discover(dir.path()).expect("discover");
        let entry = set.flow("example").expect("the flow");
        assert!(entry.is_valid());
        assert!(entry.policy.is_none());
        let problem = entry.policy_problem.as_deref().expect("a policy note");
        assert!(
            problem.contains("`review`") && problem.contains(AGENT),
            "{problem}"
        );
    }

    #[test]
    fn a_policy_for_an_unknown_flow_is_a_repository_note() {
        let dir = TempDir::new();
        create_flow(dir.path(), &flow_with_agent("example", AGENT)).expect("create the flow");
        write_policy(
            dir.path(),
            OTHER_AGENT,
            &policy_for("ghost", OTHER_AGENT, &["code"]),
        );

        let set = FlowSet::discover(dir.path()).expect("discover");
        assert!(
            set.policy_problems()
                .iter()
                .any(|problem| problem.contains("ghost") && problem.contains("does not have")),
            "{:?}",
            set.policy_problems()
        );
        assert!(set.flow("ghost").is_none());
    }

    #[test]
    fn two_policies_cannot_claim_one_flow() {
        let dir = TempDir::new();
        create_flow(dir.path(), &flow_with_agent("example", AGENT)).expect("create the flow");
        write_policy(
            dir.path(),
            AGENT,
            &policy_for("example", AGENT, &["code", "review"]),
        );
        write_policy(
            dir.path(),
            OTHER_AGENT,
            &policy_for("example", OTHER_AGENT, &["code", "review"]),
        );

        let set = FlowSet::discover(dir.path()).expect("discover");
        let entry = set.flow("example").expect("the flow");
        assert!(entry.policy.is_none());
        let problem = entry.policy_problem.as_deref().expect("a duplicate note");
        assert!(problem.contains("two agent policies"), "{problem}");
    }

    #[test]
    fn a_policy_file_must_be_named_after_its_agent() {
        let dir = TempDir::new();
        create_flow(dir.path(), &flow_with_agent("example", AGENT)).expect("create the flow");
        let path = policy_path(dir.path(), OTHER_AGENT);
        fs::create_dir_all(path.parent().expect("the agents folder")).expect("agents folder");
        fs::write(
            &path,
            policy_for("example", AGENT, &["code", "review"])
                .to_toml()
                .expect("policy toml"),
        )
        .expect("write the policy");

        let set = FlowSet::discover(dir.path()).expect("discover");
        let entry = set.flow("example").expect("the flow");
        assert!(entry.policy.is_none());
        let problem = entry.policy_problem.as_deref().expect("a note");
        assert!(
            problem.contains("file name") && problem.contains(AGENT),
            "{problem}"
        );
    }

    #[test]
    fn a_new_flow_and_its_policy_are_created_together() {
        let dir = TempDir::new();
        let workflow = flow_with_agent("example", AGENT);
        let policy = policy_for("example", AGENT, &["code", "review"]);
        let created = create_flow_with_policy(dir.path(), &workflow, &policy).expect("create");

        assert_eq!(created.flow.source, FlowRef::Legacy);
        assert_eq!(created.flow.workflow.revision, 1);
        assert_eq!(created.policy.revision, 1);
        let on_disk = Workflow::read(&created.flow.path).expect("read the flow");
        assert_eq!(on_disk, created.flow.workflow);
        let on_disk_policy = Policy::read(policy_path(dir.path(), AGENT)).expect("read the policy");
        assert_eq!(on_disk_policy, created.policy);

        let set = FlowSet::discover(dir.path()).expect("discover");
        let resolved = set.resolve(None).expect("resolve");
        assert_eq!(
            resolved.policy.as_ref().map(|policy| policy.agent.as_str()),
            Some(AGENT)
        );
        assert!(set.policy_problems().is_empty());
    }

    #[test]
    fn saving_a_policy_bumps_the_flow_and_the_policy_together() {
        let dir = TempDir::new();
        let created = create_flow_with_policy(
            dir.path(),
            &flow_with_agent("example", AGENT),
            &policy_for("example", AGENT, &["code", "review"]),
        )
        .expect("create");
        let mut workflow = created.flow.workflow.clone();
        workflow.revision = 1;
        let mut policy = created.policy.clone();
        policy.capabilities.web = true;

        let saved =
            save_policy_and_flow(dir.path(), &FlowRef::Legacy, &workflow, &policy).expect("save");
        assert_eq!(saved.workflow.revision, 2);
        assert_eq!(saved.policy.revision, 2);
        assert!(saved.policy.capabilities.web);
        assert_eq!(
            Workflow::read(&created.flow.path).expect("flow").revision,
            2
        );
        let on_disk_policy = Policy::read(policy_path(dir.path(), AGENT)).expect("policy");
        assert_eq!(on_disk_policy.revision, 2);
        assert!(on_disk_policy.capabilities.web);

        let same =
            save_policy_and_flow(dir.path(), &FlowRef::Legacy, &saved.workflow, &saved.policy)
                .expect("a no-op save");
        assert_eq!(same.workflow.revision, 2);
        assert_eq!(same.policy.revision, 2);
        assert_eq!(
            Workflow::read(&created.flow.path).expect("flow").revision,
            2
        );
    }

    #[test]
    fn a_stale_flow_revision_refuses_the_save() {
        let dir = TempDir::new();
        let created = create_flow_with_policy(
            dir.path(),
            &flow_with_agent("example", AGENT),
            &policy_for("example", AGENT, &["code", "review"]),
        )
        .expect("create");
        let mut workflow = created.flow.workflow.clone();
        workflow.revision = 1;
        let mut policy = created.policy.clone();
        policy.capabilities.web = true;
        save_policy_and_flow(dir.path(), &FlowRef::Legacy, &workflow, &policy).expect("first save");

        let mut policy = created.policy.clone();
        policy.capabilities.subagents = true;
        let error = save_policy_and_flow(dir.path(), &FlowRef::Legacy, &workflow, &policy)
            .expect_err("a stale writer is refused");
        assert!(error.to_string().contains("changed on disk"), "{error}");
        assert_eq!(
            Workflow::read(&created.flow.path).expect("flow").revision,
            2
        );
        assert!(
            Policy::read(policy_path(dir.path(), AGENT))
                .expect("policy")
                .capabilities
                .web
        );
    }

    #[test]
    fn a_policy_that_cannot_be_written_takes_the_new_flow_with_it() {
        let dir = TempDir::new();
        let folder = layout::dir(dir.path());
        fs::create_dir_all(&folder).expect(".flow");
        fs::write(folder.join("agents"), "not a directory").expect("block the agents folder");
        let error = create_flow_with_policy(
            dir.path(),
            &flow_with_agent("example", AGENT),
            &policy_for("example", AGENT, &["code", "review"]),
        )
        .expect_err("the policy write fails");
        let _ = error;
        assert!(
            !layout::workflow_file(dir.path()).exists(),
            "the newly created flow is rolled back"
        );
    }

    #[test]
    fn a_new_flow_never_overwrites_an_existing_policy() {
        let dir = TempDir::new();
        let existing = write_policy(dir.path(), AGENT, &policy_for("old", AGENT, &["code"]));
        let error = create_flow_with_policy(
            dir.path(),
            &flow_with_agent("example", AGENT),
            &policy_for("example", AGENT, &["code", "review"]),
        )
        .expect_err("an existing policy is not overwritten");
        assert!(error.to_string().contains("already exists"), "{error}");
        assert!(!layout::workflow_file(dir.path()).exists());
        assert_eq!(
            fs::read_to_string(&existing).expect("the old policy"),
            policy_for("old", AGENT, &["code"]).to_toml().expect("toml")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_flow_write_restores_the_previous_policy() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new();
        let created = create_flow_with_policy(
            dir.path(),
            &flow_with_agent("example", AGENT),
            &policy_for("example", AGENT, &["code", "review"]),
        )
        .expect("create");
        let policy_file = policy_path(dir.path(), AGENT);
        let previous = fs::read(&policy_file).expect("old policy bytes");
        let flow_dir = layout::dir(dir.path());
        fs::set_permissions(&flow_dir, fs::Permissions::from_mode(0o555)).expect("read-only .flow");
        if fs::write(flow_dir.join(".probe"), "probe").is_ok() {
            let _ = fs::remove_file(flow_dir.join(".probe"));
            let _ = fs::set_permissions(&flow_dir, fs::Permissions::from_mode(0o755));
            return;
        }
        let mut workflow = created.flow.workflow.clone();
        workflow.revision = 1;
        let mut policy = created.policy.clone();
        policy.capabilities.web = true;
        let result = save_policy_and_flow(dir.path(), &FlowRef::Legacy, &workflow, &policy);
        fs::set_permissions(&flow_dir, fs::Permissions::from_mode(0o755))
            .expect("restore permissions");
        assert!(
            result.is_err(),
            "the flow write fails in a read-only folder"
        );
        assert_eq!(
            fs::read(&policy_file).expect("the restored policy"),
            previous,
            "the policy is restored"
        );
        assert_eq!(
            Workflow::read(&created.flow.path).expect("flow").revision,
            1
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_policy_write_leaves_the_flow_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new();
        let created = create_flow_with_policy(
            dir.path(),
            &flow_with_agent("example", AGENT),
            &policy_for("example", AGENT, &["code", "review"]),
        )
        .expect("create");
        let agents = layout::agents_dir(dir.path());
        fs::set_permissions(&agents, fs::Permissions::from_mode(0o555))
            .expect("read-only agents folder");
        if fs::write(agents.join(".probe"), "probe").is_ok() {
            let _ = fs::remove_file(agents.join(".probe"));
            let _ = fs::set_permissions(&agents, fs::Permissions::from_mode(0o755));
            return;
        }
        let mut workflow = created.flow.workflow.clone();
        workflow.revision = 1;
        let mut policy = created.policy.clone();
        policy.capabilities.web = true;
        let result = save_policy_and_flow(dir.path(), &FlowRef::Legacy, &workflow, &policy);
        fs::set_permissions(&agents, fs::Permissions::from_mode(0o755)).expect("restore");
        assert!(
            result.is_err(),
            "the policy write fails in a read-only folder"
        );
        let on_disk = Workflow::read(&created.flow.path).expect("flow");
        assert_eq!(on_disk.revision, 1, "the flow is not bumped");
        let on_disk_policy = Policy::read(policy_path(dir.path(), AGENT)).expect("policy");
        assert_eq!(on_disk_policy.revision, 1);
        assert!(!on_disk_policy.capabilities.web);
    }

    #[test]
    fn a_proposed_policy_assigns_every_harness_step() {
        let dir = TempDir::new();
        let mut workflow = Workflow::parse(
            r#"schema = 3
name = "example"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"

[[step]]
id = "review"
kind = "harness"
skill = "review"

[[step]]
id = "check"
kind = "gate"
command = "true"
"#,
        )
        .expect("the workflow parses");
        let policy = propose_policy(dir.path(), &workflow).expect("a harness flow gets a policy");
        assert_eq!(policy.flow, "example");
        assert_eq!(policy.steps, vec!["code".to_owned(), "review".to_owned()]);
        assert!(is_valid_agent_id(&policy.agent), "{}", policy.agent);
        assert_eq!(policy.revision, 1);
        assert_eq!(policy.skills, vec!["*".to_owned()]);
        assert!(!policy.capabilities.web);
        assign_flow_agent(&mut workflow, &policy);
        assert_eq!(
            workflow.steps[0].agent.as_deref(),
            Some(policy.agent.as_str())
        );
        assert_eq!(
            workflow.steps[1].agent.as_deref(),
            Some(policy.agent.as_str())
        );
        assert_eq!(workflow.steps[2].agent, None);
        policy
            .validate(&workflow, "example")
            .expect("the assigned graph matches");

        let only_gate = Workflow::parse(
            r#"schema = 3
name = "gates"
revision = 1

[[step]]
id = "check"
kind = "gate"
command = "true"
"#,
        )
        .expect("the gate-only workflow parses");
        assert!(propose_policy(dir.path(), &only_gate).is_none());
        clear_flow_agent(&mut workflow, &policy.agent);
        assert!(workflow.steps.iter().all(|step| step.agent.is_none()));
    }

    #[test]
    fn saving_a_policy_for_a_missing_flow_creates_it_at_the_next_revision() {
        let dir = TempDir::new();
        let workflow = flow_with_agent("example", AGENT);
        let policy = policy_for("example", AGENT, &["code", "review"]);
        let saved = save_policy_and_flow(dir.path(), &FlowRef::Legacy, &workflow, &policy)
            .expect("creates");
        assert_eq!(
            saved.workflow.revision, 2,
            "a missing file is written at the graph's next revision"
        );
        assert_eq!(saved.policy.revision, 2);
        let on_disk = Workflow::read(layout::workflow_file(dir.path())).expect("the flow");
        assert_eq!(on_disk.revision, 2);
        let on_disk_policy = Policy::read(policy_path(dir.path(), AGENT)).expect("the policy");
        assert_eq!(on_disk_policy.revision, 2);
        let set = FlowSet::discover(dir.path()).expect("discover");
        assert_eq!(
            set.resolve(None)
                .expect("resolve")
                .policy
                .expect("the policy attaches")
                .revision,
            2
        );

        let same =
            save_policy_and_flow(dir.path(), &FlowRef::Legacy, &saved.workflow, &saved.policy)
                .expect("a no-op save");
        assert_eq!(same.workflow.revision, 2);

        // A new flow never overwrites a policy already at the agent's path.
        let other = TempDir::new();
        write_policy(
            other.path(),
            AGENT,
            &policy_for("example", AGENT, &["code", "review"]),
        );
        let error = save_policy_and_flow(other.path(), &FlowRef::Legacy, &workflow, &policy)
            .expect_err("an existing policy is not overwritten");
        assert!(error.to_string().contains("already exists"), "{error}");
        assert!(!layout::workflow_file(other.path()).exists());
    }

    #[test]
    fn removing_a_policy_clears_the_agent_and_bumps_the_flow() {
        let dir = TempDir::new();
        let created = create_flow_with_policy(
            dir.path(),
            &flow_with_agent("example", AGENT),
            &policy_for("example", AGENT, &["code", "review"]),
        )
        .expect("create");
        let mut workflow = created.flow.workflow.clone();
        workflow.revision = 1;
        let removed = remove_policy_and_flow(dir.path(), &FlowRef::Legacy, &workflow, AGENT)
            .expect("removes");
        assert_eq!(removed.revision, 2);
        assert!(removed.steps.iter().all(|step| step.agent.is_none()));
        assert!(!policy_path(dir.path(), AGENT).exists());
        let set = FlowSet::discover(dir.path()).expect("discover");
        let resolved = set.resolve(None).expect("resolve");
        assert!(resolved.policy.is_none());
        assert_eq!(resolved.workflow.revision, 2);

        let error = remove_policy_and_flow(dir.path(), &FlowRef::Legacy, &workflow, AGENT)
            .expect_err("a stale base is refused");
        assert!(error.to_string().contains("changed on disk"), "{error}");
        let error = remove_policy_and_flow(dir.path(), &FlowRef::Legacy, &removed, AGENT)
            .expect_err("a second removal finds no policy");
        assert!(error.to_string().contains("no agent policy"), "{error}");
    }

    #[test]
    fn a_policy_delta_names_steps_to_add_remove_and_outside_steps() {
        let workflow = flow_with_agent("example", AGENT);
        let mut policy = policy_for("example", AGENT, &["code", "review"]);
        let delta = policy_delta(&policy, &workflow);
        assert!(delta.is_empty(), "{delta:?}");

        let mut edited = workflow.clone();
        edited.steps.remove(1); // remove `review`
        edited.steps[1].kind = StepKind::Gate; // `check` was already a gate; keep it
        edited.steps[0].agent = None; // policy still assigns `code`
        let mut extra = edited.steps[0].clone();
        extra.id = "extra".to_owned();
        extra.kind = StepKind::Harness;
        extra.agent = None;
        edited.steps.push(extra);
        let mut manual = edited.steps[0].clone();
        manual.id = "manual".to_owned();
        manual.agent = Some("other-agent".to_owned());
        edited.steps.push(manual);

        let delta = policy_delta(&policy, &edited);
        assert_eq!(delta.agent, AGENT);
        assert_eq!(delta.add, vec!["extra".to_owned()]);
        assert_eq!(delta.remove, vec!["review".to_owned()]);
        assert_eq!(
            delta.outside,
            vec![
                OutsideStep {
                    step: "code".to_owned(),
                    reason: OutsideReason::Unassigned,
                },
                OutsideStep {
                    step: "extra".to_owned(),
                    reason: OutsideReason::Unassigned,
                },
                OutsideStep {
                    step: "manual".to_owned(),
                    reason: OutsideReason::ManualAgent("other-agent".to_owned()),
                },
            ]
        );

        // A re-kinded policy step leaves the policy; a manual other agent on
        // a policy step also leaves it.
        let mut rekinded = workflow.clone();
        rekinded.steps[1].kind = StepKind::Summary;
        rekinded.steps[1].skill = None;
        rekinded.steps[1].agent = None;
        rekinded.steps[1].produces = Some("summary.md".to_owned());
        rekinded.steps[0].agent = Some("other-agent".to_owned());
        let delta = policy_delta(&policy, &rekinded);
        assert!(delta.add.is_empty());
        assert_eq!(delta.remove, vec!["code".to_owned(), "review".to_owned()]);
        assert!(delta.outside.iter().any(|entry| {
            entry.step == "code"
                && matches!(&entry.reason, OutsideReason::ManualAgent(other) if other == "other-agent")
        }));

        policy.steps.clear();
        let delta = policy_delta(&policy, &workflow);
        assert_eq!(delta.add, vec!["code".to_owned(), "review".to_owned()]);
        assert!(delta.remove.is_empty());
    }

    #[test]
    fn syncing_the_policy_updates_both_sides_and_keeps_manual_agents() {
        let dir = TempDir::new();
        let workflow = flow_with_agent("example", AGENT);
        let created = create_flow_with_policy(
            dir.path(),
            &workflow,
            &policy_for("example", AGENT, &["code", "review"]),
        )
        .expect("create");
        let mut edited = created.flow.workflow.clone();
        edited.revision = created.flow.workflow.revision;
        // `review` becomes a gate, `code` loses its agent, `extra` joins and
        // `manual` names another agent explicitly.
        edited.steps[1].kind = StepKind::Gate;
        edited.steps[1].skill = None;
        edited.steps[1].agent = None;
        edited.steps[1].command = Some("true".to_owned());
        edited.steps[0].agent = None;
        let mut extra = edited.steps[0].clone();
        extra.id = "extra".to_owned();
        extra.kind = StepKind::Harness;
        extra.agent = None;
        edited.steps.push(extra);
        let mut manual = edited.steps[0].clone();
        manual.id = "manual".to_owned();
        manual.kind = StepKind::Harness;
        manual.agent = Some("other-agent".to_owned());
        edited.steps.push(manual);

        let (synced_workflow, synced_policy) =
            sync_policy_to_flow(&created.policy, &edited).expect("syncing succeeds");
        assert_eq!(synced_workflow.steps[0].agent.as_deref(), Some(AGENT));
        assert_eq!(synced_workflow.steps[1].kind, StepKind::Gate);
        assert_eq!(synced_workflow.steps[1].agent, None);
        assert_eq!(
            synced_workflow
                .steps
                .iter()
                .find(|step| step.id == "extra")
                .and_then(|step| step.agent.as_deref()),
            Some(AGENT)
        );
        assert_eq!(
            synced_workflow
                .steps
                .iter()
                .find(|step| step.id == "manual")
                .and_then(|step| step.agent.as_deref()),
            Some("other-agent")
        );
        assert_eq!(
            synced_policy.steps,
            vec!["code".to_owned(), "extra".to_owned()]
        );
        synced_policy
            .validate(&synced_workflow, "example")
            .expect("the synced pair agrees");
        let residual = policy_delta(&synced_policy, &synced_workflow);
        assert!(
            residual.add.is_empty() && residual.remove.is_empty(),
            "no add or remove remains: {residual:?}"
        );
        assert_eq!(
            residual.outside,
            vec![OutsideStep {
                step: "manual".to_owned(),
                reason: OutsideReason::ManualAgent("other-agent".to_owned()),
            }]
        );

        let saved = save_policy_and_flow(
            dir.path(),
            &FlowRef::Legacy,
            &synced_workflow,
            &synced_policy,
        )
        .expect("save the synced pair");
        assert_eq!(saved.workflow.revision, 2);
        assert_eq!(saved.policy.revision, 2);
        let on_disk_workflow =
            Workflow::read(layout::workflow_file(dir.path())).expect("saved flow");
        let on_disk_policy = Policy::read(policy_path(dir.path(), AGENT)).expect("saved policy");
        assert_eq!(on_disk_workflow.revision, 2);
        assert_eq!(on_disk_policy.revision, 2);
        assert_eq!(
            on_disk_workflow
                .steps
                .iter()
                .find(|step| step.id == "extra")
                .and_then(|step| step.agent.as_deref()),
            Some(AGENT)
        );
        assert_eq!(
            on_disk_policy.steps,
            vec!["code".to_owned(), "extra".to_owned()]
        );

        // A manual other agent on a policy step leaves the policy when synced.
        let mut manual_on_policy = created.flow.workflow.clone();
        manual_on_policy.revision = 1;
        manual_on_policy.steps[0].agent = Some("other-agent".to_owned());
        let (manual_flow, manual_policy) =
            sync_policy_to_flow(&created.policy, &manual_on_policy).expect("manual stays outside");
        assert_eq!(manual_flow.steps[0].agent.as_deref(), Some("other-agent"));
        assert_eq!(manual_policy.steps, vec!["review".to_owned()]);
        manual_policy
            .validate(&manual_flow, "example")
            .expect("a manual step outside the policy is allowed");
    }

    #[test]
    fn syncing_refuses_a_policy_that_would_assign_no_steps() {
        let workflow = Workflow::parse(
            r#"schema = 3
name = "example"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
agent = "warp-flow-demo-flow-7f3a01"

[[step]]
id = "check"
kind = "gate"
command = "true"
"#,
        )
        .expect("parse");
        let policy = policy_for("example", AGENT, &["code"]);
        let mut edited = workflow;
        edited.steps[0].kind = StepKind::Gate;
        edited.steps[0].skill = None;
        edited.steps[0].agent = None;
        edited.steps[0].command = Some("true".to_owned());
        let error = sync_policy_to_flow(&policy, &edited).expect_err("no steps left");
        assert!(error.to_string().contains("assigns no steps"), "{error}");
    }

    fn scratch_machine(dir: &TempDir, with_harnesses: bool) -> (materialize::MachineEnv, PathBuf) {
        let home = dir.path().join("home");
        let dsh_home = home.join(".dsh");
        let opencode_config = home.join(".config/opencode");
        let warp_flow_home = home.join(".warp/flow");
        if with_harnesses {
            fs::create_dir_all(&opencode_config).expect("OpenCode config folder");
        }
        let repo = dir.path().join("repo");
        fs::create_dir_all(&repo).expect("repo folder");
        (
            materialize::MachineEnv {
                home,
                dsh_home,
                opencode_config,
                warp_flow_home,
            },
            repo,
        )
    }

    #[test]
    fn pre_session_fallback_reports_unapproved_and_declined_steps_read_only() {
        let dir = TempDir::new();
        let (env, repo) = scratch_machine(&dir, true);
        let policy = policy_for("example", AGENT, &["code", "review"]);
        assert!(!materialize::state_path(&env, AGENT).exists());
        let warning = pre_session_fallback_with_env(&policy, &repo, &env)
            .expect("unapproved agent falls back");
        assert_eq!(warning.steps, vec!["code".to_owned(), "review".to_owned()]);
        assert!(
            warning.reason.contains("not approved"),
            "{}",
            warning.reason
        );
        assert!(warning.reason.contains(AGENT), "{}", warning.reason);
        assert!(warning.fix.contains("Install"), "{}", warning.fix);
        assert!(
            !materialize::state_path(&env, AGENT).exists(),
            "the check never approves"
        );
        assert!(!materialize::opencode_agent_path(&env, AGENT).exists());
        assert!(!materialize::agent_dir(&env, AGENT).exists());

        materialize::decline(&env, &policy, &repo).expect("decline");
        let warning =
            pre_session_fallback_with_env(&policy, &repo, &env).expect("declined agent falls back");
        assert!(warning.reason.contains("declined"), "{}", warning.reason);
    }

    #[test]
    fn pre_session_fallback_reports_a_failing_plan_and_clears_when_ready() {
        let dir = TempDir::new();
        let (env, repo) = scratch_machine(&dir, true);
        let policy = policy_for("example", AGENT, &["code", "review"]);
        materialize::approve(&env, &policy, &repo).expect("approve");
        assert!(
            pre_session_fallback_with_env(&policy, &repo, &env).is_none(),
            "an approved policy with an installable plan is ready"
        );

        let mut missing_skill = policy.clone();
        missing_skill.skills = vec!["ghost".to_owned()];
        let warning = pre_session_fallback_with_env(&missing_skill, &repo, &env)
            .expect("a failing plan falls back");
        assert!(warning.reason.contains("plan"), "{}", warning.reason);
        assert!(warning.reason.contains("ghost"), "{}", warning.reason);
        assert_eq!(warning.steps, policy.steps);

        let bare = TempDir::new();
        let (bare_env, bare_repo) = scratch_machine(&bare, false);
        materialize::approve(&bare_env, &policy, &bare_repo).expect("approve");
        let warning = pre_session_fallback_with_env(&policy, &bare_repo, &bare_env)
            .expect("a machine with no harness definition installed falls back");
        assert!(
            warning.reason.contains("no harness definition"),
            "{}",
            warning.reason
        );
    }

    #[test]
    fn pre_session_fallback_for_issue_reads_the_pinned_flow_and_policy() {
        let dir = TempDir::new();
        let (env, repo) = scratch_machine(&dir, true);
        fs::create_dir_all(layout::dir(&repo)).expect(".flow");
        let issue = repo.join(".scratch/demo");
        fs::create_dir_all(layout::pinned_agents_dir(&issue)).expect("pinned agents");
        let workflow = flow_with_agent("example", AGENT);
        workflow
            .write(layout::pinned_workflow(&issue))
            .expect("pin workflow");
        let policy = policy_for("example", AGENT, &["code", "review"]);
        fs::write(
            layout::pinned_policy(&issue, AGENT),
            policy.to_toml().expect("policy toml"),
        )
        .expect("pin policy");
        let warning = pre_session_fallback_for_issue_with_env(&issue, &env)
            .expect("the pinned policy is unapproved on this machine");
        assert_eq!(warning.steps, vec!["code".to_owned(), "review".to_owned()]);
        materialize::approve(&env, &policy, &repo).expect("approve");
        assert!(
            pre_session_fallback_for_issue_with_env(&issue, &env).is_none(),
            "approved pinned policy is ready"
        );
        assert!(
            pre_session_fallback_for_issue_with_env(&repo.join(".scratch/other"), &env).is_none()
        );
    }
}
