//! The app's machine-install bridge for per-flow agent policies.
//!
//! Creating a flow (or approving isolation for an existing one) is the person's
//! approval to install that flow's agent on this machine. This module is the
//! one place the app calls the engine's materializer. Probes can replace the
//! installer and the machine paths, so a test never writes the real OpenCode
//! or DSH config.

use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use warp_flow_core::isolation::Policy;
use warp_flow_core::isolation::materialize::{self, AgentState, MachineEnv, SystemRunner};

/// What one install attempt did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstallOutcome {
    /// Whether the definitions are in place on this machine.
    pub installed: bool,
    /// Why the install is partial or failed, for a notice beside the flow.
    pub warning: Option<String>,
}

/// One machine install: the policy and the repository root it belongs to.
pub type Installer = Arc<dyn Fn(&Policy, &Path) -> InstallOutcome + Send + Sync>;

static MACHINE_ENV: OnceLock<Mutex<Option<MachineEnv>>> = OnceLock::new();
static INSTALLER: OnceLock<Mutex<Option<Installer>>> = OnceLock::new();

fn env_slot() -> &'static Mutex<Option<MachineEnv>> {
    MACHINE_ENV.get_or_init(|| Mutex::new(None))
}

fn installer_slot() -> &'static Mutex<Option<Installer>> {
    INSTALLER.get_or_init(|| Mutex::new(None))
}

/// The machine paths the isolation UI reads and writes.
///
/// Production uses [`MachineEnv::local`]; a probe may point this at a scratch
/// folder with [`set_machine_env_for_probe`].
pub fn machine_env() -> MachineEnv {
    env_slot()
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .unwrap_or_else(MachineEnv::local)
}

/// Use an explicit machine environment instead of the user's real one.
#[doc(hidden)]
pub fn set_machine_env_for_probe(env: Option<MachineEnv>) {
    if let Ok(mut slot) = env_slot().lock() {
        *slot = env;
    }
}

/// Replace the machine install with a probe double.
#[doc(hidden)]
pub fn set_installer_for_probe(installer: Option<Installer>) {
    if let Ok(mut slot) = installer_slot().lock() {
        *slot = installer;
    }
}

/// Approve and install `policy`'s agent on this machine.
///
/// A failure never undoes the flow: it comes back as a warning for the caller
/// to show beside it. The approval is recorded before materialization, so a
/// failed install is retried from the flow page without asking again.
pub fn install(policy: &Policy, repo_root: &Path) -> InstallOutcome {
    let custom = installer_slot().lock().ok().and_then(|slot| slot.clone());
    if let Some(installer) = custom {
        return installer(policy, repo_root);
    }
    install_local(policy, repo_root)
}

fn install_local(policy: &Policy, repo_root: &Path) -> InstallOutcome {
    let env = machine_env();
    if let Err(error) = materialize::approve(&env, policy, repo_root) {
        return failed(&error.to_string());
    }
    match materialize::plan(policy, repo_root, &env) {
        Ok(plan) => {
            let caveats = plan.caveats.clone();
            match materialize::apply(&plan, &env, &mut SystemRunner) {
                Ok(_) => InstallOutcome {
                    installed: true,
                    warning: (!caveats.is_empty()).then(|| {
                        format!(
                            "The flow was saved, but its agent is only partly installed: {}",
                            caveats.join("; ")
                        )
                    }),
                },
                Err(error) => failed(&error.to_string()),
            }
        }
        Err(error) => failed(&error.to_string()),
    }
}

fn failed(detail: &str) -> InstallOutcome {
    InstallOutcome {
        installed: false,
        warning: Some(format!(
            "The flow was saved, but its agent could not be installed: {detail}"
        )),
    }
}

/// The machine record for `policy`'s agent, when one exists.
pub fn state(policy: &Policy) -> Option<AgentState> {
    materialize::load_state(&machine_env(), &policy.agent)
        .ok()
        .flatten()
}

/// Whether this machine has approved the agent for installation.
pub fn is_approved(policy: &Policy) -> bool {
    materialize::is_approved(&machine_env(), &policy.agent)
}

/// Whether this machine declined the install; a decline is remembered.
pub fn is_declined(policy: &Policy) -> bool {
    materialize::is_declined(&machine_env(), &policy.agent)
}

/// Record that the person declined installing this agent on this machine.
pub fn decline(policy: &Policy, repo_root: &Path) -> Result<(), String> {
    materialize::decline(&machine_env(), policy, repo_root)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Whether the machine's last install matches `policy`'s current content.
pub fn is_current(policy: &Policy) -> bool {
    materialize::is_current(&machine_env(), policy)
}

/// Whether the recorded DSH base preset is older than this build's snapshot.
pub fn dsh_outdated(policy: &Policy) -> bool {
    materialize::dsh_base_outdated(&machine_env(), &policy.agent)
}

/// Remove the agent's definitions and machine record.
pub fn uninstall(policy: &Policy) -> Result<(), String> {
    let env = machine_env();
    materialize::uninstall(&env, &policy.agent, &mut SystemRunner)
        .map_err(|error| error.to_string())
}

/// Every flow-agent install recorded on this machine, sorted by agent id.
pub fn installed_agents() -> Result<Vec<AgentState>, String> {
    materialize::installed_agents(&machine_env()).map_err(|error| error.to_string())
}

/// Why an install is orphaned (its flow no longer has its agent policy), or
/// `None` while the policy is live.
pub fn orphan_reason(state: &AgentState) -> Option<String> {
    materialize::orphan_reason(state)
}

/// Remove one agent's machine definitions and record: the explicit Remove
/// action from Settings, never automatic.
pub fn uninstall_agent(agent: &str) -> Result<(), String> {
    let env = machine_env();
    materialize::uninstall(&env, agent, &mut SystemRunner).map_err(|error| error.to_string())
}
