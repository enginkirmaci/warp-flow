//! Machine-local materialization of a flow's agent policy.
//!
//! This module turns a [`Policy`] into the files the two harnesses read on
//! this machine: an OpenCode agent file under `~/.config/opencode/agents/`
//! and a DSH bundle in the `web` profile under `~/.dsh/profiles/web`. It also
//! owns the per-machine approval record and the installed state under
//! `~/.warp/flow/agents/<agent>/`.
//!
//! Planning is separate from applying: [`plan`] computes what would be
//! written and run without touching the machine, and [`apply`] writes it only
//! after the agent has been approved on this machine. A DSH install also
//! edits the shared `web` profile's `package.json` and runs its package
//! manager; the previous manifest is backed up first and restored if that
//! command fails.
//!
//! Neither harness is required on a machine: when its config folder or
//! profile is absent, that definition is skipped and the plan carries a
//! caveat for the person to read. A capability a harness cannot enforce is a
//! caveat too, never silently reported as enforced.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

use super::{Policy, fnv1a64};
use crate::{Error, Result};

/// The DSH release whose shipped `standard` agent preset is the embedded base.
pub const DSH_BASE_VERSION: &str = "0.3.0-rc.5";

/// The shipped DSH `standard` preset snapshot, embedded as the base plugin
/// list. A newer snapshot is a warp-flow change, and existing installs are
/// reported outdated until re-installed.
const DSH_STANDARD_PATCH: &str = include_str!("dsh-standard.patch.yml");

/// The DSH profile our bundle is installed into.
const DSH_PROFILE: &str = "web";

/// The prefix of a flow agent's bundle package name.
const BUNDLE_PREFIX: &str = "warp-flow-agent-";

/// The prefix every OpenCode agent file we write starts with.
const OPENCODE_MARKER_PREFIX: &str = "<!-- warp-flow agent: ";

/// How long an install waits for another holder of the same lock before
/// giving up with a named reason.
const LOCK_WAIT: Duration = Duration::from_secs(30);

/// How often a waiting install retries the non-blocking lock.
const LOCK_POLL: Duration = Duration::from_millis(5);

/// The machine-local paths materialization reads and writes.
///
/// Every path is injected so tests run against a temporary machine and never
/// touch the real OpenCode config, DSH profile or `~/.warp/flow` state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineEnv {
    /// The user's home folder (`~`).
    pub home: PathBuf,
    /// DSH's config root (`$DSH_HOME` or `~/.dsh`).
    pub dsh_home: PathBuf,
    /// OpenCode's config folder (`~/.config/opencode`).
    pub opencode_config: PathBuf,
    /// warp-flow's state root (`~/.warp/flow`).
    pub warp_flow_home: PathBuf,
}

impl MachineEnv {
    /// The real machine's paths, from the environment and the user's home.
    pub fn local() -> Self {
        let home = warpui_kit_platform::paths::home();
        let dsh_home = std::env::var_os("DSH_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".dsh"));
        let config_root = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        Self {
            dsh_home,
            opencode_config: config_root.join("opencode"),
            warp_flow_home: warpui_kit_platform::paths::app_dir("flow"),
            home,
        }
    }
}

/// The per-agent state folder: `~/.warp/flow/agents/<agent>`.
pub fn agent_dir(env: &MachineEnv, agent: &str) -> PathBuf {
    env.warp_flow_home.join("agents").join(agent)
}

/// The approval and materialization record: `<state>/state.json`.
pub fn state_path(env: &MachineEnv, agent: &str) -> PathBuf {
    agent_dir(env, agent).join("state.json")
}

/// The OpenCode agent file: `~/.config/opencode/agents/<agent>.md`.
pub fn opencode_agent_path(env: &MachineEnv, agent: &str) -> PathBuf {
    env.opencode_config
        .join("agents")
        .join(format!("{agent}.md"))
}

/// The DSH bundle folder: `~/.warp/flow/agents/<agent>/dsh`.
pub fn dsh_bundle_dir(env: &MachineEnv, agent: &str) -> PathBuf {
    agent_dir(env, agent).join("dsh")
}

/// The DSH `web` profile folder: `<dsh_home>/profiles/web`.
pub fn dsh_profile_dir(env: &MachineEnv) -> PathBuf {
    env.dsh_home.join("profiles").join(DSH_PROFILE)
}

/// The DSH `web` profile manifest: `<dsh_home>/profiles/web/package.json`.
pub fn dsh_profile_manifest(env: &MachineEnv) -> PathBuf {
    dsh_profile_dir(env).join("package.json")
}

/// The per-agent skill root for a DSH skill allowlist: `<state>/skills`.
pub fn skill_root(env: &MachineEnv, agent: &str) -> PathBuf {
    agent_dir(env, agent).join("skills")
}

/// The folder install locks live in: `<state>/locks`.
///
/// Lock files live outside the per-agent state folder so uninstalling an agent
/// never removes the file that serializes its own install.
pub fn locks_dir(env: &MachineEnv) -> PathBuf {
    env.warp_flow_home.join("locks")
}

/// The per-agent install lock path: `<state>/locks/agent-<agent>.lock`.
pub fn agent_lock_path(env: &MachineEnv, agent: &str) -> PathBuf {
    let safe: String = agent
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
                character
            } else {
                '_'
            }
        })
        .collect();
    locks_dir(env).join(format!("agent-{safe}.install.lock"))
}

/// The shared DSH profile manifest lock path:
/// `<state>/locks/dsh-profile-manifest.lock`.
pub fn manifest_lock_path(env: &MachineEnv) -> PathBuf {
    locks_dir(env).join("dsh-profile-manifest.lock")
}

/// One held OS file lock. Dropping it closes the file, which releases the
/// lock; a crash releases it too, so a stale lock file never blocks forever.
pub struct InstallLock {
    file: File,
}

impl InstallLock {
    fn acquire(path: &Path, what: &str) -> Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|error| Error::io(parent, error))?;
        }
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(|error| Error::io(path, error))?;
        let deadline = Instant::now() + LOCK_WAIT;
        loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) => {
                    if Instant::now() >= deadline {
                        let owner = fs::read_to_string(path)
                            .unwrap_or_default()
                            .trim()
                            .replace('\n', " ");
                        let holder = if owner.is_empty() {
                            "another process".to_owned()
                        } else {
                            owner
                        };
                        return Err(Error::Flow(format!(
                            "timed out waiting for the {what} lock at {} ({holder}); another \
                             install is still running",
                            path.display()
                        )));
                    }
                    std::thread::sleep(LOCK_POLL);
                }
                Err(std::fs::TryLockError::Error(error)) => {
                    return Err(Error::io(path, error));
                }
            }
        }
        // The lock is ours, so the owner note may be refreshed. A failure to
        // write it is not a failure to hold the lock.
        let _ = file.set_len(0);
        let _ = writeln!(
            file,
            "pid {} · warp-flow {} · since {}",
            std::process::id(),
            crate::VERSION,
            crate::run::timestamp(SystemTime::now())
        );
        let _ = file.flush();
        Ok(Self { file })
    }
}

impl Drop for InstallLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// Claim the per-agent install lock. Serializes approvals, declines, applies
/// and uninstalls for one agent across threads and processes.
pub fn lock_agent(env: &MachineEnv, agent: &str) -> Result<InstallLock> {
    InstallLock::acquire(
        &agent_lock_path(env, agent),
        &format!("flow-agent `{agent}` install"),
    )
}

/// Claim the shared DSH profile manifest lock. Serializes edits to the one
/// `web` profile manifest among every agent's install and uninstall.
pub fn lock_manifest(env: &MachineEnv) -> Result<InstallLock> {
    InstallLock::acquire(&manifest_lock_path(env), "DSH profile manifest")
}

/// The hash of the embedded DSH base preset snapshot.
///
/// A machine record with another hash was materialized by a build with a
/// different DSH base and is outdated until re-installed.
pub fn dsh_base_hash() -> String {
    format!("{:016x}", fnv1a64(DSH_STANDARD_PATCH.as_bytes()))
}

/// The schema version of the machine record.
pub const STATE_SCHEMA: u32 = 1;

/// A policy's revision and content hash at the time its agent was approved or
/// installed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PolicyStamp {
    /// The flow revision written beside the policy.
    pub revision: u32,
    /// The policy's content hash, with the revision excluded.
    pub hash: String,
}

/// The DSH bundle an agent was installed as.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DshInstalled {
    /// The bundle package name in the profile manifest.
    pub package: String,
    /// The preset id the bundle adds.
    pub preset: String,
    /// The bundle folder the profile links to.
    pub bundle: PathBuf,
    /// The DSH release the embedded base preset came from.
    pub base_version: String,
    /// The hash of the embedded base preset snapshot.
    pub base_hash: String,
}

/// What one successful materialization recorded.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Materialized {
    /// The policy content hash that was installed.
    pub policy_hash: String,
    /// When the install finished, RFC 3339 UTC.
    pub at: String,
    /// The OpenCode agent file installed, when OpenCode was configured.
    pub opencode: Option<PathBuf>,
    /// The DSH bundle installed, when the web profile was configured.
    pub dsh: Option<DshInstalled>,
    /// Capabilities the harnesses could not enforce, reported at install.
    pub caveats: Vec<String>,
}

/// The per-machine record for one flow agent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentState {
    /// The state file schema; must be [`STATE_SCHEMA`].
    pub schema: u32,
    /// The agent id this record belongs to.
    pub agent: String,
    /// The flow the agent belongs to.
    pub flow: String,
    /// The repository the policy came from, when known.
    pub repo: Option<String>,
    /// When the person approved installing this agent on the machine.
    pub approved_at: Option<String>,
    /// When the person declined the install; a decline is remembered.
    pub declined_at: Option<String>,
    /// The policy revision and hash the record was last written for.
    pub policy: Option<PolicyStamp>,
    /// The last successful materialization, when there was one.
    pub materialized: Option<Materialized>,
    /// The last installation error, cleared by a successful apply.
    pub last_error: Option<String>,
}

/// One OpenCode agent file a plan installs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpencodePlan {
    /// The agent file path.
    pub path: PathBuf,
    /// The file's complete contents.
    pub contents: String,
}

/// One skill link the DSH skill root needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillLink {
    /// The path under the skill root.
    pub target: PathBuf,
    /// The skill bundle (a directory) or flat skill file it points at.
    pub source: PathBuf,
}

/// The per-agent DSH skill root and its allowlist links.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillRootPlan {
    /// The root folder to recreate.
    pub dir: PathBuf,
    /// The links to create in it, in policy order.
    pub links: Vec<SkillLink>,
}

/// One command a plan runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedCommand {
    /// The program to run.
    pub program: String,
    /// Its arguments.
    pub args: Vec<String>,
    /// The working folder.
    pub cwd: PathBuf,
    /// Extra environment variables, on top of the inherited environment.
    pub env: Vec<(String, String)>,
}

/// The DSH bundle and profile change a plan installs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DshPlan {
    /// The package name in the profile manifest.
    pub package: String,
    /// The preset id the bundle adds.
    pub preset: String,
    /// The bundle folder.
    pub bundle_dir: PathBuf,
    /// The profile manifest edited.
    pub manifest: PathBuf,
    /// The manifest before the edit.
    pub manifest_before: String,
    /// The manifest after the edit.
    pub manifest_after: String,
    /// Where the previous manifest is copied before the edit.
    pub backup: PathBuf,
    /// The bundle's `package.json`.
    pub package_json: String,
    /// The bundle's `cordis.patch.yml`.
    pub patch: String,
    /// The command that installs the profile's dependencies.
    pub install: PlannedCommand,
    /// The DSH release the embedded base preset came from.
    pub base_version: String,
    /// The hash of the embedded base preset snapshot.
    pub base_hash: String,
}

