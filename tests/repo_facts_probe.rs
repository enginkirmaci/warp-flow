//! Headless probe: repository facts are read from the local repository and
//! filesystem, never from a fixture, and the provider never writes.
//!
//! The probes use real scratch git repositories under the system temp
//! directory. They need no GPUI window, no Warp Agent and no network: the
//! provider's pure side runs here synchronously, and the generation guard is
//! exercised by completing tokens out of order, which is exactly the late
//! answer a real background probe delivers.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use warp_flow::repo_facts::{
    self, Branch, FactsProvider, FactsRequest, FactsState, FactsToken, README_MAX_BYTES, Readme,
    ReadmeProblem, RepoFacts, Sync, WorkingTree,
};
use warp_flow::store;

/// A unique directory under the system temp directory, removed on drop.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(name: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "warpflow-repo-facts-probe-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create the scratch directory");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Run one git command in `dir` and return its stdout, failing the test on
/// error. Test setup only; the probe itself is what is under test.
fn run_git(dir: &Path, args: &[&str]) -> String {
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
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn configure_identity(root: &Path) {
    for args in [
        ["config", "user.email", "probe@example.com"],
        ["config", "user.name", "Probe"],
        ["config", "commit.gpgsign", "false"],
    ] {
        run_git(root, &args);
    }
}

/// A repository on `main` with one commit and a tracked file.
fn seed_repo(dir: &TempDir, name: &str) -> PathBuf {
    let root = dir.path().join(name);
    fs::create_dir_all(&root).expect("create the repository directory");
    run_git(&root, &["init", "--initial-branch=main", "--quiet"]);
    configure_identity(&root);
    fs::write(root.join("tracked.txt"), "one\n").expect("write the tracked file");
    run_git(&root, &["add", "tracked.txt"]);
    run_git(&root, &["commit", "--quiet", "-m", "initial commit"]);
    root
}

/// A repository on `main` with no commits yet (unborn HEAD).
fn seed_empty_repo(dir: &TempDir, name: &str) -> PathBuf {
    let root = dir.path().join(name);
    fs::create_dir_all(&root).expect("create the repository directory");
    run_git(&root, &["init", "--initial-branch=main", "--quiet"]);
    configure_identity(&root);
    root
}

fn facts(path: &Path) -> RepoFacts {
    repo_facts::probe(path)
        .unwrap_or_else(|error| panic!("probe of {} failed: {error}", path.display()))
}

fn normalized(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn short_head(root: &Path) -> String {
    run_git(root, &["log", "-1", "--format=%h"])
        .trim()
        .to_owned()
}

fn language_of(facts: &RepoFacts) -> Option<(&str, Option<&str>)> {
    facts
        .language_build
        .as_ref()
        .map(|language| (language.language.as_str(), language.build.as_deref()))
}

fn probe_request(provider: &mut FactsProvider, path: &Path) -> (FactsToken, PathBuf) {
    match provider.request(path) {
        FactsRequest::Probe { token, path } => (token, path),
        FactsRequest::Ready(state) => {
            panic!("expected a probe for {}, got {state:?}", path.display())
        }
    }
}

/// Every file under `root`, including `.git`, with its size, mtime and bytes.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, (u64, Option<SystemTime>, Vec<u8>)> {
    let mut files = BTreeMap::new();
    collect_files(root, root, &mut files);
    files
}

fn collect_files(
    root: &Path,
    dir: &Path,
    files: &mut BTreeMap<PathBuf, (u64, Option<SystemTime>, Vec<u8>)>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.is_dir() {
            collect_files(root, &path, files);
        } else {
            let relative = match path.strip_prefix(root) {
                Ok(relative) => relative.to_path_buf(),
                Err(_) => path.clone(),
            };
            let bytes = fs::read(&path).unwrap_or_default();
            files.insert(relative, (metadata.len(), metadata.modified().ok(), bytes));
        }
    }
}

