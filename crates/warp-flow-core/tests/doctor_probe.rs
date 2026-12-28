//! Probe: the read-only doctor and flow diagnostics over the public engine
//! API, against real throwaway repositories.
//!
//! The probe proves the two contracts a UI or CLI caller depends on:
//!
//! - `doctor` collects every blocking reason and fix hint (flow resolution,
//!   flow lint, branch, dirty tree, `.scratch` ignore, run lock/cache, gate
//!   PATH) without stopping at the first one; and
//! - the read-only path leaves the repository byte-for-byte unchanged and
//!   starts nothing: no run record, no lock file, no `.git/index` refresh.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use warp_flow_core::doctor::{self, Severity};
use warp_flow_core::graph::{Severity as LintSeverity, Workflow};
use warp_flow_core::layout;

/// A unique scratch root removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "warp-flow-doctor-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&path).expect("scratch root");
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?} in {} failed: {}",
        dir.display(),
        String::from_utf8_lossy(&output.stderr)
    );
}

const FLOW: &str = r#"
schema = 3
name = "probe"
revision = 3

[[step]]
id = "test"
kind = "gate"
command = "REPLACE: the repository's test command"
timeout_secs = 30
"#;

/// A committed repository with a pinned issue and a Rust manifest so the
/// doctor has a detected toolchain to suggest from.
fn repository(scratch: &Scratch) -> (PathBuf, PathBuf) {
    let root = scratch.0.join("repo");
    fs::create_dir(&root).expect("repository");
    git(&root, &["init", "--initial-branch=main", "--quiet"]);
    git(&root, &["config", "user.email", "engine@example.com"]);
    git(&root, &["config", "user.name", "Engine Probe"]);
    git(&root, &["config", "commit.gpgsign", "false"]);
    fs::write(root.join("Cargo.toml"), "[package]\nname = \"probe\"\n").expect("manifest");
    let flow = layout::workflow_file(&root);
    fs::create_dir_all(flow.parent().expect("flow dir")).expect("flow dir");
    fs::write(&flow, FLOW).expect("flow");
    let issue = root.join(".scratch/demo");
    fs::create_dir_all(issue.join("issues")).expect("issue folder");
    fs::write(layout::pinned_workflow(&issue), FLOW).expect("pin");
    fs::write(
        issue.join("spec.md"),
        "---\nstatus: ready-for-agent\n---\n\n# Probe run\n",
    )
    .expect("spec");
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "--quiet", "-m", "issue"]);
    (root, issue.canonicalize().expect("canonical issue"))
}

/// Every regular file under `root`, with its bytes, for a before/after diff.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn visit(dir: &Path, root: &Path, into: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).expect("read dir").flatten() {
            let path = entry.path();
            if path.is_dir() {
                visit(&path, root, into);
            } else if let Ok(bytes) = fs::read(&path) {
                let relative = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
                into.insert(relative, bytes);
            }
        }
    }
    let mut files = BTreeMap::new();
    visit(root, root, &mut files);
    files
}

#[test]
fn doctor_collects_actionable_findings_without_mutating_or_starting_anything() {
    let scratch = Scratch::new("readonly");
    let (root, issue) = repository(&scratch);
    fs::write(root.join("dirty.txt"), "uncommitted\n").expect("dirty file");
    git(&root, &["checkout", "--quiet", "-b", "feature"]);
    let before = snapshot(&root);

    let report = doctor::doctor(&issue);
    assert!(report.has_blocking());
    assert_eq!(report.branch.as_deref(), Some("feature"));
    assert_eq!(report.flow.as_deref(), Some("probe"));
    assert_eq!(report.flow_revision, Some(3));
    let codes: Vec<&str> = report.findings.iter().map(|finding| finding.code).collect();
    for expected in ["branch-not-main", "dirty-tree", "replace-placeholder"] {
        assert!(
            codes.contains(&expected),
            "missing `{expected}` in {codes:?}"
        );
    }
    assert!(
        report
            .findings
            .iter()
            .find(|finding| finding.code == "branch-not-main")
            .is_some_and(|finding| finding.severity == Severity::Error
                && finding.message.contains("feature")
                && !finding.fix.is_empty()),
        "branch finding names the branch and a fix: {:?}",
        report.findings
    );
    assert!(
        report
            .findings
            .iter()
            .find(|finding| finding.code == "replace-placeholder")
            .is_some_and(|finding| finding.fix.contains("cargo test --locked")),
        "placeholder fix suggests the detected toolchain: {:?}",
        report.findings
    );
    assert!(!root.join(".git/.warp-flow.lock").exists());
    assert!(!issue.join("run.md").exists());
    assert_eq!(
        snapshot(&root),
        before,
        "doctor must not write, refresh the index, or start a run"
    );
    assert_eq!(
        before.len(),
        snapshot(&root).len(),
        "no transient file was left behind"
    );
}

#[test]
fn doctor_with_flow_reports_a_pin_mismatch_and_a_missing_selection() {
    let scratch = Scratch::new("selection");
    let (root, issue) = repository(&scratch);
    let report = doctor::doctor_with_flow(&issue, Some("other"));
    assert!(
        report
            .findings
            .iter()
            .any(|finding| finding.code == "flow-pin-mismatch"
                && finding.message.contains("`other`")),
        "{:?}",
        report.findings
    );
    assert_eq!(report.flow.as_deref(), Some("probe"));
    assert!(
        report
            .findings
            .iter()
            .any(|finding| finding.code == "replace-placeholder")
    );
    let repo_report = doctor::doctor_with_flow(&root, Some("missing"));
    assert!(
        repo_report
            .findings
            .iter()
            .any(|finding| finding.code == "flow-unknown" && finding.fix.contains("probe")),
        "{:?}",
        repo_report.findings
    );
}

#[test]
fn diagnostics_and_lint_return_collected_findings_with_severities() {
    let workflow = Workflow::parse(FLOW).expect("flow parses");
    assert!(
        workflow.validate().is_ok(),
        "the template contract still accepts an enabled placeholder"
    );
    let findings = workflow.diagnostics();
    let placeholder = findings
        .iter()
        .find(|finding| finding.code == "replace-placeholder")
        .expect("placeholder finding");
    assert_eq!(placeholder.severity, LintSeverity::Error);
    assert_eq!(placeholder.subject, "test");
    assert!(!placeholder.fix.is_empty());
    assert_eq!(workflow.lint(), findings);
    assert!(
        findings
            .windows(2)
            .all(|pair| pair[0].severity <= pair[1].severity),
        "blocking findings sort first: {findings:?}"
    );
}