/// What [`plan`] would write and run on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallPlan {
    /// The agent being materialized.
    pub agent: String,
    /// The flow the agent belongs to.
    pub flow: String,
    /// The policy being materialized.
    pub policy: Policy,
    /// The repository the policy came from.
    pub repo: PathBuf,
    /// The OpenCode agent file, when OpenCode is configured on the machine.
    pub opencode: Option<OpencodePlan>,
    /// The DSH bundle and profile change, when the web profile exists.
    pub dsh: Option<DshPlan>,
    /// The DSH skill root, when the policy allows external skills.
    pub skills: Option<SkillRootPlan>,
    /// What could not be installed or enforced, for the person to read.
    pub caveats: Vec<String>,
}

/// Runs one command of a materialization plan.
///
/// The real implementation is [`SystemRunner`]; tests supply a recorder so
/// they never run a package manager.
pub trait CommandRunner {
    /// Run `command`, returning an error on a non-zero exit or a spawn failure.
    fn run(&mut self, command: &PlannedCommand) -> Result<()>;
}

/// Runs commands on the real machine with the inherited environment.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemRunner;

impl CommandRunner for SystemRunner {
    fn run(&mut self, command: &PlannedCommand) -> Result<()> {
        let mut child = Command::new(&command.program);
        child.args(&command.args).current_dir(&command.cwd);
        for (key, value) in &command.env {
            child.env(key, value);
        }
        crate::process::hide_console(&mut child);
        let output = child.output().map_err(|error| {
            Error::Flow(format!(
                "could not run `{} {}`: {error}",
                command.program,
                command.args.join(" ")
            ))
        })?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr = stderr.trim();
        let detail = if stderr.is_empty() {
            format!("exit status {}", output.status)
        } else {
            format!("{}: {stderr}", output.status)
        };
        Err(Error::Flow(format!(
            "the install command `{} {}` failed in {}: {detail}",
            command.program,
            command.args.join(" "),
            command.cwd.display()
        )))
    }
}

/// Read an agent's machine record.
pub fn load_state(env: &MachineEnv, agent: &str) -> Result<Option<AgentState>> {
    let path = state_path(env, agent);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(Error::io(&path, error)),
    };
    serde_json::from_str(&text).map(Some).map_err(|error| {
        Error::Flow(format!(
            "{}: malformed agent state: {error}",
            path.display()
        ))
    })
}

/// Write an agent's machine record atomically.
pub fn save_state(env: &MachineEnv, state: &AgentState) -> Result<()> {
    let path = state_path(env, &state.agent);
    let mut next = state.clone();
    next.schema = STATE_SCHEMA;
    let text = serde_json::to_string_pretty(&next)
        .map_err(|error| Error::Flow(format!("cannot write the agent state: {error}")))?;
    crate::artifact::write_atomic(&path, &format!("{text}\n"))
}

/// Whether the agent has been approved for installation on this machine.
pub fn is_approved(env: &MachineEnv, agent: &str) -> bool {
    load_state(env, agent)
        .ok()
        .flatten()
        .is_some_and(|state| state.approved_at.is_some())
}

/// Whether the agent's installation has been declined on this machine.
pub fn is_declined(env: &MachineEnv, agent: &str) -> bool {
    load_state(env, agent)
        .ok()
        .flatten()
        .is_some_and(|state| state.declined_at.is_some() && state.approved_at.is_none())
}

/// Whether the machine's last materialization matches `policy`'s content.
pub fn is_current(env: &MachineEnv, policy: &Policy) -> bool {
    load_state(env, &policy.agent)
        .ok()
        .flatten()
        .and_then(|state| state.materialized)
        .is_some_and(|materialized| materialized.policy_hash == policy.content_hash())
}

/// Whether the recorded DSH base preset is older than this build's snapshot.
pub fn dsh_base_outdated(env: &MachineEnv, agent: &str) -> bool {
    load_state(env, agent)
        .ok()
        .flatten()
        .and_then(|state| state.materialized)
        .and_then(|materialized| materialized.dsh)
        .is_some_and(|dsh| dsh.base_hash != dsh_base_hash())
}

/// The installed DSH's version, when a `dsh` binary answers on `PATH`.
pub fn installed_dsh_version() -> Option<String> {
    let mut command = Command::new("dsh");
    command.arg("--version");
    crate::process::hide_console(&mut command);
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8(output.stdout).ok()?;
    stdout
        .lines()
        .next()
        .map(|line| line.trim().to_owned())
        .filter(|line| !line.is_empty())
}

/// Record that the person approved installing `policy`'s agent on this
/// machine. The first approval's timestamp is kept; a decline is cleared.
pub fn approve(env: &MachineEnv, policy: &Policy, repo_root: &Path) -> Result<AgentState> {
    policy.to_toml()?;
    let _lock = lock_agent(env, &policy.agent)?;
    let mut state = state_for(env, policy, repo_root)?;
    if state.approved_at.is_none() {
        state.approved_at = Some(crate::run::timestamp(SystemTime::now()));
    }
    state.declined_at = None;
    save_state(env, &state)?;
    Ok(state)
}

/// Record that the person declined installing `policy`'s agent on this
/// machine. A declined install is not asked again; an approval already given
/// is not withdrawn here.
pub fn decline(env: &MachineEnv, policy: &Policy, repo_root: &Path) -> Result<AgentState> {
    policy.to_toml()?;
    let _lock = lock_agent(env, &policy.agent)?;
    let mut state = state_for(env, policy, repo_root)?;
    if state.approved_at.is_none() && state.declined_at.is_none() {
        state.declined_at = Some(crate::run::timestamp(SystemTime::now()));
    }
    save_state(env, &state)?;
    Ok(state)
}

fn state_for(env: &MachineEnv, policy: &Policy, repo_root: &Path) -> Result<AgentState> {
    let mut state = load_state(env, &policy.agent)?.unwrap_or_default();
    state.schema = STATE_SCHEMA;
    state.agent = policy.agent.clone();
    state.flow = policy.flow.clone();
    state.repo = Some(repo_root.display().to_string());
    state.policy = Some(stamp_policy(policy));
    Ok(state)
}

fn stamp_policy(policy: &Policy) -> PolicyStamp {
    PolicyStamp {
        revision: policy.revision,
        hash: policy.content_hash(),
    }
}

/// Plan the machine-local definitions for `policy` without writing anything.
///
/// The OpenCode agent file is planned when the OpenCode config folder exists;
/// the DSH bundle and profile edit are planned when the `web` profile's
/// manifest exists and parses. An absent harness is a caveat, not an error.
/// A skill the policy allows but no standard skill folder provides, and a
/// foreign file at the OpenCode agent path, are errors: the policy or the
/// machine needs fixing before the plan means anything.
///
/// # Errors
///
/// [`Error::Flow`] for an invalid policy, an unresolvable allowed skill, or a
/// foreign OpenCode agent file; [`Error::Io`] for a read failure.
pub fn plan(policy: &Policy, repo_root: &Path, env: &MachineEnv) -> Result<InstallPlan> {
    policy.to_toml()?;
    let mut caveats = Vec::new();

    let allowed_skills = effective_skills(policy, repo_root, env);
    let skill_links = resolve_skills(policy, &allowed_skills, repo_root, env)?;
    let skills = if skill_links.is_empty() {
        None
    } else {
        Some(SkillRootPlan {
            dir: skill_root(env, &policy.agent),
            links: skill_links,
        })
    };

    let opencode = plan_opencode(policy, &allowed_skills, env, &mut caveats)?;
    let dsh = plan_dsh(policy, &allowed_skills, env, &mut caveats)?;
    Ok(InstallPlan {
        agent: policy.agent.clone(),
        flow: policy.flow.clone(),
        policy: policy.clone(),
        repo: repo_root.to_path_buf(),
        opencode,
        dsh,
        skills,
        caveats,
    })
}

fn plan_opencode(
    policy: &Policy,
    skills: &[String],
    env: &MachineEnv,
    caveats: &mut Vec<String>,
) -> Result<Option<OpencodePlan>> {
    if !env.opencode_config.is_dir() {
        caveats.push(format!(
            "OpenCode config folder {} was not found; the OpenCode agent is not installed",
            env.opencode_config.display()
        ));
        return Ok(None);
    }
    let path = opencode_agent_path(env, &policy.agent);
    match fs::read_to_string(&path) {
        Ok(existing) if !is_our_opencode_file(&policy.agent, &existing) => {
            return Err(Error::Flow(format!(
                "the OpenCode agent file at {} exists and is not a warp-flow agent file; move it \
                 aside before installing `{}`",
                path.display(),
                policy.agent
            )));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(Error::io(&path, error)),
    }
    for (name, granted) in [
        ("workflow", policy.capabilities.workflow),
        ("plan_mode", policy.capabilities.plan_mode),
        ("plugins", policy.capabilities.plugins),
        ("present", policy.capabilities.present),
    ] {
        if granted {
            caveats.push(format!(
                "capability `{name}` is not enforceable on opencode-v2; the agent may be able to \
                 use it anyway"
            ));
        }
    }
    Ok(Some(OpencodePlan {
        path,
        contents: render_opencode(policy, skills),
    }))
}

fn plan_dsh(
    policy: &Policy,
    skills: &[String],
    env: &MachineEnv,
    caveats: &mut Vec<String>,
) -> Result<Option<DshPlan>> {
    let manifest = dsh_profile_manifest(env);
    let manifest_before = match fs::read_to_string(&manifest) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            caveats.push(format!(
                "DSH web profile not found at {}; the DSH agent is not installed",
                dsh_profile_dir(env).display()
            ));
            return Ok(None);
        }
        Err(error) => return Err(Error::io(&manifest, error)),
    };
    if let Err(error) = serde_json::from_str::<serde_json::Value>(&manifest_before) {
        caveats.push(format!(
            "the DSH web profile manifest at {} is not valid JSON ({error}); the DSH agent is not \
             installed",
            manifest.display()
        ));
        return Ok(None);
    }
    let package = format!("{BUNDLE_PREFIX}{}", policy.agent);
    let preset = format!("preset-{}", policy.agent);
    let bundle_dir = dsh_bundle_dir(env, &policy.agent);
    let manifest_after = match edit_dsh_manifest(&manifest_before, &package, &bundle_dir) {
        Ok(text) => text,
        Err(reason) => {
            caveats.push(format!(
                "the DSH web profile manifest at {} cannot be edited ({reason}); the DSH agent is \
                 not installed",
                manifest.display()
            ));
            return Ok(None);
        }
    };
    let patch = render_dsh_patch(policy, skills, &skill_root(env, &policy.agent), caveats);
    Ok(Some(DshPlan {
        package_json: dsh_package_json(&package),
        preset,
        backup: bundle_dir.join("profile-package.json.before"),
        package,
        bundle_dir,
        manifest,
        manifest_before,
        manifest_after,
        patch,
        install: dsh_install_command(env),
        base_version: DSH_BASE_VERSION.to_owned(),
        base_hash: dsh_base_hash(),
    }))
}

fn dsh_install_command(env: &MachineEnv) -> PlannedCommand {
    PlannedCommand {
        program: "dsh".to_owned(),
        args: vec![
            "plugin".to_owned(),
            "--profile".to_owned(),
            DSH_PROFILE.to_owned(),
            "install".to_owned(),
        ],
        cwd: dsh_profile_dir(env),
        env: vec![("DSH_HOME".to_owned(), env.dsh_home.display().to_string())],
    }
}

fn dsh_package_json(package: &str) -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "name": package,
        "version": "0.1.0",
        "private": true,
        "description": "warp-flow flow agent preset bundle",
        "dsh": {
            "bundle": {
                "patch": "./cordis.patch.yml"
            }
        }
    }))
    .map(|text| format!("{text}\n"))
    .unwrap_or_default()
}