#[test]
fn a_cargo_repository_reports_branch_tree_remote_commit_and_readme() {
    let dir = TempDir::new("cargo");
    let repo = seed_repo(&dir, "widget");
    fs::write(
        repo.join("Cargo.toml"),
        "[package]\nname = \"widget\"\nversion = \"0.1.0\"\n",
    )
    .expect("write Cargo.toml");
    fs::write(repo.join("README.md"), "# Widget\n\nA real readme.\n").expect("write README.md");
    run_git(&repo, &["add", "Cargo.toml", "README.md"]);
    run_git(
        &repo,
        &["commit", "--quiet", "-m", "Add manifest and readme"],
    );
    run_git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/widget.git",
        ],
    );

    let facts = facts(&repo);
    assert!(facts.is_git);
    assert_eq!(facts.path, repo);
    assert_eq!(facts.display_path, store::display_path(&repo));
    assert_eq!(
        normalized(facts.root.as_deref().expect("git root")),
        normalized(&repo)
    );
    assert_eq!(facts.branch, Branch::Named("main".to_owned()));
    assert_eq!(facts.working_tree, WorkingTree::Clean);
    assert_eq!(facts.sync, Sync::NoUpstream);

    let origin = facts.origin.as_ref().expect("origin remote");
    assert_eq!(origin.url, "https://github.com/acme/widget.git");
    assert_eq!(origin.host.as_deref(), Some("github.com"));
    assert_eq!(origin.path.as_deref(), Some("acme/widget"));
    assert_eq!(origin.owner(), Some("acme"));
    assert_eq!(origin.repo(), Some("widget"));

    assert_eq!(language_of(&facts), Some(("Rust", Some("Cargo"))));

    let commit = facts.last_commit.as_ref().expect("last commit");
    assert_eq!(commit.short_hash, short_head(&repo));
    assert_eq!(commit.subject, "Add manifest and readme");
    let seconds: u64 = run_git(&repo, &["log", "-1", "--format=%ct"])
        .trim()
        .parse()
        .expect("commit timestamp");
    assert_eq!(commit.time, UNIX_EPOCH + Duration::from_secs(seconds));

    assert_eq!(
        facts.readme,
        Readme::Ready {
            path: PathBuf::from("README.md"),
            text: "# Widget\n\nA real readme.\n".to_owned(),
        }
    );
}

#[test]
fn a_cmake_repository_reports_cpp_and_cmake() {
    let dir = TempDir::new("cmake");
    let repo = seed_repo(&dir, "engine");
    fs::write(
        repo.join("CMakeLists.txt"),
        "cmake_minimum_required(VERSION 3.20)\nproject(engine)\n",
    )
    .expect("write CMakeLists.txt");
    run_git(&repo, &["add", "CMakeLists.txt"]);
    run_git(&repo, &["commit", "--quiet", "-m", "Add CMake marker"]);

    let facts = facts(&repo);
    assert_eq!(language_of(&facts), Some(("C++", Some("CMake"))));
    assert_eq!(facts.readme, Readme::Missing);
    assert_eq!(facts.origin, None);
    assert_eq!(facts.sync, Sync::NoRemote);
}

#[test]
fn package_manager_detection_reads_lockfiles_and_package_json() {
    let dir = TempDir::new("npm");
    let cases: [(Option<&str>, Option<&str>, Option<&str>); 7] = [
        (None, None, None),
        (Some("package-lock.json"), None, Some("npm")),
        (Some("pnpm-lock.yaml"), None, Some("pnpm")),
        (Some("yarn.lock"), None, Some("yarn")),
        (None, Some("pnpm@9.0.0"), Some("pnpm")),
        (Some("yarn.lock"), Some("pnpm@9.0.0"), None),
        (Some("package-lock.json"), Some("npm@10.0.0"), Some("npm")),
    ];
    for (index, (lockfile, declared, expected)) in cases.into_iter().enumerate() {
        let repo = seed_repo(&dir, &format!("js-{index}"));
        let manifest = match declared {
            Some(declared) => {
                format!("{{\"name\": \"case{index}\", \"packageManager\": \"{declared}\"}}\n")
            }
            None => format!("{{\"name\": \"case{index}\"}}\n"),
        };
        fs::write(repo.join("package.json"), manifest).expect("write package.json");
        if let Some(lockfile) = lockfile {
            fs::write(repo.join(lockfile), "").expect("write lockfile");
        }

        let facts = facts(&repo);
        let language = facts
            .language_build
            .as_ref()
            .unwrap_or_else(|| panic!("case {index}: package.json is a marker"));
        assert_eq!(language.language, "JavaScript/TypeScript", "case {index}");
        assert_eq!(language.build.as_deref(), expected, "case {index}");
    }
}

