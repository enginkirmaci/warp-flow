//! Where a repository keeps its flow files.
//!
//! A repository's workflow is warp-flow's own file, not the project's: it
//! belongs in `<repo>/.flow/`, so a repository warp-flow drives gains one
//! directory rather than a file at its root. The folder is the whole
//! convention — every path in the engine and in the app is built here, so a
//! reader and a writer can never disagree about where a file lives.
//!
//! ```text
//! <repo>/.flow/workflow.toml   the legacy slot: the default flow and the
//!                              first flow of a fresh repository
//! <repo>/.flow/<id>.toml       an additional named flow (ADR-0028)
//! <repo>/.flow/agents/<id>.toml one flow's agent isolation policy
//! ```
//!
//! There is one kind of file, not two: a gate is a step that carries its own
//! command, and the merge policy is the merge step's fields (ADR-0015). The
//! legacy slot's identity is the `Workflow.name` inside it; a named flow's
//! file id is its `Workflow.name` (ADR-0028). This module only joins paths —
//! [`crate::flows`] owns the id grammar, the uniqueness rules and the
//! default/selection policy.
//!
//! An issue folder keeps its own pinned copy beside its other artifacts
//! (ADR-0009): `.scratch/<feature-slug>/workflow.toml` is the revision that run
//! started on, whatever repository flow it came from, and it is the issue
//! folder's file, not the repository's.

use std::path::{Path, PathBuf};

/// The folder a repository keeps warp-flow's files in, relative to its root.
pub const DIR: &str = ".flow";

/// The workflow template's name inside [`DIR`].
pub const WORKFLOW_FILE: &str = "workflow.toml";

/// The subfolder of [`DIR`] that holds per-flow agent policies.
pub const AGENTS_DIR: &str = "agents";

/// `<repo>/.flow`: the folder a repository's warp-flow files live in.
pub fn dir(repo_root: impl AsRef<Path>) -> PathBuf {
    repo_root.as_ref().join(DIR)
}

/// `<repo>/.flow/workflow.toml`: the repository's legacy workflow template.
///
/// This is the default flow and the slot a repository with no flow files
/// writes its first flow to (ADR-0028).
pub fn workflow_file(repo_root: impl AsRef<Path>) -> PathBuf {
    dir(repo_root).join(WORKFLOW_FILE)
}

/// `<repo>/.flow/<id>.toml`: an additional named flow's template.
///
/// `id` must be a flow id validated by [`crate::flows::validate_id`]; the
/// grammar lives there so a reader and a writer cannot disagree about which
/// file names are flows. The helper only joins the path.
pub fn named_flow_file(repo_root: impl AsRef<Path>, id: &str) -> PathBuf {
    dir(repo_root).join(format!("{id}.toml"))
}

/// `<repo>/.flow/agents`: the folder per-flow agent policies live in.
///
/// The folder is a subdirectory of `.flow/`, so flow discovery, which reads
/// only `.flow/*.toml` files, never mistakes a policy for a flow.
pub fn agents_dir(repo_root: impl AsRef<Path>) -> PathBuf {
    dir(repo_root).join(AGENTS_DIR)
}

/// `<repo>/.flow/agents/<agent-id>.toml`: one flow's agent policy.
///
/// `agent_id` is a flow-owned agent id validated by
/// [`crate::isolation::is_valid_agent_id`]; this helper only joins the path.
pub fn agent_policy_file(repo_root: impl AsRef<Path>, agent_id: &str) -> PathBuf {
    agents_dir(repo_root).join(format!("{agent_id}.toml"))
}

/// `<issue>/workflow.toml`: the revision a run pinned into its issue folder.
///
/// This one is not under `.flow/`: the issue folder is the protocol
/// (ADR-0009), and a run's copy sits beside its `spec.md` and `run.md` so the
/// folder stays readable as one record.
pub fn pinned_workflow(issue: impl AsRef<Path>) -> PathBuf {
    issue.as_ref().join(WORKFLOW_FILE)
}

/// `<issue>/agents`: the folder a run's pinned agent policies live in.
///
/// It is a subfolder of the issue folder, so the issue's `workflow.toml` and
/// its pinned policy travel together in the one committed record.
pub fn pinned_agents_dir(issue: impl AsRef<Path>) -> PathBuf {
    issue.as_ref().join(AGENTS_DIR)
}

/// `<issue>/agents/<agent-id>.toml`: the agent policy a run pinned beside its
/// workflow.
pub fn pinned_policy(issue: impl AsRef<Path>, agent_id: &str) -> PathBuf {
    pinned_agents_dir(issue).join(format!("{agent_id}.toml"))
}

/// The file name to show a person for a path, so a message names
/// `workflow.toml` rather than the whole path it happens to live at.
pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_repository_file_lives_in_one_folder() {
        let root = Path::new("/repo");
        assert_eq!(dir(root), Path::new("/repo/.flow"));
        assert_eq!(workflow_file(root), Path::new("/repo/.flow/workflow.toml"));
        assert_eq!(workflow_file(root).parent(), Some(dir(root).as_path()));
    }

    #[test]
    fn a_named_flow_lives_beside_the_legacy_slot() {
        let root = Path::new("/repo");
        assert_eq!(
            named_flow_file(root, "review"),
            Path::new("/repo/.flow/review.toml")
        );
        assert_eq!(
            named_flow_file(root, "review").parent(),
            Some(dir(root).as_path())
        );
    }

    #[test]
    fn an_agent_policy_lives_in_the_agents_subfolder() {
        let root = Path::new("/repo");
        assert_eq!(agents_dir(root), Path::new("/repo/.flow/agents"));
        assert_eq!(
            agent_policy_file(root, "warp-flow-demo-flow-7f3a01"),
            Path::new("/repo/.flow/agents/warp-flow-demo-flow-7f3a01.toml")
        );
    }

    #[test]
    fn an_issue_keeps_its_pinned_copy_beside_its_other_artifacts() {
        let issue = Path::new("/repo/.scratch/demo");
        assert_eq!(
            pinned_workflow(issue),
            Path::new("/repo/.scratch/demo/workflow.toml")
        );
        assert_eq!(
            pinned_workflow(issue).parent(),
            Some(issue),
            "the copy is the issue folder's file, not the repository's"
        );
        assert_eq!(
            pinned_agents_dir(issue),
            Path::new("/repo/.scratch/demo/agents")
        );
        assert_eq!(
            pinned_policy(issue, "warp-flow-demo-flow-7f3a01"),
            Path::new("/repo/.scratch/demo/agents/warp-flow-demo-flow-7f3a01.toml")
        );
    }

    #[test]
    fn a_file_name_is_the_last_segment() {
        assert_eq!(
            file_name(Path::new("/repo/.flow/workflow.toml")),
            "workflow.toml"
        );
        assert_eq!(file_name(Path::new("workflow.toml")), "workflow.toml");
    }
}