/// The external skills the standard skill folders provide for `repo_root` on
/// this machine, sorted by name.
///
/// The isolation chat lists these so a person (or the agent) can allow a skill
/// that actually exists; an allowlist entry no folder provides is still an
/// error at install time.
pub fn available_skills(repo_root: &Path, env: &MachineEnv) -> Vec<String> {
    let roots = [
        repo_root.join(".dsh/skills"),
        repo_root.join(".agents/skills"),
        repo_root.join(".opencode/skills"),
        env.dsh_home.join("skills"),
        env.home.join(".agents/skills"),
        env.opencode_config.join("skills"),
    ];
    let mut names = BTreeSet::new();
    for folder in &roots {
        let Ok(entries) = fs::read_dir(folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let file_name = entry.file_name();
            let Some(file_name) = file_name.to_str() else {
                continue;
            };
            if path.is_dir() {
                if path.join("SKILL.md").is_file() && super::is_valid_skill_name(file_name) {
                    names.insert(file_name.to_owned());
                }
            } else if let Some(stem) = file_name.strip_suffix(".md")
                && super::is_valid_skill_name(stem)
            {
                names.insert(stem.to_owned());
            }
        }
    }
    names.into_iter().collect()
}

/// The external skills a policy allows on this machine: the single wildcard
/// `["*"]` expands to every skill installed in the standard folders at install
/// time, and any other list is the explicit allowlist (`[]` allows none).
///
/// The wildcard is evaluated here, not stored expanded: the committed policy
/// stays portable and each machine installs the skills it actually has.
pub fn effective_skills(policy: &Policy, repo_root: &Path, env: &MachineEnv) -> Vec<String> {
    if policy.skills.len() == 1 && policy.skills[0] == "*" {
        available_skills(repo_root, env)
    } else {
        policy.skills.clone()
    }
}

/// Resolve the policy's external-skill allowlist against the standard local
/// skill roots and return the links the DSH skill root needs.
///
/// Roots are searched in a fixed order: the repository's `.dsh/skills`,
/// `.agents/skills` and `.opencode/skills`, then the user's `~/.dsh/skills`,
/// `~/.agents/skills` and OpenCode config `skills`. A skill is a directory
/// bundle (`<name>/SKILL.md`) or a flat `<name>.md` file. A name no root
/// provides is an error: an allowlist entry for a skill that does not exist
/// is a typo the person must fix, not an empty mount.
fn resolve_skills(
    policy: &Policy,
    allowed: &[String],
    repo_root: &Path,
    env: &MachineEnv,
) -> Result<Vec<SkillLink>> {
    if allowed.is_empty() {
        return Ok(Vec::new());
    }
    let root = skill_root(env, &policy.agent);
    let roots = [
        repo_root.join(".dsh/skills"),
        repo_root.join(".agents/skills"),
        repo_root.join(".opencode/skills"),
        env.dsh_home.join("skills"),
        env.home.join(".agents/skills"),
        env.opencode_config.join("skills"),
    ];
    let mut links = Vec::new();
    for name in allowed {
        let mut found = None;
        for folder in &roots {
            let bundle = folder.join(name);
            if bundle.join("SKILL.md").is_file() {
                found = Some(SkillLink {
                    target: root.join(name),
                    source: bundle,
                });
                break;
            }
            let flat = folder.join(format!("{name}.md"));
            if flat.is_file() {
                found = Some(SkillLink {
                    target: root.join(format!("{name}.md")),
                    source: flat,
                });
                break;
            }
        }
        match found {
            Some(link) => links.push(link),
            None => {
                return Err(Error::Flow(format!(
                    "agent policy for flow `{}` allows skill `{name}`, but no skill with that \
                     name was found in the standard skill folders of {} or {}",
                    policy.flow,
                    repo_root.display(),
                    env.home.display()
                )));
            }
        }
    }
    Ok(links)
}

/// Render the OpenCode agent file for `policy`.
///
/// The marker comment comes first so uninstall can tell our file from a
/// person's agent of the same name. External skills are always denied by
/// default; an allowlist entry adds a named allow rule.
fn render_opencode(policy: &Policy, skills: &[String]) -> String {
    let hash = policy.content_hash();
    let short = &hash[..8.min(hash.len())];
    let description = json_string(&format!(
        "warp-flow flow `{}` agent; external skills follow the policy",
        policy.flow
    ));
    let mut text = format!(
        "{OPENCODE_MARKER_PREFIX}{} rev {} content {short} -->\n---\ndescription: \
         {description}\nmode: primary\npermission:\n  skill:\n    \"*\": deny\n",
        policy.agent, policy.revision
    );
    for skill in skills {
        text.push_str(&format!("    {}: allow\n", json_string(skill)));
    }
    if !policy.capabilities.web {
        text.push_str("  webfetch: deny\n  websearch: deny\n");
    }
    if !policy.capabilities.subagents {
        text.push_str("  task: deny\n");
    }
    text.push_str("---\n");
    text
}

fn is_our_opencode_file(agent: &str, text: &str) -> bool {
    text.starts_with(&format!("{OPENCODE_MARKER_PREFIX}{agent} "))
}

/// A JSON string, which is also a valid YAML double-quoted scalar.
fn json_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| format!("\"{value}\""))
}

/// One top-level plugin entry of the embedded DSH standard preset.
struct PresetPlugin<'a> {
    id: &'a str,
    lines: Vec<&'a str>,
}

/// Split the embedded standard preset into its header and top-level plugins.
///
/// The shipped patch is a fixed, known shape (`plugins:` with list items at
/// ten spaces, nested items indented deeper), so it is filtered line by line
/// instead of parsing YAML: the shipped file also carries `!!js` tags no
/// config parser should evaluate here.
fn preset_plugins(template: &str) -> (String, Vec<PresetPlugin<'_>>) {
    let mut header = String::new();
    let mut plugins: Vec<PresetPlugin<'_>> = Vec::new();
    let mut current: Option<PresetPlugin<'_>> = None;
    let mut in_plugins = false;
    for line in template.lines() {
        if !in_plugins {
            if line.trim_start().starts_with('#') {
                continue;
            }
            header.push_str(line);
            header.push('\n');
            if line.trim_end() == "        plugins:" {
                in_plugins = true;
            }
            continue;
        }
        if let Some(id) = line.strip_prefix("          - id: ") {
            if let Some(plugin) = current.take() {
                plugins.push(plugin);
            }
            current = Some(PresetPlugin {
                id: id.trim(),
                lines: vec![line],
            });
        } else if let Some(plugin) = current.as_mut() {
            plugin.lines.push(line);
        }
    }
    if let Some(plugin) = current.take() {
        plugins.push(plugin);
    }
    (header, plugins)
}

/// Drop nested list items (at `indent` spaces) whose id is in `drop`.
fn strip_nested_plugins<'a>(lines: Vec<&'a str>, indent: usize, drop: &[&str]) -> Vec<&'a str> {
    let prefix = format!("{}- id: ", " ".repeat(indent));
    let mut kept = Vec::new();
    let mut skipping = false;
    for line in lines {
        let line_indent = line.len() - line.trim_start_matches(' ').len();
        if skipping {
            if line_indent > indent {
                continue;
            }
            skipping = false;
        }
        if let Some(id) = line.strip_prefix(&prefix)
            && drop.contains(&id.trim())
        {
            skipping = true;
            continue;
        }
        kept.push(line);
    }
    kept
}

/// Render the DSH bundle's `cordis.patch.yml` from the embedded standard
/// preset: rename the preset, insert the preset's name and description, and
/// filter the plugins by the policy's capabilities and skill allowlist.
fn render_dsh_patch(
    policy: &Policy,
    skills: &[String],
    skills_dir: &Path,
    caveats: &mut Vec<String>,
) -> String {
    let (header, plugins) = preset_plugins(DSH_STANDARD_PATCH);
    let has = |id: &str| {
        let nested = format!("- id: {id}");
        plugins.iter().any(|plugin| {
            plugin.id == id
                || plugin
                    .lines
                    .iter()
                    .any(|line| line.trim().starts_with(&nested))
        })
    };
    for (name, granted, expected) in [
        ("web", policy.capabilities.web, "tool-web"),
        ("subagents", policy.capabilities.subagents, "delegation"),
        ("workflow", policy.capabilities.workflow, "workflow-ptc"),
        ("plan_mode", policy.capabilities.plan_mode, "planning"),
        (
            "plugins",
            policy.capabilities.plugins,
            "tool-plugin-manager",
        ),
        ("present", policy.capabilities.present, "present"),
    ] {
        if granted && !has(expected) {
            caveats.push(format!(
                "capability `{name}` is granted, but DSH's shipped standard preset has no \
                 `{expected}` plugin in this build; the capability is not enforceable on DSH"
            ));
        }
    }
    if !skills.is_empty() && !(has("skill-filesystem") && has("tool-skill")) {
        caveats.push(
            "the skill allowlist is not enforceable on DSH: its shipped standard preset has no \
             skill plugins in this build"
                .to_owned(),
        );
    }
    if policy.capabilities.workflow && !policy.capabilities.subagents {
        caveats.push(
            "capability `workflow` is not enforceable on DSH without `subagents`: its workflow \
             tools live in the delegation group"
                .to_owned(),
        );
    }

    let mut output = format!(
        "# warp-flow flow agent preset: {}\n# Generated from DeepSeek Harness {DSH_BASE_VERSION}'s \
         shipped standard preset.\n",
        policy.agent
    );
    let name = json_string(&policy.agent);
    let description = json_string(&format!(
        "warp-flow flow `{}` agent; generated by warp-flow",
        policy.flow
    ));
    let header = header
        .replace(
            "- id: preset-standard",
            &format!("- id: preset-{}", policy.agent),
        )
        .replace(
            "        id: standard\n",
            &format!(
                "        id: {}\n        name: {name}\n        description: {description}\n",
                policy.agent
            ),
        )
        .replace("        order: 1\n", "        order: 90\n");
    output.push_str(&header);

    for plugin in plugins {
        let keep = match plugin.id {
            "skill-filesystem" | "tool-skill" => !skills.is_empty(),
            "tool-web" => policy.capabilities.web,
            "delegation" => policy.capabilities.subagents,
            "planning" => policy.capabilities.plan_mode,
            "present" | "tool-document" => policy.capabilities.present,
            "tool-plugin-manager" | "tool-plugin-market" => policy.capabilities.plugins,
            _ => true,
        };
        if !keep {
            continue;
        }
        if plugin.id == "delegation" && !policy.capabilities.workflow {
            for line in strip_nested_plugins(plugin.lines, 14, &["workflow-ptc", "tool-workflow"]) {
                output.push_str(line);
                output.push('\n');
            }
            continue;
        }
        if plugin.id == "skill-filesystem" {
            output.push_str(plugin.lines[0]);
            output.push('\n');
            if let Some(name_line) = plugin
                .lines
                .iter()
                .find(|line| line.trim_start().starts_with("name:"))
            {
                output.push_str(name_line);
                output.push('\n');
            }
            output.push_str("            config:\n");
            output.push_str("              includeDefaultRoots: false\n");
            output.push_str("              customSkillDirs:\n");
            output.push_str(&format!(
                "                - {}\n",
                json_string(&skills_dir.display().to_string())
            ));
            continue;
        }
        for line in plugin.lines {
            output.push_str(line);
            output.push('\n');
        }
    }
    output
}

/// Add (or update) the agent's bundle in the DSH profile manifest.
fn edit_dsh_manifest(
    current: &str,
    package: &str,
    bundle_dir: &Path,
) -> std::result::Result<String, String> {
    let mut manifest: serde_json::Value = serde_json::from_str(current)
        .map_err(|error| format!("the manifest is not valid JSON: {error}"))?;
    let root = manifest
        .as_object_mut()
        .ok_or_else(|| "the manifest is not a JSON object".to_owned())?;
    let dependencies = root
        .entry("dependencies")
        .or_insert_with(|| serde_json::json!({}));
    let dependencies = dependencies
        .as_object_mut()
        .ok_or_else(|| "`dependencies` is not an object".to_owned())?;
    dependencies.insert(
        package.to_owned(),
        serde_json::Value::String(format!("link:{}", bundle_dir.display())),
    );
    let dsh = root.entry("dsh").or_insert_with(|| serde_json::json!({}));
    let dsh = dsh
        .as_object_mut()
        .ok_or_else(|| "`dsh` is not an object".to_owned())?;
    let profile = dsh
        .entry("profile")
        .or_insert_with(|| serde_json::json!({}));
    let profile = profile
        .as_object_mut()
        .ok_or_else(|| "`dsh.profile` is not an object".to_owned())?;
    let bundles = profile
        .entry("bundles")
        .or_insert_with(|| serde_json::json!([]));
    let bundles = bundles
        .as_array_mut()
        .ok_or_else(|| "`dsh.profile.bundles` is not an array".to_owned())?;
    if !bundles.iter().any(|entry| entry.as_str() == Some(package)) {
        bundles.push(serde_json::Value::String(package.to_owned()));
    }
    let mut text = serde_json::to_string_pretty(&manifest).map_err(|error| error.to_string())?;
    text.push('\n');
    Ok(text)
}