#[test]
fn a_repository_without_a_recognized_manifest_reports_no_language_or_build() {
    let dir = TempDir::new("plain");
    let repo = seed_repo(&dir, "notes");
    fs::write(repo.join("notes.txt"), "plain notes\n").expect("write a plain file");

    let facts = facts(&repo);
    assert!(facts.is_git);
    assert_eq!(facts.language_build, None);
}

#[test]
fn origin_remote_forms_parse_and_a_host_only_remote_never_yields_an_owner() {
    let dir = TempDir::new("remote");
    let repo = seed_repo(&dir, "remote");

    let no_remote = facts(&repo);
    assert_eq!(no_remote.origin, None);
    assert_eq!(no_remote.sync, Sync::NoRemote);

    run_git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/widget.git",
        ],
    );
    let https = facts(&repo);
    let origin = https.origin.as_ref().expect("https origin");
    assert_eq!(origin.owner(), Some("acme"));
    assert_eq!(origin.repo(), Some("widget"));
    assert_eq!(https.sync, Sync::NoUpstream);

    run_git(
        &repo,
        &[
            "remote",
            "set-url",
            "origin",
            "git@github.com:acme/widget.git",
        ],
    );
    let scp = facts(&repo);
    let origin = scp.origin.as_ref().expect("ssh origin");
    assert_eq!(origin.host.as_deref(), Some("github.com"));
    assert_eq!(origin.owner(), Some("acme"));
    assert_eq!(origin.repo(), Some("widget"));

    run_git(
        &repo,
        &[
            "remote",
            "set-url",
            "origin",
            "ssh://git@github.com/acme/widget.git",
        ],
    );
    let ssh = facts(&repo);
    let origin = ssh.origin.as_ref().expect("ssh:// origin");
    assert_eq!(origin.owner(), Some("acme"));
    assert_eq!(origin.repo(), Some("widget"));

    run_git(
        &repo,
        &["remote", "set-url", "origin", "https://github.com"],
    );
    let host_only = facts(&repo);
    let origin = host_only.origin.as_ref().expect("host-only origin");
    assert_eq!(origin.url, "https://github.com");
    assert_eq!(origin.host.as_deref(), Some("github.com"));
    assert_eq!(origin.path, None);
    assert_eq!(origin.owner_repo, None);
    assert_eq!(origin.owner(), None);
    assert_eq!(host_only.sync, Sync::NoUpstream);
}

#[test]
fn a_detached_head_reports_the_commit_and_still_reads_the_last_commit() {
    let dir = TempDir::new("detached");
    let repo = seed_repo(&dir, "detached");
    run_git(&repo, &["checkout", "--quiet", "--detach"]);
    let full = run_git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();

    let facts = facts(&repo);
    assert_eq!(
        facts.branch,
        Branch::Detached {
            commit: full[..7].to_owned(),
        }
    );
    assert_eq!(facts.working_tree, WorkingTree::Clean);
    assert!(facts.last_commit.is_some());
}

#[test]
fn an_unborn_head_reports_its_branch_and_no_commit() {
    let dir = TempDir::new("unborn");
    let repo = seed_empty_repo(&dir, "fresh");
    fs::write(repo.join("README.md"), "# Fresh\n").expect("write README.md");

    let facts = facts(&repo);
    assert_eq!(facts.branch, Branch::Unborn("main".to_owned()));
    assert_eq!(facts.last_commit, None);
    assert_eq!(facts.working_tree, WorkingTree::Uncommitted(1));
    assert_eq!(facts.sync, Sync::NoRemote);
    assert_eq!(
        facts.readme,
        Readme::Ready {
            path: PathBuf::from("README.md"),
            text: "# Fresh\n".to_owned(),
        }
    );
}

