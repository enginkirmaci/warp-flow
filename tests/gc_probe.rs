//! CLI probe for task 2.5: `warp-flow-cli gc` (dry-run, JSON, clean, explicit
//! selection, issue scope) and the flow lifecycle verbs over real temp git
//! repositories. The gc commands are read-only on dry-run and never start a
//! host; clean removes only recorded engine debris and writes the gc log.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(1);

struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Self {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "warpflow-gc-probe-{name}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("scratch root");
        Self { root }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?} in {} failed: {}",
        dir.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn seed_repo(scratch: &Scratch, name: &str) -> PathBuf {
    let repo = scratch.root.join(name);
    fs::create_dir_all(&repo).expect("repo folder");
    git(&repo, &["init", "--initial-branch=main", "--quiet"]);
    git(&repo, &["config", "user.email", "probe@example.com"]);
    git(&repo, &["config", "user.name", "GC CLI Probe"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    fs::write(repo.join("README.md"), "probe\n").expect("readme");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "--quiet", "-m", "init"]);
    repo
}

fn worktree(repo: &Path, slug: &str, branch: &str) -> PathBuf {
    let path = repo.join(".worktrees").join(slug);
    let text = path.to_string_lossy().into_owned();
    git(repo, &["worktree", "add", "-q", "-b", branch, &text]);
    path
}

fn seed_issue(repo: &Path, issue: &str, tasks: &[(u32, &str, &str)]) {
    let dir = repo.join(".scratch").join(issue).join("issues");
    fs::create_dir_all(&dir).expect("issues");
    for (number, status, branch) in tasks {
        fs::write(
            dir.join(format!("{number:02}-task.md")),
            format!(
                "# {number:02}: Task\n\n**Status:** {status}\n**Category:** enhancement\n\
                 **Blocked by:** None\n**Branch:** {branch}\n\n## What to build\n\nDo it.\n"
            ),
        )
        .expect("task");
    }
}

fn branch_exists(repo: &Path, branch: &str) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(repo)
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .status()
        .expect("git runs")
        .success()
}

fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_warp-flow-cli"))
        .args(args)
        .output()
        .expect("cli runs")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn gc_cli_dry_run_is_read_only_and_clean_removes_only_engine_debris() {
    let scratch = Scratch::new("dry-run");
    let repo = seed_repo(&scratch, "repo");
    let tree = worktree(&repo, "alpha-01", "agent/01-first");
    seed_issue(&repo, "alpha", &[(1, "resolved", "agent/01-first")]);
    fs::create_dir_all(repo.join(".git/warp-flow-cache/gate-tree")).expect("cache");
    let cache = repo.join(".git/warp-flow-cache/gate-tree/task-01");
    fs::write(&cache, "proof").expect("cache file");
    git(&repo, &["branch", "feature/user-work"]);

    let repo_text = repo.to_string_lossy().into_owned();
    let dry = cli(&["gc", &repo_text, "--json"]);
    assert!(dry.status.success(), "dry run exits 0: {}", stderr(&dry));
    let json: serde_json::Value = serde_json::from_str(&stdout(&dry)).expect("json");
    assert_eq!(json["dry_run"], true);
    let items = json["report"]["items"].as_array().expect("items");
    assert!(
        items
            .iter()
            .any(|item| item["id"] == "worktree:alpha:01" && item["safe"] == true),
        "{items:?}"
    );
    assert!(
        items
            .iter()
            .any(|item| item["id"] == "branch:alpha:01" && item["merged"] == true),
        "{items:?}"
    );
    assert!(
        items.iter().any(|item| item["id"] == "cache:task-01"),
        "{items:?}"
    );
    let planned = json["planned"].as_array().expect("planned");
    assert_eq!(planned.len(), 3, "{planned:?}");

    // Dry-run is strictly read-only: no tree, branch, cache or log moves and
    // the log path is not created.
    assert!(tree.exists());
    assert!(branch_exists(&repo, "agent/01-first"));
    assert!(cache.exists());
    assert!(!warp_flow_core::gc::log_path(&repo).exists());

    // A human dry run prints items and what would be removed.
    let human = cli(&["gc", &repo_text, "--dry-run"]);
    assert!(human.status.success(), "{}", stderr(&human));
    let text = stdout(&human);
    assert!(text.contains("[safe]"), "{text}");
    assert!(text.contains("Would remove 3 item(s)"), "{text}");
    assert!(text.contains("Dry run: nothing was removed."), "{text}");
    assert!(tree.exists());

    let clean = cli(&["gc", &repo_text, "--clean", "--json"]);
    assert!(clean.status.success(), "clean exits 0: {}", stderr(&clean));
    let outcome: serde_json::Value = serde_json::from_str(&stdout(&clean)).expect("json outcome");
    assert_eq!(outcome["dry_run"], false);
    assert!(
        outcome["failures"].as_array().expect("failures").is_empty(),
        "{outcome}"
    );
    let removed = outcome["removed"].as_array().expect("removed");
    assert!(
        removed.iter().any(|item| item["id"] == "worktree:alpha:01"),
        "{removed:?}"
    );
    assert!(!tree.exists(), "recorded worktree removed");
    assert!(!branch_exists(&repo, "agent/01-first"));
    assert!(
        branch_exists(&repo, "feature/user-work"),
        "user branch untouched"
    );
    assert!(!cache.exists(), "engine cache file removed");
    assert!(!repo.join(".flow").exists());
    let log = fs::read_to_string(warp_flow_core::gc::log_path(&repo)).expect("gc log");
    assert!(log.contains("removed task worktree"), "{log}");
    assert!(log.contains("agent/01-first"), "{log}");
    assert_eq!(
        outcome["log_path"].as_str(),
        Some(
            warp_flow_core::gc::log_path(&repo)
                .to_string_lossy()
                .as_ref()
        )
    );
}