/// Remove the agent's bundle from the DSH profile manifest, reporting whether
/// anything changed.
fn remove_dsh_manifest(
    current: &str,
    package: &str,
) -> std::result::Result<(String, bool), String> {
    let mut manifest: serde_json::Value = serde_json::from_str(current)
        .map_err(|error| format!("the manifest is not valid JSON: {error}"))?;
    let mut changed = false;
    if let Some(dependencies) = manifest
        .get_mut("dependencies")
        .and_then(|v| v.as_object_mut())
    {
        changed |= dependencies.remove(package).is_some();
    }
    if let Some(bundles) = manifest
        .pointer_mut("/dsh/profile/bundles")
        .and_then(|value| value.as_array_mut())
    {
        let before = bundles.len();
        bundles.retain(|entry| entry.as_str() != Some(package));
        changed |= bundles.len() != before;
    }
    if !changed {
        return Ok((current.to_owned(), false));
    }
    let mut text = serde_json::to_string_pretty(&manifest).map_err(|error| error.to_string())?;
    text.push('\n');
    Ok((text, true))
}

/// Write the plan's files and run its install command.
///
/// The agent must have been approved on this machine; an unapproved apply is
/// refused before anything is written. A failed install command restores the
/// DSH profile manifest and records the error in the state file, so the flow
/// page can show it until a later apply succeeds.
///
/// # Errors
///
/// [`Error::Flow`] for an unapproved agent or a failed install command,
/// [`Error::Io`] for a filesystem failure.
pub fn apply(
    plan: &InstallPlan,
    env: &MachineEnv,
    runner: &mut dyn CommandRunner,
) -> Result<AgentState> {
    // One install per agent at a time, across threads and processes. The
    // manifest lock is held beside it while the shared DSH web profile is
    // edited, so two different agents installing at once cannot drop each
    // other's bundle entry.
    let _agent_lock = lock_agent(env, &plan.agent)?;
    let _manifest_lock = plan.dsh.as_ref().map(|_| lock_manifest(env)).transpose()?;
    let mut state = load_state(env, &plan.agent)?.unwrap_or_default();
    if state.approved_at.is_none() {
        return Err(Error::Flow(format!(
            "agent `{}` is not approved on this machine; approve it before installing",
            plan.agent
        )));
    }
    if let Err(failure) = apply_inner(plan, env, runner) {
        state.schema = STATE_SCHEMA;
        state.agent = plan.agent.clone();
        state.flow = plan.flow.clone();
        state.repo = Some(plan.repo.display().to_string());
        state.policy = Some(stamp_policy(&plan.policy));
        state.last_error = Some(failure.error.to_string());
        if failure.rollback_failed {
            // Files on disk may belong to neither policy, so the previous
            // materialization record must no longer claim they are current.
            state.materialized = None;
        }
        let _ = save_state(env, &state);
        return Err(failure.error);
    }
    state.schema = STATE_SCHEMA;
    state.agent = plan.agent.clone();
    state.flow = plan.flow.clone();
    state.repo = Some(plan.repo.display().to_string());
    state.policy = Some(stamp_policy(&plan.policy));
    state.declined_at = None;
    state.last_error = None;
    state.materialized = Some(Materialized {
        policy_hash: plan.policy.content_hash(),
        at: crate::run::timestamp(SystemTime::now()),
        opencode: plan.opencode.as_ref().map(|opencode| opencode.path.clone()),
        dsh: plan.dsh.as_ref().map(|dsh| DshInstalled {
            package: dsh.package.clone(),
            preset: dsh.preset.clone(),
            bundle: dsh.bundle_dir.clone(),
            base_version: dsh.base_version.clone(),
            base_hash: dsh.base_hash.clone(),
        }),
        caveats: plan.caveats.clone(),
    });
    save_state(env, &state)?;
    Ok(state)
}

struct ApplyFailure {
    error: Error,
    /// Whether restoring the pre-apply files or skill root failed, meaning
    /// disk no longer reliably matches `state.materialized`.
    rollback_failed: bool,
}

struct FileBackup {
    path: PathBuf,
    previous: Option<String>,
}

impl FileBackup {
    fn capture(path: &Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => Ok(Self {
                path: path.to_path_buf(),
                previous: Some(text),
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self {
                path: path.to_path_buf(),
                previous: None,
            }),
            Err(error) => Err(Error::io(path, error)),
        }
    }

    fn restore(&self) -> Result<()> {
        match &self.previous {
            Some(text) => crate::artifact::write_atomic(&self.path, text),
            None => match fs::remove_file(&self.path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(Error::io(&self.path, error)),
            },
        }
    }
}

/// Holds the pre-apply skill root aside by rename so a failed apply can put
/// the exact previous links (or absence of the root) back without copying.
struct SkillRootBackup {
    target: PathBuf,
    staging: PathBuf,
    had_previous: bool,
}

impl SkillRootBackup {
    fn stage(dir: &Path) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let parent = dir
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(|error| Error::io(parent, error))?;
        let name = dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "skills".to_owned());
        let staging = parent.join(format!(
            ".{name}.backup.{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let had_previous = match fs::symlink_metadata(dir) {
            Ok(_) => {
                fs::rename(dir, &staging).map_err(|error| Error::io(dir, error))?;
                true
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(Error::io(dir, error)),
        };
        Ok(Self {
            target: dir.to_path_buf(),
            staging,
            had_previous,
        })
    }

    fn restore(&self) -> Result<()> {
        remove_entry(&self.target)?;
        if self.had_previous {
            fs::rename(&self.staging, &self.target)
                .map_err(|error| Error::io(&self.target, error))?;
        }
        Ok(())
    }

    fn discard(&self) {
        if self.had_previous {
            let _ = fs::remove_dir_all(&self.staging);
        }
    }
}

fn remove_entry(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.is_dir() {
                fs::remove_dir_all(path).map_err(|error| Error::io(path, error))
            } else {
                fs::remove_file(path).map_err(|error| Error::io(path, error))
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::io(path, error)),
    }
}

fn apply_inner(
    plan: &InstallPlan,
    env: &MachineEnv,
    runner: &mut dyn CommandRunner,
) -> std::result::Result<(), ApplyFailure> {
    let clean = |error| ApplyFailure {
        error,
        rollback_failed: false,
    };
    let opencode_copy = plan.opencode.as_ref().map(|_| {
        agent_dir(env, &plan.agent)
            .join("opencode")
            .join(format!("{}.md", plan.agent))
    });

    // Refuse a foreign OpenCode file and validate the manifest edit before
    // moving or writing anything, so pre-validation failures write nothing.
    if let Some(opencode) = &plan.opencode
        && let Ok(existing) = fs::read_to_string(&opencode.path)
        && !is_our_opencode_file(&plan.agent, &existing)
    {
        return Err(clean(Error::Flow(format!(
            "the OpenCode agent file at {} is not a warp-flow agent file; refusing to \
             overwrite it",
            opencode.path.display()
        ))));
    }

    // Re-read the shared manifest under the lock: a plan computed before
    // another agent's install must not write its stale copy over a newer
    // manifest. The additive edit keeps every other bundle and dependency.
    let mut manifest_edit = None;
    if let Some(dsh) = &plan.dsh {
        let current = match fs::read_to_string(&dsh.manifest) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                dsh.manifest_before.clone()
            }
            Err(error) => return Err(clean(Error::io(&dsh.manifest, error))),
        };
        let after = edit_dsh_manifest(&current, &dsh.package, &dsh.bundle_dir)
            .map_err(|reason| Error::Flow(format!("{}: {reason}", dsh.manifest.display())))
            .map_err(&clean)?;
        manifest_edit = Some((current, after));
    }

    let mut file_backups = Vec::new();
    if let (Some(opencode), Some(copy)) = (&plan.opencode, &opencode_copy) {
        file_backups.push(FileBackup::capture(&opencode.path).map_err(&clean)?);
        file_backups.push(FileBackup::capture(copy).map_err(&clean)?);
    }
    if let Some(dsh) = &plan.dsh {
        file_backups
            .push(FileBackup::capture(&dsh.bundle_dir.join("package.json")).map_err(&clean)?);
        file_backups
            .push(FileBackup::capture(&dsh.bundle_dir.join("cordis.patch.yml")).map_err(&clean)?);
        file_backups.push(FileBackup::capture(&dsh.backup).map_err(&clean)?);
        file_backups.push(FileBackup::capture(&dsh.manifest).map_err(&clean)?);
    }

    let skill_backup = plan
        .skills
        .as_ref()
        .map(|skills| SkillRootBackup::stage(&skills.dir))
        .transpose()
        .map_err(&clean)?;

    let result = (|| -> Result<()> {
        if let (Some(opencode), Some(copy)) = (&plan.opencode, &opencode_copy) {
            crate::artifact::write_atomic(copy, &opencode.contents)?;
            crate::artifact::write_atomic(&opencode.path, &opencode.contents)?;
        }
        if let Some(dsh) = &plan.dsh {
            crate::artifact::write_atomic(&dsh.bundle_dir.join("package.json"), &dsh.package_json)?;
            crate::artifact::write_atomic(&dsh.bundle_dir.join("cordis.patch.yml"), &dsh.patch)?;
        }
        if let Some(skills) = &plan.skills {
            install_skill_root(skills)?;
        }
        if let (Some(dsh), Some((current, after))) = (&plan.dsh, &manifest_edit) {
            crate::artifact::write_atomic(&dsh.backup, current)?;
            crate::artifact::write_atomic(&dsh.manifest, after)?;
            runner.run(&dsh.install)?;
        }
        Ok(())
    })();

    match result {
        Ok(()) => {
            if let Some(backup) = &skill_backup {
                backup.discard();
            }
            Ok(())
        }
        Err(error) => {
            let mut rollback_errors = Vec::new();
            if let Some(backup) = &skill_backup
                && let Err(restore_error) = backup.restore()
            {
                rollback_errors.push(format!(
                    "skill root {}: {restore_error}",
                    backup.target.display()
                ));
            }
            for backup in file_backups.iter().rev() {
                if let Err(restore_error) = backup.restore() {
                    rollback_errors.push(format!("{}: {restore_error}", backup.path.display()));
                }
            }
            if rollback_errors.is_empty() {
                Err(clean(error))
            } else {
                Err(ApplyFailure {
                    error: Error::Flow(format!(
                        "{error}; restoring the previous files also failed: {}",
                        rollback_errors.join("; ")
                    )),
                    rollback_failed: true,
                })
            }
        }
    }
}