#[test]
fn the_working_tree_counts_modified_staged_and_untracked_files() {
    let dir = TempDir::new("dirty");
    let repo = seed_repo(&dir, "dirty");
    fs::write(repo.join("tracked.txt"), "changed\n").expect("modify the tracked file");
    fs::write(repo.join("staged.txt"), "staged\n").expect("write a staged file");
    run_git(&repo, &["add", "staged.txt"]);
    fs::create_dir(repo.join("folder")).expect("create an untracked folder");
    fs::write(repo.join("folder/one.txt"), "one\n").expect("write an untracked file");
    fs::write(repo.join("folder/two.txt"), "two\n").expect("write an untracked file");

    let dirty = facts(&repo);
    assert_eq!(
        dirty.working_tree,
        WorkingTree::Uncommitted(4),
        "modified tracked.txt, staged staged.txt and two untracked files"
    );

    run_git(&repo, &["add", "-A"]);
    run_git(&repo, &["commit", "--quiet", "-m", "commit everything"]);
    assert_eq!(facts(&repo).working_tree, WorkingTree::Clean);
}

#[test]
fn local_ahead_behind_tracks_the_upstream_without_contacting_it() {
    let dir = TempDir::new("sync");
    let repo = seed_repo(&dir, "sync");
    let first = run_git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();
    fs::write(repo.join("second.txt"), "second\n").expect("write second.txt");
    run_git(&repo, &["add", "second.txt"]);
    run_git(&repo, &["commit", "--quiet", "-m", "second commit"]);
    let second = run_git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();

    run_git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/sync.git",
        ],
    );
    run_git(&repo, &["update-ref", "refs/remotes/origin/main", &first]);
    run_git(&repo, &["config", "branch.main.remote", "origin"]);
    run_git(&repo, &["config", "branch.main.merge", "refs/heads/main"]);

    assert_eq!(facts(&repo).sync, Sync::Ahead(1));
    run_git(&repo, &["update-ref", "refs/remotes/origin/main", &second]);
    assert_eq!(facts(&repo).sync, Sync::InSync);

    run_git(&repo, &["reset", "--quiet", "--hard", &first]);
    assert_eq!(facts(&repo).sync, Sync::Behind(1));

    // Local main at the second commit, an upstream commit from the first: the
    // two sides diverged.
    run_git(&repo, &["reset", "--quiet", "--hard", &second]);
    run_git(
        &repo,
        &["checkout", "--quiet", "-b", "upstream-work", &first],
    );
    fs::write(repo.join("upstream.txt"), "upstream\n").expect("write upstream.txt");
    run_git(&repo, &["add", "upstream.txt"]);
    run_git(&repo, &["commit", "--quiet", "-m", "upstream commit"]);
    let third = run_git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();
    run_git(&repo, &["checkout", "--quiet", "main"]);
    run_git(&repo, &["branch", "--quiet", "-D", "upstream-work"]);
    run_git(&repo, &["reset", "--quiet", "--hard", &second]);
    run_git(&repo, &["update-ref", "refs/remotes/origin/main", &third]);
    assert_eq!(
        facts(&repo).sync,
        Sync::Diverged {
            ahead: 1,
            behind: 1,
        }
    );

    run_git(&repo, &["branch", "--quiet", "--unset-upstream"]);
    assert_eq!(facts(&repo).sync, Sync::NoUpstream);
    run_git(&repo, &["remote", "remove", "origin"]);
    assert_eq!(facts(&repo).sync, Sync::NoRemote);
}

#[test]
fn a_subfolder_probes_its_git_root_for_git_and_root_manifests() {
    let dir = TempDir::new("subfolder");
    let repo = seed_repo(&dir, "root");
    fs::write(repo.join("Cargo.toml"), "[package]\nname = \"root\"\n").expect("write Cargo.toml");
    fs::write(repo.join("README.md"), "# Root\n").expect("write README.md");
    run_git(&repo, &["add", "Cargo.toml", "README.md"]);
    run_git(&repo, &["commit", "--quiet", "-m", "Add root files"]);
    let nested = repo.join("crates/inner");
    fs::create_dir_all(&nested).expect("create the nested folder");

    let facts = facts(&nested);
    assert!(facts.is_git);
    assert_eq!(
        normalized(facts.root.as_deref().expect("git root")),
        normalized(&repo)
    );
    assert_eq!(facts.path, nested);
    assert_eq!(facts.branch, Branch::Named("main".to_owned()));
    assert_eq!(language_of(&facts), Some(("Rust", Some("Cargo"))));
    assert_eq!(
        facts.readme,
        Readme::Ready {
            path: PathBuf::from("README.md"),
            text: "# Root\n".to_owned(),
        }
    );
}