#[test]
fn gc_cli_issue_scope_and_explicit_selection_mark_unmerged_work() {
    let scratch = Scratch::new("scope");
    let repo = seed_repo(&scratch, "repo");
    let first = worktree(&repo, "alpha-01", "agent/01-first");
    let second = worktree(&repo, "alpha-02", "agent/02-second");
    let other = worktree(&repo, "beta-01", "agent/01-other");
    seed_issue(
        &repo,
        "alpha",
        &[
            (1, "resolved", "agent/01-first"),
            (2, "ready-for-agent", "agent/02-second"),
        ],
    );
    seed_issue(&repo, "beta", &[(1, "resolved", "agent/01-other")]);
    let repo_text = repo.to_string_lossy().into_owned();
    let alpha = repo.join(".scratch/alpha");
    let alpha_text = alpha.to_string_lossy().into_owned();

    let dry = cli(&["gc", &alpha_text, "--json"]);
    assert!(dry.status.success(), "{}", stderr(&dry));
    let json: serde_json::Value = serde_json::from_str(&stdout(&dry)).expect("json");
    assert_eq!(
        json["report"]["scope"].as_str(),
        Some(alpha.to_string_lossy().as_ref())
    );
    let items = json["report"]["items"].as_array().expect("items");
    assert_eq!(items.len(), 4, "{items:?}");
    assert!(
        items.iter().all(|item| item["issue"] == "alpha"),
        "issue scope lists only its own items: {items:?}"
    );
    let unmerged = items
        .iter()
        .find(|item| item["id"] == "worktree:alpha:02")
        .expect("unmerged worktree");
    assert_eq!(unmerged["merged"], false);
    assert_eq!(unmerged["safe"], false);
    assert_eq!(unmerged["selectable"], true);
    assert_eq!(json["planned"].as_array().expect("planned").len(), 2);

    // Selecting only the branch while its worktree still exists is refused
    // before any mutation.
    let refused = cli(&[
        "gc",
        &alpha_text,
        "--clean",
        "--item",
        "branch:alpha:02",
        "--json",
    ]);
    assert!(
        !refused.status.success(),
        "partial branch selection is refused"
    );
    assert!(
        stderr(&refused).contains("worktree"),
        "{}",
        stderr(&refused)
    );
    assert!(second.exists());
    assert!(branch_exists(&repo, "agent/02-second"));
    assert!(!warp_flow_core::gc::log_path(&repo).exists());

    // Explicit selection removes both unmerged items; the other issue's
    // worktree and branch are untouched.
    let explicit = cli(&[
        "gc",
        &alpha_text,
        "--clean",
        "--item",
        "worktree:alpha:02",
        "--item",
        "branch:alpha:02",
        "--json",
    ]);
    assert!(explicit.status.success(), "{}", stderr(&explicit));
    let outcome: serde_json::Value = serde_json::from_str(&stdout(&explicit)).expect("json");
    assert_eq!(outcome["removed"].as_array().expect("removed").len(), 2);
    assert!(!second.exists());
    assert!(!branch_exists(&repo, "agent/02-second"));
    assert!(other.exists(), "beta's worktree stays");
    assert!(branch_exists(&repo, "agent/01-other"));
    assert!(
        first.exists(),
        "alpha's safe items were not implicitly selected"
    );

    // Default clean in the issue scope removes the remaining safe items.
    let rest = cli(&["gc", &alpha_text, "--clean", "--json"]);
    assert!(rest.status.success(), "{}", stderr(&rest));
    assert!(!first.exists());
    assert!(!branch_exists(&repo, "agent/01-first"));
    assert!(other.exists());
    let _ = repo_text;
}