fn install_skill_root(plan: &SkillRootPlan) -> Result<()> {
    // Build the whole root in a sibling temporary directory, then swap it
    // into place. A concurrent reader of the DSH skill root therefore sees
    // either the old complete set or the new complete set, never a
    // half-populated directory. Same-parent placement keeps the rename on one
    // filesystem.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = plan
        .dir
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|error| Error::io(parent, error))?;
    let name = plan
        .dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "skills".to_owned());
    let unique = format!(
        "{}.{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let temporary = parent.join(format!(".{name}.tmp.{unique}"));
    let _ = fs::remove_dir_all(&temporary);
    fs::create_dir_all(&temporary).map_err(|error| Error::io(&temporary, error))?;
    let build = (|| -> Result<()> {
        for link in &plan.links {
            let relative = link.target.strip_prefix(&plan.dir).unwrap_or(&link.target);
            let target = temporary.join(relative);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|error| Error::io(parent, error))?;
            }
            link_skill(&link.source, &target)?;
        }
        Ok(())
    })();
    if let Err(error) = build {
        let _ = fs::remove_dir_all(&temporary);
        return Err(error);
    }
    let existing = fs::symlink_metadata(&plan.dir).is_ok();
    if existing {
        let backup = parent.join(format!(".{name}.old.{unique}"));
        let _ = fs::remove_dir_all(&backup);
        if let Err(error) = fs::rename(&plan.dir, &backup) {
            let _ = fs::remove_dir_all(&temporary);
            return Err(Error::io(&plan.dir, error));
        }
        if let Err(error) = fs::rename(&temporary, &plan.dir) {
            let _ = fs::rename(&backup, &plan.dir);
            let _ = fs::remove_dir_all(&temporary);
            return Err(Error::io(&plan.dir, error));
        }
        let _ = fs::remove_dir_all(&backup);
    } else if let Err(error) = fs::rename(&temporary, &plan.dir) {
        let _ = fs::remove_dir_all(&temporary);
        return Err(Error::io(&plan.dir, error));
    }
    Ok(())
}

#[cfg(unix)]
fn link_skill(source: &Path, target: &Path) -> Result<()> {
    std::os::unix::fs::symlink(source, target).map_err(|error| Error::io(target, error))
}

#[cfg(not(unix))]
fn link_skill(source: &Path, target: &Path) -> Result<()> {
    if source.is_dir() {
        copy_dir(source, target)
    } else {
        fs::copy(source, target)
            .map(|_| ())
            .map_err(|error| Error::io(target, error))
    }
}

#[cfg(not(unix))]
fn copy_dir(source: &Path, target: &Path) -> Result<()> {
    fs::create_dir_all(target).map_err(|error| Error::io(target, error))?;
    for entry in fs::read_dir(source).map_err(|error| Error::io(source, error))? {
        let entry = entry.map_err(|error| Error::io(source, error))?;
        let from = entry.path();
        let to = target.join(entry.file_name());
        if from.is_dir() {
            copy_dir(&from, &to)?;
        } else {
            fs::copy(&from, &to)
                .map(|_| ())
                .map_err(|error| Error::io(&to, error))?;
        }
    }
    Ok(())
}

/// Remove the agent's files, its DSH profile entry and its machine record.
///
/// The DSH profile manifest is edited and its package manager re-run first; a
/// failed command restores the manifest and leaves everything else in place.
/// An OpenCode file without our marker is someone else's and is left alone.
///
/// # Errors
///
/// [`Error::Flow`] for a failed install command or an unreadable manifest,
/// [`Error::Io`] for a filesystem failure.
pub fn uninstall(env: &MachineEnv, agent: &str, runner: &mut dyn CommandRunner) -> Result<()> {
    let _agent_lock = lock_agent(env, agent)?;
    let _manifest_lock = lock_manifest(env)?;
    let package = format!("{BUNDLE_PREFIX}{agent}");
    let manifest = dsh_profile_manifest(env);
    if manifest.is_file() {
        let current = fs::read_to_string(&manifest).map_err(|error| Error::io(&manifest, error))?;
        let (next, changed) = remove_dsh_manifest(&current, &package)
            .map_err(|reason| Error::Flow(format!("{}: {reason}", manifest.display())))?;
        if changed {
            crate::artifact::write_atomic(&manifest, &next)?;
            let command = dsh_install_command(env);
            if let Err(error) = runner.run(&command) {
                let _ = crate::artifact::write_atomic(&manifest, &current);
                return Err(error);
            }
        }
    }
    let opencode = opencode_agent_path(env, agent);
    if let Ok(text) = fs::read_to_string(&opencode)
        && is_our_opencode_file(agent, &text)
    {
        match fs::remove_file(&opencode) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(Error::io(&opencode, error)),
        }
    }
    let dir = agent_dir(env, agent);
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|error| Error::io(&dir, error))?;
    }
    Ok(())
}

/// Every flow-agent install recorded on this machine, sorted by agent id.
///
/// A missing `agents` folder is an empty list; a record that does not parse is
/// skipped so one broken file cannot hide the others from Settings.
///
/// # Errors
///
/// [`Error::Io`] when the agents folder itself cannot be read.
pub fn installed_agents(env: &MachineEnv) -> Result<Vec<AgentState>> {
    let folder = env.warp_flow_home.join("agents");
    let entries = match fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(Error::io(&folder, error)),
    };
    let mut states = Vec::new();
    for entry in entries.flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        let Some(agent) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if let Ok(Some(state)) = load_state(env, &agent) {
            states.push(state);
        }
    }
    states.sort_by(|left, right| left.agent.cmp(&right.agent));
    Ok(states)
}