#[test]
fn the_first_existing_readme_candidate_wins() {
    let dir = TempDir::new("readme-order");
    let repo = seed_repo(&dir, "readme");
    assert_eq!(facts(&repo).readme, Readme::Missing);

    for (name, expected) in [
        ("README", "README"),
        ("README.markdown", "README.markdown"),
        ("Readme.md", "Readme.md"),
        ("readme.md", "readme.md"),
        ("README.md", "README.md"),
    ] {
        let text = format!("{name} text\n");
        fs::write(repo.join(name), &text).expect("write README candidate");
        match facts(&repo).readme {
            Readme::Ready { path, text: read } => {
                assert_eq!(path, PathBuf::from(expected));
                assert_eq!(read, text);
            }
            other => panic!("expected {expected}, got {other:?}"),
        }
    }
}

#[test]
fn a_non_utf8_or_oversized_readme_is_unavailable_not_partially_decoded() {
    let dir = TempDir::new("readme-bad");
    let repo = seed_repo(&dir, "readme-bad");
    let limit = usize::try_from(README_MAX_BYTES).expect("the README cap fits in usize");

    fs::write(repo.join("README.md"), [0xff, 0xfe, 0x00]).expect("write non-UTF-8 bytes");
    assert_eq!(
        facts(&repo).readme,
        Readme::Unavailable {
            path: PathBuf::from("README.md"),
            problem: ReadmeProblem::NotUtf8,
        }
    );

    let oversized = vec![b'a'; limit + 1];
    fs::write(repo.join("README.md"), &oversized).expect("write an oversized README");
    assert_eq!(
        facts(&repo).readme,
        Readme::Unavailable {
            path: PathBuf::from("README.md"),
            problem: ReadmeProblem::TooLarge {
                bytes: oversized.len() as u64,
                limit: README_MAX_BYTES,
            },
        }
    );

    let at_limit = vec![b'b'; limit];
    fs::write(repo.join("README.md"), &at_limit).expect("write a README at the cap");
    match facts(&repo).readme {
        Readme::Ready { path, text } => {
            assert_eq!(path, PathBuf::from("README.md"));
            assert_eq!(text.len(), limit);
        }
        other => panic!("a README at the cap is complete, got {other:?}"),
    }
}

#[test]
fn a_non_git_folder_is_a_ready_reading_with_unavailable_git_facts() {
    let dir = TempDir::new("non-git");
    let folder = dir.path().join("plain");
    fs::create_dir_all(&folder).expect("create the plain folder");
    fs::write(folder.join("README.md"), "# Plain\n").expect("write README.md");
    fs::write(folder.join("Cargo.toml"), "[package]\nname = \"plain\"\n")
        .expect("write Cargo.toml");

    let facts = facts(&folder);
    assert!(!facts.is_git);
    assert_eq!(facts.root, None);
    assert_eq!(facts.branch, Branch::Unknown);
    assert_eq!(facts.working_tree, WorkingTree::Unknown);
    assert_eq!(facts.sync, Sync::Unknown);
    assert_eq!(facts.origin, None);
    assert_eq!(facts.last_commit, None);
    // Manifests and README are real filesystem facts even without git.
    assert_eq!(language_of(&facts), Some(("Rust", Some("Cargo"))));
    assert_eq!(
        facts.readme,
        Readme::Ready {
            path: PathBuf::from("README.md"),
            text: "# Plain\n".to_owned(),
        }
    );
}

#[test]
fn a_missing_path_or_a_file_is_an_error_that_names_what_failed() {
    let dir = TempDir::new("missing");
    let missing = dir.path().join("nowhere");
    let error = repo_facts::probe(&missing).expect_err("a missing folder fails");
    assert!(error.contains("nowhere"), "{error}");

    let file = dir.path().join("a-file");
    fs::write(&file, "not a folder\n").expect("write a plain file");
    let error = repo_facts::probe(&file).expect_err("a file is not a folder");
    assert!(error.contains("a-file"), "{error}");
    assert!(error.contains("not a folder"), "{error}");
}