#[test]
fn flow_cli_lifecycle_verbs_are_explicit_and_go_through_the_engine() {
    let scratch = Scratch::new("flow-cli");
    let repo = seed_repo(&scratch, "repo");
    let flow_dir = repo.join(".flow");
    fs::create_dir_all(&flow_dir).expect(".flow");
    let gate = r#"schema = 3
name = "{name}"
revision = 1

[[step]]
id = "check"
kind = "gate"
command = "true"
"#;
    fs::write(
        flow_dir.join("workflow.toml"),
        gate.replace("{name}", "implement"),
    )
    .expect("legacy");
    let build_raw = gate.replace("{name}", "build");
    fs::write(flow_dir.join("build.toml"), &build_raw).expect("build");
    let repo_text = repo.to_string_lossy().into_owned();

    // Export prints the exact raw bytes.
    let exported = cli(&["flow", "export", &repo_text, "build"]);
    assert!(exported.status.success(), "{}", stderr(&exported));
    assert_eq!(stdout(&exported), build_raw);

    // Rename moves the file and reports the new identity.
    let renamed = cli(&["flow", "rename", &repo_text, "build", "ship"]);
    assert!(renamed.status.success(), "{}", stderr(&renamed));
    assert!(!flow_dir.join("build.toml").exists());
    assert!(flow_dir.join("ship.toml").exists());
    assert_eq!(
        warp_flow_core::graph::Workflow::read(flow_dir.join("ship.toml"))
            .expect("renamed")
            .name,
        "ship"
    );

    // Duplicate creates a new named flow at revision 1.
    let copied = cli(&["flow", "duplicate", &repo_text, "ship", "ship-copy"]);
    assert!(copied.status.success(), "{}", stderr(&copied));
    let copy =
        warp_flow_core::graph::Workflow::read(flow_dir.join("ship-copy.toml")).expect("duplicate");
    assert_eq!(copy.name, "ship-copy");
    assert_eq!(copy.revision, 1);

    // Import validates, refuses an overwrite without --replace, and replaces
    // on explicit request.
    let imported_file = scratch.root.join("imported.toml");
    let imported_raw = gate.replace("{name}", "imported");
    fs::write(&imported_file, &imported_raw).expect("import file");
    let file_text = imported_file.to_string_lossy().into_owned();
    let imported = cli(&["flow", "import", &repo_text, &file_text]);
    assert!(imported.status.success(), "{}", stderr(&imported));
    assert_eq!(
        warp_flow_core::graph::Workflow::read(flow_dir.join("imported.toml"))
            .expect("imported")
            .revision,
        1
    );
    let refused = cli(&["flow", "import", &repo_text, &file_text]);
    assert!(!refused.status.success(), "no overwrite without --replace");
    assert!(
        stderr(&refused).contains("already exists"),
        "{}",
        stderr(&refused)
    );
    let replaced = cli(&["flow", "import", &repo_text, &file_text, "--replace"]);
    assert!(replaced.status.success(), "{}", stderr(&replaced));
    assert_eq!(
        warp_flow_core::graph::Workflow::read(flow_dir.join("imported.toml"))
            .expect("replaced")
            .revision,
        2
    );

    // Delete needs --confirm; a confirmed delete removes the flow.
    let unconfirmed = cli(&["flow", "delete", &repo_text, "imported"]);
    assert!(!unconfirmed.status.success(), "delete requires --confirm");
    assert!(flow_dir.join("imported.toml").exists());
    let deleted = cli(&["flow", "delete", &repo_text, "imported", "--confirm"]);
    assert!(deleted.status.success(), "{}", stderr(&deleted));
    assert!(!flow_dir.join("imported.toml").exists());
    assert!(stdout(&deleted).contains("deleted flow `imported`"));
}

#[test]
fn gc_cli_reports_an_honest_empty_scan_and_refuses_a_non_repository() {
    let scratch = Scratch::new("empty");
    let repo = seed_repo(&scratch, "repo");
    let repo_text = repo.to_string_lossy().into_owned();
    let dry = cli(&["gc", &repo_text, "--json"]);
    assert!(dry.status.success(), "{}", stderr(&dry));
    let json: serde_json::Value = serde_json::from_str(&stdout(&dry)).expect("json");
    assert!(
        json["report"]["items"]
            .as_array()
            .expect("items")
            .is_empty(),
        "{json}"
    );
    assert!(json["planned"].as_array().expect("planned").is_empty());
    let human = cli(&["gc", &repo_text]);
    assert!(human.status.success(), "{}", stderr(&human));
    assert!(stdout(&human).contains("No engine-owned debris found."));
    let plain = scratch.root.join("plain");
    fs::create_dir_all(&plain).expect("plain");
    let plain_text = plain.to_string_lossy().into_owned();
    let refused = cli(&["gc", &plain_text]);
    assert!(!refused.status.success(), "non-git folder is refused");
    assert!(
        stderr(&refused).contains("not a git repository"),
        "{}",
        stderr(&refused)
    );
}