/// Why an installed agent no longer has a live policy in its repository, or
/// `None` while that flow still carries a valid policy for this agent.
///
/// An orphan is only removed by an explicit Remove in Settings, never
/// automatically. The repository is read with the engine's flow discovery so
/// a broken policy, a renamed flow or a deleted repository all read as the
/// same orphaned install.
pub fn orphan_reason(state: &AgentState) -> Option<String> {
    let Some(repo) = state.repo.as_deref() else {
        return Some("the install names no repository".to_owned());
    };
    let root = Path::new(repo);
    if !root.is_dir() {
        return Some(format!(
            "the repository {} no longer exists",
            root.display()
        ));
    }
    let set = match crate::flows::FlowSet::discover(root) {
        Ok(set) => set,
        Err(error) => {
            return Some(format!(
                "the repository {} could not be read: {error}",
                root.display()
            ));
        }
    };
    let Some(entry) = set
        .entries()
        .iter()
        .find(|entry| entry.id.as_deref() == Some(state.flow.as_str()))
    else {
        return Some(format!(
            "the flow `{}` is no longer in {}",
            state.flow,
            root.display()
        ));
    };
    if let Some(policy) = &entry.policy {
        if policy.agent == state.agent {
            return None;
        }
        return Some(format!(
            "the flow `{}` is now owned by agent `{}`",
            state.flow, policy.agent
        ));
    }
    Some(entry.policy_problem.as_deref().map_or_else(
        || {
            format!(
                "the flow `{}` has no agent policy for `{}`",
                state.flow, state.agent
            )
        },
        |problem| format!("the flow's agent policy no longer applies: {problem}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::isolation::Policy;
    use crate::test_support::TempDir;
    use std::fs;
    use std::path::{Path, PathBuf};

    const AGENT: &str = "warp-flow-demo-flow-7f3a01";
    const PROFILE_MANIFEST: &str = r#"{
  "name": "dsh-profile-web",
  "private": true,
  "dependencies": {
    "keep-me": "1.0.0"
  },
  "dsh": {
    "profile": {
      "bundles": [
        "@deepseek-ai/dsh-base"
      ]
    }
  }
}
"#;

    #[derive(Default)]
    struct RecordingRunner {
        commands: Vec<PlannedCommand>,
        fail: bool,
    }

    impl CommandRunner for RecordingRunner {
        fn run(&mut self, command: &PlannedCommand) -> Result<()> {
            self.commands.push(command.clone());
            if self.fail {
                return Err(Error::Flow("the install command failed".to_owned()));
            }
            Ok(())
        }
    }

    fn policy(flow: &str) -> Policy {
        let mut policy = Policy::base(flow, AGENT, vec!["code".to_owned()]);
        policy.revision = 3;
        policy
    }

    /// A machine with both harness configs and a repo with no skills.
    fn machine(dir: &TempDir) -> (MachineEnv, PathBuf) {
        let home = dir.path().join("home");
        let dsh_home = home.join(".dsh");
        let opencode_config = home.join(".config/opencode");
        let warp_flow_home = home.join(".warp/flow");
        fs::create_dir_all(dsh_home.join("profiles/web")).expect("DSH profile folder");
        fs::create_dir_all(&opencode_config).expect("OpenCode config folder");
        fs::write(dsh_home.join("profiles/web/package.json"), PROFILE_MANIFEST)
            .expect("DSH profile manifest");
        let repo = dir.path().join("repo");
        fs::create_dir_all(&repo).expect("repo folder");
        let env = MachineEnv {
            home,
            dsh_home,
            opencode_config,
            warp_flow_home,
        };
        (env, repo)
    }

    fn install(plan: &InstallPlan, env: &MachineEnv, repo: &Path) -> AgentState {
        approve(env, &plan.policy, repo).expect("approve");
        apply(plan, env, &mut RecordingRunner::default()).expect("apply")
    }

    #[test]
    fn the_plan_lists_both_definitions_and_writes_nothing() {
        let dir = TempDir::new();
        let (env, repo) = machine(&dir);
        let policy = policy("example");
        let plan = plan(&policy, &repo, &env).expect("plan");

        let opencode = plan.opencode.as_ref().expect("an OpenCode plan");
        assert_eq!(opencode.path, opencode_agent_path(&env, AGENT));
        assert!(
            opencode
                .contents
                .starts_with(&format!("<!-- warp-flow agent: {AGENT} ")),
            "{}",
            opencode.contents
        );
        assert!(
            opencode.contents.contains("mode: primary"),
            "{}",
            opencode.contents
        );
        assert!(
            opencode.contents.contains("\"*\": deny"),
            "{}",
            opencode.contents
        );
        assert!(
            opencode.contents.contains("webfetch: deny"),
            "{}",
            opencode.contents
        );

        let dsh = plan.dsh.as_ref().expect("a DSH plan");
        assert_eq!(dsh.package, format!("warp-flow-agent-{AGENT}"));
        assert_eq!(dsh.preset, format!("preset-{AGENT}"));
        assert_eq!(dsh.bundle_dir, dsh_bundle_dir(&env, AGENT));
        assert_eq!(dsh.install.program, "dsh");
        assert_eq!(dsh.install.args, ["plugin", "--profile", "web", "install"]);
        assert_eq!(dsh.install.cwd, env.dsh_home.join("profiles/web"));
        assert!(
            dsh.install
                .env
                .contains(&("DSH_HOME".to_owned(), env.dsh_home.display().to_string()))
        );
        let package: serde_json::Value =
            serde_json::from_str(&dsh.package_json).expect("bundle manifest");
        assert_eq!(package["name"], format!("warp-flow-agent-{AGENT}"));
        assert_eq!(package["dsh"]["bundle"]["patch"], "./cordis.patch.yml");
        assert!(
            dsh.patch.contains(&format!("- id: preset-{AGENT}")),
            "{}",
            dsh.patch
        );
        assert!(dsh.patch.contains(&format!("id: {AGENT}")), "{}", dsh.patch);
        assert!(dsh.patch.contains("order: 90"), "{}", dsh.patch);
        for kept in ["id: persona", "id: tool-fs", "id: compaction"] {
            assert!(dsh.patch.contains(kept), "{kept} missing:\n{}", dsh.patch);
        }
        for denied in [
            "skill-filesystem",
            "tool-skill",
            "tool-web",
            "delegation",
            "plan-mode",
            "tool-plugin-manager",
            "tool-document",
            "present",
        ] {
            assert!(
                !dsh.patch.contains(denied),
                "`{denied}` is denied by default:\n{}",
                dsh.patch
            );
        }
        let manifest: serde_json::Value =
            serde_json::from_str(&dsh.manifest_after).expect("manifest");
        assert_eq!(
            manifest["dependencies"][&dsh.package],
            format!("link:{}", dsh.bundle_dir.display())
        );
        assert!(
            manifest["dsh"]["profile"]["bundles"]
                .as_array()
                .expect("bundles")
                .iter()
                .any(|entry| entry == &serde_json::Value::String(dsh.package.clone())),
            "the bundle is listed: {manifest}"
        );
        assert_eq!(manifest["dependencies"]["keep-me"], "1.0.0");
        assert!(dsh.manifest_before.contains("keep-me"));
        assert!(plan.caveats.is_empty(), "{:?}", plan.caveats);

        assert!(!opencode_agent_path(&env, AGENT).exists());
        assert!(!dsh_bundle_dir(&env, AGENT).exists());
        assert!(!state_path(&env, AGENT).exists());
        assert_eq!(
            fs::read_to_string(dsh_profile_manifest(&env)).expect("manifest"),
            PROFILE_MANIFEST
        );
    }

    #[test]
    fn applying_the_plan_installs_both_definitions_and_records_the_state() {
        let dir = TempDir::new();
        let (env, repo) = machine(&dir);
        let policy = policy("example");
        let plan = plan(&policy, &repo, &env).expect("plan");

        approve(&env, &policy, &repo).expect("approve");
        let mut runner = RecordingRunner::default();
        let state = apply(&plan, &env, &mut runner).expect("apply");
        assert_eq!(runner.commands.len(), 1, "the DSH install command runs");

        let opencode = opencode_agent_path(&env, AGENT);
        assert_eq!(
            fs::read_to_string(&opencode).expect("OpenCode agent"),
            plan.opencode.as_ref().expect("plan").contents
        );
        assert!(dsh_bundle_dir(&env, AGENT).join("package.json").is_file());
        assert!(
            dsh_bundle_dir(&env, AGENT)
                .join("cordis.patch.yml")
                .is_file()
        );
        let dsh = plan.dsh.as_ref().expect("plan");
        assert_eq!(
            fs::read_to_string(dsh_profile_manifest(&env)).expect("manifest"),
            dsh.manifest_after
        );
        assert_eq!(
            fs::read_to_string(&dsh.backup).expect("the backup"),
            dsh.manifest_before
        );

        assert!(state.approved_at.is_some());
        assert!(state.declined_at.is_none());
        let materialized = state.materialized.clone().expect("materialized");
        assert_eq!(materialized.policy_hash, policy.content_hash());
        assert_eq!(materialized.opencode.as_deref(), Some(opencode.as_path()));
        let installed = materialized.dsh.as_ref().expect("dsh install");
        assert_eq!(installed.package, dsh.package);
        assert_eq!(installed.preset, dsh.preset);
        assert_eq!(installed.base_hash, dsh_base_hash());
        assert!(is_current(&env, &policy));
        assert_eq!(load_state(&env, AGENT).expect("state"), Some(state));

        // Applying the same plan again is idempotent: one bundle entry, one
        // dependency, one bundle listing.
        let mut runner = RecordingRunner::default();
        apply(&plan, &env, &mut runner).expect("apply again");
        let manifest: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(dsh_profile_manifest(&env)).expect("manifest"),
        )
        .expect("JSON");
        let bundles = manifest["dsh"]["profile"]["bundles"]
            .as_array()
            .expect("bundles");
        assert_eq!(
            bundles
                .iter()
                .filter(|entry| entry.as_str() == Some(dsh.package.as_str()))
                .count(),
            1
        );
        assert_eq!(bundles[0], "@deepseek-ai/dsh-base");
    }

    #[test]
    fn a_named_skill_is_mounted_as_a_restricted_root() {
        let dir = TempDir::new();
        let (env, repo) = machine(&dir);
        fs::create_dir_all(repo.join(".agents/skills/alpha")).expect("skill folder");
        fs::write(
            repo.join(".agents/skills/alpha/SKILL.md"),
            "---\nname: alpha\ndescription: test\n---\n# Alpha\n",
        )
        .expect("skill file");
        fs::create_dir_all(repo.join(".opencode/skills")).expect("flat skill folder");
        fs::write(
            repo.join(".opencode/skills/beta.md"),
            "---\nname: beta\ndescription: test\n---\n# Beta\n",
        )
        .expect("flat skill");

        let mut policy = policy("example");
        policy.skills = vec!["alpha".to_owned(), "beta".to_owned()];
        let first = plan(&policy, &repo, &env).expect("plan");

        let opencode = first.opencode.as_ref().expect("plan");
        assert!(opencode.contents.contains("\"*\": deny"));
        assert!(
            opencode.contents.contains("\"alpha\": allow"),
            "{}",
            opencode.contents
        );
        assert!(
            opencode.contents.contains("\"beta\": allow"),
            "{}",
            opencode.contents
        );

        let skills = first.skills.as_ref().expect("a skill root");
        assert_eq!(skills.dir, skill_root(&env, AGENT));
        assert_eq!(skills.links.len(), 2);
        assert_eq!(skills.links[0].source, repo.join(".agents/skills/alpha"));
        assert_eq!(skills.links[0].target, skills.dir.join("alpha"));
        assert_eq!(
            skills.links[1].source,
            repo.join(".opencode/skills/beta.md")
        );
        assert_eq!(skills.links[1].target, skills.dir.join("beta.md"));

        let dsh = first.dsh.as_ref().expect("plan");
        assert!(dsh.patch.contains("skill-filesystem"), "{}", dsh.patch);
        assert!(dsh.patch.contains("tool-skill"), "{}", dsh.patch);
        assert!(
            dsh.patch.contains("includeDefaultRoots: false"),
            "{}",
            dsh.patch
        );
        assert!(
            dsh.patch.contains(&skills.dir.display().to_string()),
            "{}",
            dsh.patch
        );
        assert!(first.caveats.is_empty(), "{:?}", first.caveats);

        install(&first, &env, &repo);
        let root = skill_root(&env, AGENT);
        assert!(
            fs::read_to_string(root.join("alpha/SKILL.md"))
                .expect("the directory bundle is readable through the link")
                .contains("# Alpha")
        );
        assert!(
            fs::read_to_string(root.join("beta.md"))
                .expect("the flat skill is readable through the link")
                .contains("# Beta")
        );

        policy.skills = vec!["ghost".to_owned()];
        let error = plan(&policy, &repo, &env).expect_err("no such skill");
        assert!(
            error.to_string().contains("ghost"),
            "the refusal names the missing skill: {error}"
        );
    }

    #[test]
    fn capabilities_change_the_dsh_plugins_and_opencode_permissions() {
        let dir = TempDir::new();
        let (env, repo) = machine(&dir);
        let mut policy = policy("example");
        policy.capabilities.web = true;
        policy.capabilities.subagents = true;
        policy.capabilities.workflow = true;
        policy.capabilities.plan_mode = true;
        policy.capabilities.plugins = true;
        policy.capabilities.present = true;

        let plan = plan(&policy, &repo, &env).expect("plan");
        let dsh = plan.dsh.as_ref().expect("plan");
        for kept in [
            "tool-web",
            "delegation",
            "workflow-ptc",
            "plan-mode",
            "tool-plugin-manager",
            "tool-plugin-market",
            "present",
            "tool-document",
        ] {
            assert!(
                dsh.patch.contains(kept),
                "granted `{kept}` is kept:\n{}",
                dsh.patch
            );
        }
        let opencode = plan.opencode.as_ref().expect("plan");
        assert!(!opencode.contents.contains("webfetch: deny"));
        assert!(!opencode.contents.contains("websearch: deny"));
        assert!(!opencode.contents.contains("task: deny"));
        for capability in ["workflow", "plan_mode", "plugins", "present"] {
            assert!(
                plan.caveats
                    .iter()
                    .any(|caveat| caveat.contains(capability) && caveat.contains("opencode-v2")),
                "the unenforceable `{capability}` is named: {:?}",
                plan.caveats
            );
        }
    }

    #[test]
    fn workflow_without_subagents_is_reported_as_not_enforceable_on_dsh() {
        let dir = TempDir::new();
        let (env, repo) = machine(&dir);
        let mut policy = policy("example");
        policy.capabilities.workflow = true;
        let plan = plan(&policy, &repo, &env).expect("plan");
        let dsh = plan.dsh.as_ref().expect("plan");
        assert!(
            !dsh.patch.contains("delegation"),
            "the delegation group is denied with subagents:\n{}",
            dsh.patch
        );
        assert!(
            plan.caveats
                .iter()
                .any(|caveat| caveat.contains("workflow") && caveat.contains("DSH")),
            "{:?}",
            plan.caveats
        );
    }

    #[test]
    fn apply_requires_approval_and_a_failed_install_is_rolled_back() {
        let dir = TempDir::new();
        let (env, repo) = machine(&dir);
        let policy = policy("example");
        let plan = plan(&policy, &repo, &env).expect("plan");

        let mut runner = RecordingRunner::default();
        let error = apply(&plan, &env, &mut runner).expect_err("approval is required");
        assert!(
            error.to_string().contains("not approved"),
            "the refusal says what is missing: {error}"
        );
        assert!(!opencode_agent_path(&env, AGENT).exists());
        assert!(runner.commands.is_empty());
        assert_eq!(
            fs::read_to_string(dsh_profile_manifest(&env)).expect("manifest"),
            PROFILE_MANIFEST
        );

        approve(&env, &policy, &repo).expect("approve");
        let mut failing = RecordingRunner {
            fail: true,
            ..RecordingRunner::default()
        };
        let error = apply(&plan, &env, &mut failing).expect_err("the DSH command fails");
        assert!(error.to_string().contains("install"), "{error}");
        assert_eq!(
            fs::read_to_string(dsh_profile_manifest(&env)).expect("manifest"),
            PROFILE_MANIFEST,
            "the profile manifest is restored"
        );
        let state = load_state(&env, AGENT)
            .expect("state")
            .expect("a state record");
        assert!(state.approved_at.is_some());
        let last_error = state.last_error.as_deref().expect("an error is recorded");
        assert!(last_error.contains("install"), "{last_error}");
        assert!(!is_current(&env, &policy));

        let mut runner = RecordingRunner::default();
        let state = apply(&plan, &env, &mut runner).expect("a retry succeeds");
        assert!(state.last_error.is_none());
        assert!(is_current(&env, &policy));
    }

    #[test]
    fn decline_is_remembered_and_approval_clears_it() {
        let dir = TempDir::new();
        let (env, repo) = machine(&dir);
        let policy = policy("example");
        let state = decline(&env, &policy, &repo).expect("decline");
        assert!(state.approved_at.is_none());
        assert!(state.declined_at.is_some());
        assert!(!is_approved(&env, AGENT));
        assert!(is_declined(&env, AGENT));

        let state = approve(&env, &policy, &repo).expect("approve after a decline");
        assert!(state.approved_at.is_some());
        assert!(state.declined_at.is_none());
        assert!(is_approved(&env, AGENT));
        assert!(!is_declined(&env, AGENT));
    }

    #[test]
    fn uninstall_removes_our_files_and_leaves_foreign_ones() {
        let dir = TempDir::new();
        let (env, repo) = machine(&dir);
        let policy = policy("example");
        let plan = plan(&policy, &repo, &env).expect("plan");
        approve(&env, &policy, &repo).expect("approve");
        let mut runner = RecordingRunner::default();
        apply(&plan, &env, &mut runner).expect("install");

        uninstall(&env, AGENT, &mut runner).expect("uninstall");
        assert!(!opencode_agent_path(&env, AGENT).exists());
        assert!(!state_path(&env, AGENT).exists());
        assert!(!dsh_bundle_dir(&env, AGENT).exists());
        let manifest: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(dsh_profile_manifest(&env)).expect("manifest"),
        )
        .expect("JSON");
        let dsh = plan.dsh.as_ref().expect("plan");
        assert!(manifest["dependencies"].get(&dsh.package).is_none());
        assert!(
            !manifest["dsh"]["profile"]["bundles"]
                .as_array()
                .expect("bundles")
                .iter()
                .any(|entry| entry.as_str() == Some(dsh.package.as_str())),
            "{manifest}"
        );
        assert_eq!(manifest["dependencies"]["keep-me"], "1.0.0");

        // Uninstalling again finds nothing to change and runs no command.
        let before = runner.commands.len();
        uninstall(&env, AGENT, &mut runner).expect("uninstall again");
        assert_eq!(runner.commands.len(), before);

        // A foreign file at an agent's path is not deleted.
        let foreign = opencode_agent_path(&env, "warp-flow-other-flow-abcdef");
        fs::create_dir_all(foreign.parent().expect("agents folder")).expect("agents folder");
        fs::write(&foreign, "someone else's agent").expect("foreign file");
        uninstall(&env, "warp-flow-other-flow-abcdef", &mut runner).expect("uninstall unknown");
        assert_eq!(
            fs::read_to_string(&foreign).expect("foreign file"),
            "someone else's agent"
        );
    }

    #[test]
    fn a_machine_without_harness_configs_plans_no_install_and_says_why() {
        let dir = TempDir::new();
        let home = dir.path().join("home");
        let dsh_home = home.join(".dsh");
        let opencode_config = home.join(".config/opencode");
        let warp_flow_home = home.join(".warp/flow");
        let env = MachineEnv {
            home,
            dsh_home,
            opencode_config,
            warp_flow_home,
        };
        let repo = dir.path().join("repo");
        fs::create_dir_all(&repo).expect("repo");
        let plan = plan(&policy("example"), &repo, &env).expect("plan");
        assert!(plan.opencode.is_none());
        assert!(plan.dsh.is_none());
        assert!(
            plan.caveats
                .iter()
                .any(|caveat| caveat.contains("OpenCode")),
            "{:?}",
            plan.caveats
        );
        assert!(
            plan.caveats.iter().any(|caveat| caveat.contains("DSH")),
            "{:?}",
            plan.caveats
        );
    }

    #[test]
    fn a_changed_policy_is_outdated_until_reapplied() {
        let dir = TempDir::new();
        let (env, repo) = machine(&dir);
        let mut policy = policy("example");
        let first = plan(&policy, &repo, &env).expect("plan");
        install(&first, &env, &repo);
        assert!(is_current(&env, &policy));

        policy.capabilities.web = true;
        assert!(!is_current(&env, &policy));
        let changed = plan(&policy, &repo, &env).expect("plan the change");
        apply(&changed, &env, &mut RecordingRunner::default()).expect("apply the change");
        assert!(is_current(&env, &policy));
    }

    #[test]
    fn a_foreign_opencode_file_is_not_overwritten() {
        let dir = TempDir::new();
        let (env, repo) = machine(&dir);
        let path = opencode_agent_path(&env, AGENT);
        fs::create_dir_all(path.parent().expect("agents folder")).expect("agents folder");
        fs::write(&path, "someone else's agent").expect("foreign file");
        let error = plan(&policy("example"), &repo, &env).expect_err("foreign file");
        let text = error.to_string();
        assert!(
            text.contains("not a warp-flow agent file") && text.contains(AGENT),
            "{text}"
        );
    }

    #[test]
    fn installed_agents_lists_records_and_orphan_reason_follows_the_policy() {
        let dir = TempDir::new();
        let (env, repo) = machine(&dir);
        assert!(installed_agents(&env).expect("list").is_empty());

        let workflow = crate::graph::Workflow::parse(
            "schema = 3\nname = \"example\"\nrevision = 1\n\n[[step]]\nid = \"code\"\nkind = \
             \"harness\"\nskill = \"code\"\nagent = \"warp-flow-demo-flow-7f3a01\"\n",
        )
        .expect("the workflow parses");
        let policy = policy("example");
        crate::isolation::create_flow_with_policy(&repo, &workflow, &policy)
            .expect("the flow and policy");
        approve(&env, &policy, &repo).expect("approve");
        let listed = installed_agents(&env).expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].agent, AGENT);
        assert_eq!(
            listed[0].repo.as_deref(),
            Some(repo.to_string_lossy().as_ref())
        );
        assert_eq!(orphan_reason(&listed[0]), None, "the policy is live");

        // A policy removed outside Flow leaves an orphan Settings names.
        fs::remove_file(crate::layout::agent_policy_file(&repo, AGENT)).expect("remove policy");
        let reason = orphan_reason(&listed[0]).expect("orphan after policy removal");
        assert!(reason.contains("no agent policy"), "{reason}");

        // The flow disappearing is an orphan too.
        fs::remove_file(crate::layout::workflow_file(&repo)).expect("remove flow");
        let reason = orphan_reason(&listed[0]).expect("orphan after flow removal");
        assert!(reason.contains("no longer in"), "{reason}");

        // A missing repository names itself.
        let missing = TempDir::new();
        let mut state = listed[0].clone();
        state.repo = Some(missing.path().join("gone").display().to_string());
        let reason = orphan_reason(&state).expect("orphan when the repo is gone");
        assert!(reason.contains("no longer exists"), "{reason}");

        // An install with no repository recorded is an orphan, not a panic.
        state.repo = None;
        assert_eq!(
            orphan_reason(&state).as_deref(),
            Some("the install names no repository")
        );
    }

    #[test]
    fn installed_agents_skips_a_broken_state_and_sorts_by_agent() {
        let dir = TempDir::new();
        let (env, repo) = machine(&dir);
        let second = "warp-flow-demo-flow-7f3a02";
        let mut other = policy("other");
        other.agent = second.to_owned();
        approve(&env, &policy("example"), &repo).expect("approve the first");
        approve(&env, &other, &repo).expect("approve the second");
        let broken = agent_dir(&env, "warp-flow-broken-flow-ffffff");
        fs::create_dir_all(&broken).expect("broken folder");
        fs::write(broken.join("state.json"), "{not json").expect("broken state");
        let listed = installed_agents(&env).expect("list");
        assert_eq!(
            listed
                .iter()
                .map(|state| state.agent.as_str())
                .collect::<Vec<_>>(),
            vec![AGENT, second]
        );
    }

    #[test]
    fn a_wildcard_allows_every_installed_skill_at_install_time() {
        let dir = TempDir::new();
        let (env, repo) = machine(&dir);
        fs::create_dir_all(repo.join(".agents/skills/alpha")).expect("skill folder");
        fs::write(
            repo.join(".agents/skills/alpha/SKILL.md"),
            "---\nname: alpha\ndescription: test\n---\n# Alpha\n",
        )
        .expect("skill file");
        fs::create_dir_all(repo.join(".opencode/skills")).expect("flat skill folder");
        fs::write(
            repo.join(".opencode/skills/beta.md"),
            "---\nname: beta\ndescription: test\n---\n# Beta\n",
        )
        .expect("flat skill");
        fs::create_dir_all(env.home.join(".agents/skills/gamma")).expect("user skill folder");
        fs::write(
            env.home.join(".agents/skills/gamma/SKILL.md"),
            "---\nname: gamma\ndescription: test\n---\n# Gamma\n",
        )
        .expect("user skill");

        let mut policy = policy("example");
        policy.skills = vec!["*".to_owned()];
        let first = plan(&policy, &repo, &env).expect("plan");

        let opencode = first.opencode.as_ref().expect("OpenCode plan");
        assert!(opencode.contents.contains("\"*\": deny"));
        for skill in ["alpha", "beta", "gamma"] {
            assert!(
                opencode.contents.contains(&format!("\"{skill}\": allow")),
                "{skill} is allowed by the wildcard:\n{}",
                opencode.contents
            );
        }
        let skills = first.skills.as_ref().expect("a skill root");
        assert_eq!(skills.dir, skill_root(&env, AGENT));
        let names: Vec<&str> = skills
            .links
            .iter()
            .map(|link| {
                link.target
                    .file_name()
                    .and_then(|name| name.to_str())
                    .expect("link name")
            })
            .collect();
        assert_eq!(
            names,
            ["alpha", "beta.md", "gamma"],
            "every installed skill"
        );
        assert_eq!(skills.links[0].source, repo.join(".agents/skills/alpha"));
        assert_eq!(
            skills.links[1].source,
            repo.join(".opencode/skills/beta.md")
        );
        assert_eq!(
            skills.links[2].source,
            env.home.join(".agents/skills/gamma")
        );
        let dsh = first.dsh.as_ref().expect("DSH plan");
        assert!(dsh.patch.contains("skill-filesystem"), "{}", dsh.patch);
        assert!(dsh.patch.contains("tool-skill"), "{}", dsh.patch);
        assert!(
            dsh.patch.contains("includeDefaultRoots: false"),
            "{}",
            dsh.patch
        );
        assert!(dsh.patch.contains(&skills.dir.display().to_string()));
        assert!(first.caveats.is_empty(), "{:?}", first.caveats);

        install(&first, &env, &repo);
        for name in ["alpha", "beta.md", "gamma"] {
            assert!(
                skill_root(&env, AGENT).join(name).exists(),
                "the wildcard linked {name}"
            );
        }

        // With no skills installed, the wildcard allows none and leaves the
        // skill plugins and root out rather than mounting an empty catalog.
        let empty = TempDir::new();
        let (empty_env, empty_repo) = machine(&empty);
        let none = plan(&policy, &empty_repo, &empty_env).expect("plan with no skills");
        let opencode = none.opencode.as_ref().expect("OpenCode plan");
        assert!(opencode.contents.contains("\"*\": deny"));
        assert!(
            !opencode.contents.contains(": allow"),
            "no skill is allowed: {}",
            opencode.contents
        );
        assert!(none.skills.is_none());
        let dsh = none.dsh.as_ref().expect("DSH plan");
        assert!(!dsh.patch.contains("skill-filesystem"), "{}", dsh.patch);
        assert!(!dsh.patch.contains("tool-skill"), "{}", dsh.patch);
        assert!(none.caveats.is_empty(), "{:?}", none.caveats);
    }

    #[derive(Clone)]
    struct SlowRunner {
        active: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        peak: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    impl CommandRunner for SlowRunner {
        fn run(&mut self, _command: &PlannedCommand) -> Result<()> {
            let now = self
                .active
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                + 1;
            self.peak
                .fetch_max(now, std::sync::atomic::Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(60));
            self.active
                .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
    }

    #[test]
    fn two_threads_applying_the_same_agent_are_serialized() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Barrier};

        let dir = TempDir::new();
        let (env, repo) = machine(&dir);
        for skill in ["alpha", "beta"] {
            let folder = repo.join(".agents/skills").join(skill);
            fs::create_dir_all(&folder).expect("skill folder");
            fs::write(
                folder.join("SKILL.md"),
                format!("---\nname: {skill}\ndescription: test\n---\n# {skill}\n"),
            )
            .expect("skill file");
        }

        let mut first = policy("example");
        first.skills = vec!["alpha".to_owned()];
        first.capabilities.web = true;
        let mut second = policy("example");
        second.revision = 4;
        second.skills = vec!["beta".to_owned()];
        let plan_first = plan(&first, &repo, &env).expect("first plan");
        let plan_second = plan(&second, &repo, &env).expect("second plan");
        approve(&env, &first, &repo).expect("approve");

        let barrier = Arc::new(Barrier::new(2));
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let mut threads = Vec::new();
        for plan in [plan_first.clone(), plan_second.clone()] {
            let env = env.clone();
            let barrier = Arc::clone(&barrier);
            let active = Arc::clone(&active);
            let peak = Arc::clone(&peak);
            threads.push(std::thread::spawn(move || {
                let mut runner = SlowRunner { active, peak };
                barrier.wait();
                apply(&plan, &env, &mut runner).expect("concurrent apply")
            }));
        }
        for thread in threads {
            thread.join().expect("the install thread finishes");
        }
        assert_eq!(
            peak.load(Ordering::SeqCst),
            1,
            "the per-agent lock serializes the DSH install command"
        );

        let manifest_text = fs::read_to_string(dsh_profile_manifest(&env)).expect("manifest");
        let manifest: serde_json::Value =
            serde_json::from_str(&manifest_text).expect("manifest JSON");
        let package = format!("warp-flow-agent-{AGENT}");
        assert_eq!(
            manifest["dependencies"][&package],
            format!("link:{}", dsh_bundle_dir(&env, AGENT).display())
        );
        assert_eq!(manifest["dependencies"]["keep-me"], "1.0.0");
        let bundles = manifest["dsh"]["profile"]["bundles"]
            .as_array()
            .expect("bundles");
        assert_eq!(
            bundles
                .iter()
                .filter(|entry| entry.as_str() == Some(package.as_str()))
                .count(),
            1,
            "one valid owner entry: {manifest}"
        );
        assert!(
            bundles
                .iter()
                .any(|entry| entry.as_str() == Some("@deepseek-ai/dsh-base")),
            "the base bundle stays: {manifest}"
        );

        let state = load_state(&env, AGENT)
            .expect("state")
            .expect("a state record");
        assert!(state.approved_at.is_some());
        let materialized = state.materialized.clone().expect("materialized");
        assert_eq!(
            state.policy.as_ref().map(|stamp| stamp.hash.as_str()),
            Some(materialized.policy_hash.as_str()),
            "state policy and materialization agree"
        );
        let (winner_plan, winner_policy, loser_policy) =
            if materialized.policy_hash == first.content_hash() {
                (&plan_first, &first, &second)
            } else {
                assert_eq!(materialized.policy_hash, second.content_hash());
                (&plan_second, &second, &first)
            };
        assert!(is_current(&env, winner_policy));
        assert!(!is_current(&env, loser_policy));
        assert_eq!(
            fs::read_to_string(opencode_agent_path(&env, AGENT)).expect("OpenCode agent"),
            winner_plan
                .opencode
                .as_ref()
                .expect("OpenCode plan")
                .contents
        );
        let installed_dsh = winner_plan.dsh.as_ref().expect("DSH plan");
        assert_eq!(
            fs::read_to_string(dsh_bundle_dir(&env, AGENT).join("cordis.patch.yml"))
                .expect("installed patch"),
            installed_dsh.patch
        );
        let mut linked: Vec<String> = fs::read_dir(skill_root(&env, AGENT))
            .expect("skill root")
            .flatten()
            .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
            .collect();
        linked.sort();
        let mut expected: Vec<String> = winner_policy
            .skills
            .iter()
            .map(|skill| skill.clone())
            .collect();
        expected.sort();
        assert_eq!(linked, expected, "no skill link is lost or left behind");
        let leftovers: Vec<String> = fs::read_dir(agent_dir(&env, AGENT))
            .expect("agent dir")
            .flatten()
            .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
            .filter(|name| name.starts_with('.'))
            .collect();
        assert!(
            leftovers.is_empty(),
            "no temporary skill-root directory is left behind: {leftovers:?}"
        );
    }

    #[test]
    fn the_skill_root_swap_never_exposes_a_partial_root() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = TempDir::new();
        let (env, repo) = machine(&dir);
        for skill in ["alpha", "beta", "gamma"] {
            let folder = repo.join(".agents/skills").join(skill);
            fs::create_dir_all(&folder).expect("skill folder");
            fs::write(
                folder.join("SKILL.md"),
                format!("---\nname: {skill}\ndescription: test\n---\n# {skill}\n"),
            )
            .expect("skill file");
        }
        let mut first = policy("example");
        first.skills = vec!["alpha".to_owned(), "beta".to_owned()];
        let mut second = policy("example");
        second.revision = 4;
        second.skills = vec!["beta".to_owned(), "gamma".to_owned()];
        let plan_first = plan(&first, &repo, &env).expect("first plan");
        let plan_second = plan(&second, &repo, &env).expect("second plan");
        approve(&env, &first, &repo).expect("approve");
        apply(&plan_first, &env, &mut RecordingRunner::default()).expect("first install");

        let done = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&done);
        let reader_env = env.clone();
        let reader = std::thread::spawn(move || {
            let root = skill_root(&reader_env, AGENT);
            let read_names = || -> Option<Vec<String>> {
                let entries = fs::read_dir(&root).ok()?;
                let mut names: Vec<String> = entries
                    .flatten()
                    .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
                    .collect();
                names.sort();
                Some(names)
            };
            while !stop.load(Ordering::SeqCst) {
                let Some(names) = read_names() else {
                    // The two renames leave at most a brief absent window, never
                    // a half-populated directory.
                    std::thread::yield_now();
                    continue;
                };
                let valid = names == ["alpha", "beta"] || names == ["beta", "gamma"];
                if valid {
                    continue;
                }
                // A reader that opened the retired root just before the swap
                // can observe that old directory's entries being removed; the
                // path itself immediately resolves to the new complete root.
                // A genuinely half-populated root never clears on re-read.
                let mut recovered = false;
                for _ in 0..5 {
                    std::thread::yield_now();
                    if read_names().is_some_and(|again| {
                        again == ["alpha", "beta"] || again == ["beta", "gamma"]
                    }) {
                        recovered = true;
                        break;
                    }
                }
                assert!(
                    recovered,
                    "a concurrent reader saw a partial or corrupt skill root: {names:?}"
                );
            }
        });
        for round in 0..120 {
            let plan = if round % 2 == 0 {
                &plan_second
            } else {
                &plan_first
            };
            apply(plan, &env, &mut RecordingRunner::default()).expect("swap install");
        }
        done.store(true, Ordering::SeqCst);
        reader.join().expect("the reader thread finishes cleanly");
    }

    #[test]
    fn stale_lock_files_do_not_block_an_install() {
        let dir = TempDir::new();
        let (env, repo) = machine(&dir);
        let policy = policy("example");
        let plan = plan(&policy, &repo, &env).expect("plan");
        approve(&env, &policy, &repo).expect("approve");
        let lock = agent_lock_path(&env, AGENT);
        fs::create_dir_all(lock.parent().expect("locks folder")).expect("locks folder");
        fs::write(&lock, "pid 999999 · stale owner\n").expect("stale agent lock");
        let manifest_lock = manifest_lock_path(&env);
        fs::write(&manifest_lock, "pid 999999 · stale owner\n").expect("stale manifest lock");
        let state = apply(&plan, &env, &mut RecordingRunner::default())
            .expect("a stale lock file is not a held lock");
        assert!(state.approved_at.is_some());
        assert!(is_current(&env, &policy));
    }

    fn skill_root_names(env: &MachineEnv) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(skill_root(env, AGENT))
            .expect("skill root")
            .flatten()
            .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_failed_upgrade_restores_rev1_files_skills_and_materialization() {
        let dir = TempDir::new();
        let (env, repo) = machine(&dir);
        for skill in ["alpha", "beta"] {
            let folder = repo.join(".agents/skills").join(skill);
            fs::create_dir_all(&folder).expect("skill folder");
            fs::write(
                folder.join("SKILL.md"),
                format!("---\nname: {skill}\ndescription: test\n---\n# {skill}\n"),
            )
            .expect("skill file");
        }

        let mut rev1 = policy("example");
        rev1.skills = vec!["alpha".to_owned()];
        rev1.capabilities.web = false;
        let plan1 = plan(&rev1, &repo, &env).expect("rev1 plan");
        install(&plan1, &env, &repo);
        assert!(is_current(&env, &rev1));

        let opencode_path = opencode_agent_path(&env, AGENT);
        let mirror_path = agent_dir(&env, AGENT)
            .join("opencode")
            .join(format!("{AGENT}.md"));
        let bundle = dsh_bundle_dir(&env, AGENT);
        let read = |path: &Path| fs::read_to_string(path).expect("read file");
        let before = (
            read(&opencode_path),
            read(&mirror_path),
            read(&bundle.join("package.json")),
            read(&bundle.join("cordis.patch.yml")),
            read(&dsh_profile_manifest(&env)),
            read(&plan1.dsh.as_ref().expect("dsh plan").backup),
        );
        let skills_before = skill_root_names(&env);
        assert_eq!(skills_before, vec!["alpha".to_owned()]);

        let mut rev2 = rev1.clone();
        rev2.revision = 4;
        rev2.skills = vec!["beta".to_owned()];
        rev2.capabilities.web = true;
        let plan2 = plan(&rev2, &repo, &env).expect("rev2 plan");
        assert_ne!(
            plan2.opencode.as_ref().expect("opencode plan").contents,
            before.0,
            "rev2 changes the OpenCode definition"
        );
        assert_ne!(
            plan2.dsh.as_ref().expect("dsh plan").patch,
            before.3,
            "rev2 changes the DSH preset patch"
        );

        let mut failing = RecordingRunner {
            fail: true,
            ..RecordingRunner::default()
        };
        let error = apply(&plan2, &env, &mut failing).expect_err("the upgrade install fails");
        assert!(error.to_string().contains("install"), "{error}");
        assert_eq!(failing.commands.len(), 1, "no second install was run");

        assert_eq!(read(&opencode_path), before.0, "OpenCode file rolled back");
        assert_eq!(read(&mirror_path), before.1, "OpenCode mirror rolled back");
        assert_eq!(
            read(&bundle.join("package.json")),
            before.2,
            "bundle package.json rolled back"
        );
        assert_eq!(
            read(&bundle.join("cordis.patch.yml")),
            before.3,
            "bundle cordis.patch.yml rolled back"
        );
        assert_eq!(
            read(&dsh_profile_manifest(&env)),
            before.4,
            "profile manifest rolled back"
        );
        assert_eq!(
            read(&plan2.dsh.as_ref().expect("dsh plan").backup),
            before.5,
            "manifest backup rolled back"
        );
        assert_eq!(
            skill_root_names(&env),
            skills_before,
            "skill root rolled back"
        );
        let leftovers: Vec<String> = fs::read_dir(agent_dir(&env, AGENT))
            .expect("agent dir")
            .flatten()
            .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
            .filter(|name| name.starts_with('.'))
            .collect();
        assert!(
            leftovers.is_empty(),
            "no staging backup left: {leftovers:?}"
        );

        assert!(is_current(&env, &rev1), "rev1 is still the current install");
        assert!(!is_current(&env, &rev2), "failed rev2 is not current");
        let state = load_state(&env, AGENT)
            .expect("state")
            .expect("a state record");
        assert_eq!(
            state.materialized.map(|m| m.policy_hash),
            Some(rev1.content_hash())
        );
        assert!(state.last_error.is_some());
    }

    #[test]
    fn a_foreign_opencode_file_refusal_writes_nothing_including_skill_root() {
        let dir = TempDir::new();
        let (env, repo) = machine(&dir);
        for skill in ["alpha", "beta"] {
            let folder = repo.join(".agents/skills").join(skill);
            fs::create_dir_all(&folder).expect("skill folder");
            fs::write(
                folder.join("SKILL.md"),
                format!("---\nname: {skill}\ndescription: test\n---\n# {skill}\n"),
            )
            .expect("skill file");
        }

        let mut rev1 = policy("example");
        rev1.skills = vec!["alpha".to_owned()];
        let plan1 = plan(&rev1, &repo, &env).expect("rev1 plan");
        install(&plan1, &env, &repo);

        let mut rev2 = rev1.clone();
        rev2.revision = 4;
        rev2.skills = vec!["beta".to_owned()];
        let plan2 = plan(&rev2, &repo, &env).expect("rev2 plan");

        // A foreign file appears after planning, so `apply_inner` is the one
        // that must refuse it before touching the skill root or any file.
        let opencode_path = opencode_agent_path(&env, AGENT);
        fs::write(&opencode_path, "someone else's agent").expect("foreign file");
        let manifest_before = fs::read_to_string(dsh_profile_manifest(&env)).expect("manifest");
        let patch_path = dsh_bundle_dir(&env, AGENT).join("cordis.patch.yml");
        let patch_before = fs::read_to_string(&patch_path).expect("patch");

        let mut runner = RecordingRunner::default();
        let error = apply(&plan2, &env, &mut runner).expect_err("foreign file refused");
        assert!(
            error.to_string().contains("not a warp-flow agent file"),
            "{error}"
        );
        assert!(runner.commands.is_empty(), "the install command never ran");
        assert_eq!(
            fs::read_to_string(&opencode_path).expect("foreign file"),
            "someone else's agent"
        );
        assert_eq!(
            skill_root_names(&env),
            vec!["alpha".to_owned()],
            "rev1 skill root untouched"
        );
        assert_eq!(
            fs::read_to_string(dsh_profile_manifest(&env)).expect("manifest"),
            manifest_before
        );
        assert_eq!(
            fs::read_to_string(&patch_path).expect("patch"),
            patch_before
        );
        assert!(is_current(&env, &rev1), "state still matches rev1");
    }
}