#[test]
fn a_failing_git_probe_becomes_an_error_state_and_then_recovers() {
    let dir = TempDir::new("git-failure");
    let repo = seed_repo(&dir, "broken");
    let index = repo.join(".git/index");
    fs::write(&index, b"garbage").expect("corrupt the index");

    let mut provider = FactsProvider::new();
    let state = provider.load(&repo);
    match state {
        FactsState::Error { path, message } => {
            assert_eq!(path, repo);
            assert!(message.contains("working tree status"), "{message}");
            assert!(message.contains("index"), "{message}");
        }
        other => panic!("expected an error state, got {other:?}"),
    }
    assert!(
        matches!(provider.request(&repo), FactsRequest::Probe { .. }),
        "an error is not cached; the next request probes again"
    );

    // Repair the index: the same provider recovers on its next load.
    fs::remove_file(&index).expect("remove the corrupt index");
    run_git(&repo, &["reset", "--quiet", "HEAD"]);
    let recovered = provider.load(&repo);
    assert!(
        matches!(&recovered, FactsState::Ready(facts) if facts.is_git),
        "expected a ready reading after repair, got {recovered:?}"
    );
}

#[test]
fn probing_never_changes_the_repository() {
    let dir = TempDir::new("no-writes");
    let repo = seed_repo(&dir, "no-writes");
    run_git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/no-writes.git",
        ],
    );
    fs::write(repo.join("tracked.txt"), "changed\n").expect("modify the tracked file");
    fs::write(repo.join("staged.txt"), "staged\n").expect("write a staged file");
    run_git(&repo, &["add", "staged.txt"]);
    fs::write(repo.join("untracked.txt"), "new\n").expect("write an untracked file");

    let before = snapshot(&repo);
    let probed = facts(&repo);
    assert!(probed.is_git);
    assert_eq!(probed.working_tree, WorkingTree::Uncommitted(3));
    let after = snapshot(&repo);
    assert_eq!(
        before, after,
        "probing must not create, modify or remove anything under the repository"
    );
}

#[test]
fn a_fresh_reading_is_served_from_the_cache_until_it_expires() {
    let dir = TempDir::new("cache");
    let repo_a = seed_repo(&dir, "a");
    let repo_b = seed_repo(&dir, "b");
    let mut provider = FactsProvider::with_ttl(Duration::from_secs(60));
    assert_eq!(provider.ttl(), Duration::from_secs(60));
    assert_eq!(provider.state(), None);

    let (token, path) = probe_request(&mut provider, &repo_a);
    assert_eq!(path, repo_a);
    assert!(
        matches!(provider.state(), Some(FactsState::Loading { path }) if *path == repo_a),
        "the first request is loading"
    );
    assert!(provider.complete(token, repo_facts::probe(&path)));
    assert!(
        matches!(provider.state(), Some(FactsState::Ready(facts)) if facts.path == repo_a),
        "the completed reading is the current state"
    );

    let cached = provider.request(&repo_a);
    assert!(
        matches!(&cached, FactsRequest::Ready(FactsState::Ready(facts)) if facts.path == repo_a),
        "the second request within the window is served from the cache"
    );

    // The cache is per path: another path still probes.
    assert!(matches!(
        provider.request(&repo_b),
        FactsRequest::Probe { path, .. } if path == repo_b
    ));

    // A zero staleness window never serves a stale reading.
    let mut immediate = FactsProvider::with_ttl(Duration::ZERO);
    assert!(matches!(
        immediate.load(&repo_a),
        FactsState::Ready(facts) if facts.path == repo_a
    ));
    assert!(
        matches!(immediate.request(&repo_a), FactsRequest::Probe { .. }),
        "a zero window must probe again"
    );
}

#[test]
fn a_late_result_for_an_old_path_cannot_overwrite_the_current_panel() {
    let dir = TempDir::new("race");
    let repo_a = seed_repo(&dir, "a");
    let repo_b = seed_repo(&dir, "b");
    let mut provider = FactsProvider::new();

    let (token_a, path_a) = probe_request(&mut provider, &repo_a);
    let (token_b, path_b) = probe_request(&mut provider, &repo_b);
    assert_eq!(path_a, repo_a);
    assert_eq!(path_b, repo_b);

    let result_a = repo_facts::probe(&path_a);
    assert!(
        !provider.complete(token_a, result_a.clone()),
        "a late answer for the old path is dropped"
    );
    assert!(
        matches!(provider.state(), Some(FactsState::Loading { path }) if *path == repo_b),
        "the current panel still waits for the newer path"
    );

    assert!(provider.complete(token_b, repo_facts::probe(&path_b)));
    assert!(
        matches!(provider.state(), Some(FactsState::Ready(facts)) if facts.path == repo_b),
        "the newer path owns the panel"
    );
    assert!(
        !provider.complete(token_b, repo_facts::probe(&path_b)),
        "a token that was already adopted cannot overwrite the state"
    );

    // The dropped result was not cached either; going back to the old path
    // probes it again, and only its newest token can be adopted.
    let (token_a_again, path_a_again) = probe_request(&mut provider, &repo_a);
    assert_eq!(path_a_again, path_a);
    assert!(provider.complete(token_a_again, result_a));
    assert!(
        matches!(provider.state(), Some(FactsState::Ready(facts)) if facts.path == repo_a),
        "the old path can own the panel once it is requested again"
    );
}

#[test]
fn a_result_for_a_different_path_is_never_adopted() {
    let dir = TempDir::new("mismatch");
    let repo_a = seed_repo(&dir, "a");
    let repo_b = seed_repo(&dir, "b");
    let mut provider = FactsProvider::new();
    let (token, _path_b) = probe_request(&mut provider, &repo_b);
    let facts_a = repo_facts::probe(&repo_a).expect("probe repo a");

    assert!(
        !provider.complete(token, Ok(facts_a)),
        "a result whose path does not match the request is refused"
    );
    assert!(
        matches!(provider.state(), Some(FactsState::Loading { path }) if *path == repo_b),
        "the panel keeps waiting for the requested path"
    );
}

#[test]
fn clear_invalidates_in_flight_results() {
    let dir = TempDir::new("clear");
    let repo = seed_repo(&dir, "a");
    let mut provider = FactsProvider::new();
    let (token, path) = probe_request(&mut provider, &repo);
    let result = repo_facts::probe(&path);

    provider.clear();
    assert_eq!(provider.state(), None);
    assert!(
        !provider.complete(token, result),
        "a token from before clear is stale"
    );
    assert_eq!(provider.state(), None);
}

#[test]
fn the_module_is_read_only_and_never_touches_the_network() {
    const SOURCE: &str = include_str!("../src/repo_facts.rs");
    let code: String = SOURCE
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");

    assert_eq!(
        code.matches("Command::new(").count(),
        1,
        "repo_facts spawns one kind of child, git"
    );
    assert!(code.contains("Command::new(\"git\")"));

    for forbidden in [
        "Command::new(\"gh\")",
        "TcpStream",
        "TcpListener",
        "UdpSocket",
        "std::net",
        "reqwest",
        "ureq",
        "curl",
        "hyper",
    ] {
        assert!(
            !code.contains(forbidden),
            "repo_facts must not touch gh or the network; found {forbidden}"
        );
    }
    for forbidden in [
        "\"fetch\"",
        "\"pull\"",
        "\"push\"",
        "\"checkout\"",
        "\"switch\"",
        "\"commit\"",
        "\"stage\"",
        "\"add\"",
        "\"init\"",
        "\"reset\"",
        "\"clean\"",
        "\"worktree\"",
    ] {
        assert!(
            !code.contains(forbidden),
            "repo_facts must be read-only; found git verb {forbidden}"
        );
    }
    for forbidden in [
        "fs::write",
        "fs::create_dir",
        "OpenOptions",
        "File::create",
        "remove_file",
        "remove_dir",
        "fs::rename",
        "set_var",
        "Settings",
    ] {
        assert!(
            !code.contains(forbidden),
            "repo_facts must never write files or settings; found {forbidden}"
        );
    }
}
