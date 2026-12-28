//! Probe: the merge queue against real throwaway repositories.
//!
//! Every repository here is built with the real `git` binary, a repo-local
//! identity and an empty global config (`GIT_CONFIG_GLOBAL` points at an empty
//! file in the scratch folder), so the host's git configuration cannot change
//! a result. The merge queue itself is exercised only through its public API.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use warp_flow_core::artifact::{Status, Task};
use warp_flow_core::gate::Gate;
use warp_flow_core::merge::{
    MergeOutcome, MergeRequest, fold_ledger_into, merge, merge_with_revision, write_gate_proof,
};
use warp_flow_core::worktree::{Repo, TaskWorktree};

/// A temp directory that removes itself, worktrees included.
struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "warp-flow-merge-probe-{}-{nanos}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("scratch directory");
        Self { path }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// A throwaway repository with one commit on `main`.
struct Fixture {
    _scratch: Scratch,
    repo: PathBuf,
    empty_config: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let scratch = Scratch::new();
        let empty_config = scratch.path.join("gitconfig-empty");
        fs::write(&empty_config, "").expect("empty git config");
        let repo = scratch.path.join("repo");
        fs::create_dir(&repo).expect("repo directory");
        let fixture = Self {
            _scratch: scratch,
            repo,
            empty_config,
        };

        fixture.git(&fixture.repo, &["init", "--initial-branch=main", "--quiet"]);
        fixture.git(
            &fixture.repo,
            &["config", "user.email", "probe@example.com"],
        );
        fixture.git(&fixture.repo, &["config", "user.name", "Probe"]);
        fixture.commit_file(&fixture.repo, "readme.md", "probe\n", "first");
        fixture
    }

    /// Run git in `dir` with the host's global and system config kept out.
    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", &self.empty_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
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

    /// Write, stage and commit one file.
    fn commit_file(&self, dir: &Path, name: &str, contents: &str, message: &str) {
        fs::write(dir.join(name), contents).expect("write the test file");
        self.git(dir, &["add", name]);
        self.git(dir, &["commit", "--quiet", "-m", message]);
    }

    fn head(&self, dir: &Path) -> String {
        self.git(dir, &["rev-parse", "HEAD"]).trim().to_owned()
    }

    fn repo(&self) -> Repo {
        Repo::open(&self.repo).expect("the fixture is a git repository")
    }

    fn run_merge(&self, worktree: &TaskWorktree, gates: Vec<Gate>, push: bool) -> MergeOutcome {
        merge(MergeRequest {
            repo: self.repo(),
            worktree: worktree.clone(),
            main: "main".to_owned(),
            gates,
            push,
            ledger: None,
        })
        .expect("the merge queue runs")
    }
}

/// The task shape the issue folder would hand to the queue.
fn task(number: u32, title: &str) -> Task {
    Task {
        number,
        title: title.to_owned(),
        path: PathBuf::from(format!("issues/{number:02}-task.md")),
        status: Status::ReadyForAgent,
        category: "feature".to_owned(),
        blocked_by: Vec::new(),
        branch: None,
        base: None,
        merged: None,
        pr: None,
        skipped: None,
        files: Vec::new(),
    }
}

/// A gate written the way a gate step writes one: `cwd` relative to the
/// worktree root.
fn gate(name: &str, command: &str) -> Gate {
    Gate {
        name: name.to_owned(),
        command: command.to_owned(),
        cwd: PathBuf::from("."),
        timeout: Duration::from_secs(30),
        env: Vec::new(),
    }
}

#[test]
fn a_task_worktree_merges_into_main() {
    let fixture = Fixture::new();
    let task = task(1, "Add the merge queue");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create the worktree");

    assert_eq!(worktree.task, 1);
    assert_eq!(worktree.branch, "agent/01-add-the-merge-queue");
    assert_eq!(
        worktree.path,
        fixture
            .repo
            .join(".worktrees")
            .join("agent-01-add-the-merge-queue")
    );
    assert!(worktree.path.is_dir());

    fixture.commit_file(&worktree.path, "feature.txt", "done\n", "task work");

    // The gate's `cwd` is relative and must resolve inside the worktree; this
    // command only passes there.
    let outcome = fixture.run_merge(&worktree, vec![gate("check", "test -f feature.txt")], false);
    let commit = match outcome {
        MergeOutcome::Merged { commit } => commit,
        other => panic!("expected a merge, got {other:?}"),
    };

    assert_eq!(commit, fixture.head(&fixture.repo));
    assert_eq!(
        fs::read_to_string(fixture.repo.join("feature.txt")).expect("feature.txt on main"),
        "done\n"
    );
    assert_eq!(
        fixture
            .git(&fixture.repo, &["rev-parse", "--abbrev-ref", "HEAD"])
            .trim(),
        "main"
    );
}

#[test]
fn creating_twice_with_the_record_yields_one_worktree() {
    let fixture = Fixture::new();
    let mut task = task(2, "Retry the upload");
    let first = TaskWorktree::create(&fixture.repo(), &task).expect("first create");
    task.branch = Some(first.branch.clone());
    let second = TaskWorktree::create(&fixture.repo(), &task).expect("second create");

    assert_eq!(first, second);
    assert_eq!(first.branch, "agent/02-retry-the-upload");
    let folders = fs::read_dir(fixture.repo.join(".worktrees"))
        .expect("the worktrees folder exists")
        .count();
    assert_eq!(folders, 1, "one directory per task, not a second one");
}

#[test]
fn find_reads_the_recorded_branch() {
    let fixture = Fixture::new();
    let planned = task(3, "Show the merge queue");
    let created = TaskWorktree::create(&fixture.repo(), &planned).expect("create");
    assert_eq!(
        TaskWorktree::find(&fixture.repo(), &planned).expect("listed"),
        None,
        "without a record a title-derived name is not this task's worktree"
    );

    let mut recorded = planned.clone();
    recorded.branch = Some(created.branch.clone());
    assert_eq!(
        TaskWorktree::find(&fixture.repo(), &recorded).expect("listed"),
        Some(created.clone())
    );

    recorded.branch = Some("agent/03-gone".to_owned());
    assert_eq!(
        TaskWorktree::find(&fixture.repo(), &recorded).expect("listed"),
        None,
        "a record wins over the title; it never falls back to it"
    );
    assert_eq!(
        TaskWorktree::find(&fixture.repo(), &task(3, "A different title")).expect("listed"),
        None,
        "a worktree on the same number is another task's when the name differs"
    );
}

#[test]
fn a_conflicting_rebase_is_aborted_and_reported() {
    let fixture = Fixture::new();
    let task = task(4, "Change the shared line");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create");
    fixture.commit_file(&worktree.path, "line.txt", "task\n", "task change");

    fixture.commit_file(&fixture.repo, "line.txt", "main\n", "main change");
    let main_before = fixture.head(&fixture.repo);

    // The gate would fail if it ran, so a Conflicted outcome also proves the
    // gates come after the rebase.
    let outcome = fixture.run_merge(&worktree, vec![gate("check", "false")], false);
    match outcome {
        MergeOutcome::Conflicted { files } => {
            assert_eq!(files, vec!["line.txt".to_owned()]);
        }
        other => panic!("expected a conflict, got {other:?}"),
    }

    assert_eq!(
        fixture.head(&fixture.repo),
        main_before,
        "main did not move"
    );
    assert_eq!(
        fixture.git(&fixture.repo, &["status", "--porcelain"]),
        "",
        "main is still clean"
    );
    assert_eq!(
        fs::read_to_string(fixture.repo.join("line.txt")).expect("line.txt on main"),
        "main\n"
    );

    // The aborted rebase restored the task worktree: no changes, no rebase in
    // progress, and the task's own line is still there.
    assert_eq!(
        fixture.git(&worktree.path, &["status", "--porcelain"]),
        "",
        "the worktree is clean after the abort"
    );
    let status = fixture.git(&worktree.path, &["status"]);
    assert!(!status.contains("rebase in progress"), "{status}");
    assert_eq!(
        fs::read_to_string(worktree.path.join("line.txt")).expect("line.txt in the task"),
        "task\n"
    );
}

#[test]
fn a_dirty_main_checkout_is_refused() {
    let fixture = Fixture::new();
    let task = task(5, "Wait for a clean main");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create");
    fixture.commit_file(&worktree.path, "feature.txt", "done\n", "task work");
    fs::write(fixture.repo.join("dirty.txt"), "unsaved\n").expect("dirty file");
    let main_before = fixture.head(&fixture.repo);

    let outcome = fixture.run_merge(&worktree, vec![gate("check", "false")], false);

    assert_eq!(
        outcome,
        MergeOutcome::DirtyMain {
            paths: vec!["dirty.txt".to_owned()]
        }
    );
    assert_eq!(fixture.head(&fixture.repo), main_before);
    assert!(!fixture.repo.join("feature.txt").exists());
}

#[test]
fn a_dirty_engine_folder_does_not_refuse_the_merge() {
    // The engine writes `run.md`, questions and repairs while a run drives;
    // those writes are its own record, not someone else's uncommitted work.
    // The queue still holds every other path to the dirty-tree rule.
    let fixture = Fixture::new();
    let task = task(55, "Merge beside a dirty record");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create");
    fixture.commit_file(&worktree.path, "feature.txt", "done\n", "task work");
    let record = fixture.repo.join(".scratch/demo");
    fs::create_dir_all(&record).expect("issue folder");
    fs::write(record.join("run.md"), "status: running\n").expect("run.md");

    let outcome = fixture.run_merge(&worktree, vec![gate("check", "true")], false);

    assert!(
        matches!(outcome, MergeOutcome::Merged { .. }),
        "the engine's own record must not refuse the merge: {outcome:?}"
    );
}

#[test]
fn a_merge_that_already_landed_is_reconciled_not_repeated() {
    // The queue can lose the window between `git merge` and the run recording
    // it. The next attempt sees a branch already contained in `main`; it must
    // name the merge that landed instead of reporting an empty branch.
    let fixture = Fixture::new();
    let task = task(56, "Merge once");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create");
    fixture.commit_file(&worktree.path, "feature.txt", "done\n", "task work");

    let first = fixture.run_merge(&worktree, vec![gate("check", "true")], false);
    let commit = match first {
        MergeOutcome::Merged { commit } => commit,
        other => panic!("the first merge lands, got {other:?}"),
    };
    let second = fixture.run_merge(&worktree, vec![gate("check", "true")], false);

    assert_eq!(second, MergeOutcome::AlreadyMerged { commit });
}

#[test]
fn a_failed_gate_leaves_main_untouched() {
    let fixture = Fixture::new();
    let task = task(6, "Pass the gate");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create");
    fixture.commit_file(&worktree.path, "feature.txt", "done\n", "task work");
    let main_before = fixture.head(&fixture.repo);

    let outcome = fixture.run_merge(&worktree, vec![gate("check", "false")], false);
    match outcome {
        MergeOutcome::GateFailed { gate, tail } => {
            assert_eq!(gate, "check");
            assert_eq!(tail, "", "`false` prints nothing");
        }
        other => panic!("expected a gate failure, got {other:?}"),
    }

    assert_eq!(fixture.head(&fixture.repo), main_before);
    assert!(!fixture.repo.join("feature.txt").exists());
    assert_eq!(fixture.git(&fixture.repo, &["status", "--porcelain"]), "");
    assert_eq!(
        fixture.git(&worktree.path, &["status", "--porcelain"]),
        "",
        "the rebased worktree is clean"
    );
}

#[test]
fn push_false_never_touches_a_remote() {
    let fixture = Fixture::new();
    let task = task(7, "Merge without a remote");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create");
    fixture.commit_file(&worktree.path, "feature.txt", "done\n", "task work");

    assert_eq!(
        fixture.git(&fixture.repo, &["remote"]),
        "",
        "this repository has no remote, so any push would fail"
    );

    let outcome = fixture.run_merge(&worktree, Vec::new(), false);
    match outcome {
        MergeOutcome::Merged { .. } => {}
        other => panic!("expected a merge without a push, got {other:?}"),
    }
    assert_eq!(fixture.git(&fixture.repo, &["remote"]), "");
}

#[test]
fn remove_deletes_the_folder_and_keeps_the_branch() {
    let fixture = Fixture::new();
    let mut task = task(8, "Remove the worktree");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create");
    let branch = worktree.branch.clone();
    let path = worktree.path.clone();
    task.branch = Some(branch.clone());

    worktree.remove(false).expect("remove the worktree");

    assert!(!path.exists());
    assert!(
        TaskWorktree::find(&fixture.repo(), &task)
            .expect("listed")
            .is_none()
    );
    let branch_ref = format!("refs/heads/{branch}");
    let shown = fixture.git(&fixture.repo, &["show-ref", "--verify", &branch_ref]);
    assert!(
        shown.contains(branch.as_str()),
        "the branch survives: {shown}"
    );

    let recreated = TaskWorktree::create(&fixture.repo(), &task).expect("reattach the branch");
    assert_eq!(recreated.branch, branch);
    assert_eq!(recreated.path, path);
    assert!(path.is_dir());
}

#[test]
fn a_worktree_on_another_branch_is_never_merged_as_the_recorded_one() {
    let fixture = Fixture::new();
    let task = task(9, "Switch the branch");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create");
    fixture.commit_file(&worktree.path, "feature.txt", "recorded\n", "task work");
    // A session left the worktree on another branch; rebasing it would move
    // `stray` while the merge lands the old recorded branch.
    fixture.git(&worktree.path, &["checkout", "--quiet", "-b", "stray"]);
    fixture.commit_file(&worktree.path, "stray.txt", "stray\n", "stray work");
    let before = fixture.head(&fixture.repo);

    let error = merge(MergeRequest {
        repo: fixture.repo(),
        worktree,
        main: "main".to_owned(),
        gates: Vec::new(),
        push: false,
        ledger: None,
    })
    .expect_err("the queue refuses a worktree on another branch");

    let message = error.to_string();
    assert!(
        message.contains("not its recorded branch"),
        "the refusal names the substitution: {message}"
    );
    assert_eq!(
        fixture.head(&fixture.repo),
        before,
        "main did not move over the wrong branch"
    );
    assert!(!fixture.repo.join("stray.txt").exists());
    assert!(!fixture.repo.join("feature.txt").exists());
}

#[test]
fn a_branch_with_no_commits_has_nothing_to_do() {
    let fixture = Fixture::new();
    let task = task(9, "Nothing yet");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create");
    let main_before = fixture.head(&fixture.repo);

    let outcome = fixture.run_merge(&worktree, Vec::new(), false);

    assert_eq!(outcome, MergeOutcome::NothingToDo);
    assert_eq!(fixture.head(&fixture.repo), main_before);
}

#[test]
fn a_branch_whose_patch_is_already_on_main_has_nothing_to_do() {
    // The branch's commit duplicates a patch that landed on `main` by another
    // commit. `git rebase main` drops the duplicate and the branch becomes
    // level with `main`; that is not a merge and must never be reported as
    // `Merged` (the old queue let `git merge --no-ff` say "Already up to date"
    // and recorded the unchanged `main` as the merge commit).
    let fixture = Fixture::new();
    let task = task(10, "Duplicate the patch");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create");
    fixture.commit_file(&worktree.path, "feature.txt", "done\n", "task work");
    fixture.commit_file(&fixture.repo, "feature.txt", "done\n", "same patch on main");
    let main_before = fixture.head(&fixture.repo);

    let outcome = fixture.run_merge(&worktree, vec![gate("check", "true")], false);

    assert_eq!(outcome, MergeOutcome::NothingToDo);
    assert_eq!(fixture.head(&fixture.repo), main_before);
    assert_eq!(
        fixture
            .git(&fixture.repo, &["log", "--merges", "--format=%s", "main"])
            .trim(),
        "",
        "no merge commit was created"
    );
}

#[test]
fn a_gate_that_leaves_the_task_worktree_dirty_is_refused() {
    // The gates measure the worktree's tree, but the merge lands the branch
    // ref. A file a gate left uncommitted would be silently dropped by that
    // merge, so the queue refuses before touching `main`.
    let fixture = Fixture::new();
    let task = task(11, "Leave the worktree dirty");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create");
    fixture.commit_file(&worktree.path, "feature.txt", "done\n", "task work");
    let main_before = fixture.head(&fixture.repo);

    let outcome = fixture.run_merge(&worktree, vec![gate("leave", "touch stray.txt")], false);

    assert_eq!(
        outcome,
        MergeOutcome::DirtyWorktree {
            paths: vec!["stray.txt".to_owned()],
        }
    );
    assert_eq!(fixture.head(&fixture.repo), main_before);
    assert!(!fixture.repo.join("feature.txt").exists());
    assert!(
        worktree.path.join("stray.txt").exists(),
        "the gate's work is still there"
    );
}

#[test]
fn a_gate_that_dirties_the_main_checkout_is_refused() {
    let fixture = Fixture::new();
    let task = task(12, "Dirty main from a gate");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create");
    fixture.commit_file(&worktree.path, "feature.txt", "done\n", "task work");
    let main_before = fixture.head(&fixture.repo);
    let dirty = fixture.repo.join("dirty-main.txt");
    let command = format!("touch '{}'", dirty.display());

    let outcome = fixture.run_merge(&worktree, vec![gate("dirty-main", &command)], false);

    assert_eq!(
        outcome,
        MergeOutcome::DirtyMain {
            paths: vec!["dirty-main.txt".to_owned()],
        }
    );
    assert_eq!(fixture.head(&fixture.repo), main_before);
    assert!(!fixture.repo.join("feature.txt").exists());
}

#[test]
fn a_gate_that_switches_the_main_checkout_is_refused() {
    let fixture = Fixture::new();
    let task = task(13, "Switch main from a gate");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create");
    fixture.commit_file(&worktree.path, "feature.txt", "done\n", "task work");
    let main_before = fixture.head(&fixture.repo);
    let command = format!(
        "git -C '{}' checkout --quiet -b elsewhere",
        fixture.repo.display()
    );

    let outcome = fixture.run_merge(&worktree, vec![gate("switch-main", &command)], false);

    assert_eq!(
        outcome,
        MergeOutcome::NotOnMain {
            branch: Some("elsewhere".to_owned()),
        }
    );
    assert_eq!(fixture.head(&fixture.repo), main_before);
    assert!(!fixture.repo.join("feature.txt").exists());
}

#[test]
fn a_clean_rebased_branch_with_passing_gates_still_merges() {
    let fixture = Fixture::new();
    let task = task(14, "Still merge cleanly");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create");
    fixture.commit_file(&worktree.path, "feature.txt", "done\n", "task work");

    let outcome = fixture.run_merge(
        &worktree,
        vec![gate(
            "check",
            "test -f feature.txt && test -z \"$(git status --porcelain)\"",
        )],
        false,
    );

    assert!(
        matches!(outcome, MergeOutcome::Merged { .. }),
        "a clean rebased branch with passing gates merges: {outcome:?}"
    );
    assert_eq!(
        fs::read_to_string(fixture.repo.join("feature.txt")).expect("feature.txt on main"),
        "done\n"
    );
}

#[test]
fn an_already_merged_branch_with_push_attempts_the_push() {
    let fixture = Fixture::new();
    let task = task(15, "Already merged then pushed");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create");
    fixture.commit_file(&worktree.path, "feature.txt", "done\n", "task work");
    let first = fixture.run_merge(&worktree, vec![gate("check", "true")], false);
    assert!(
        matches!(first, MergeOutcome::Merged { .. }),
        "the first merge lands: {first:?}"
    );

    let error = merge(MergeRequest {
        repo: fixture.repo(),
        worktree,
        main: "main".to_owned(),
        gates: Vec::new(),
        push: true,
        ledger: None,
    })
    .expect_err("a push with no remote fails and is reported");
    let message = error.to_string();
    assert!(
        message.contains("already merged"),
        "the failure names the reconciled merge: {message}"
    );
    assert!(
        message.contains("push"),
        "the failure is the requested push: {message}"
    );
}

#[test]
fn an_already_merged_branch_with_push_reaches_the_remote() {
    let fixture = Fixture::new();
    let remote = fixture._scratch.path.join("remote.git");
    fs::create_dir(&remote).expect("remote directory");
    fixture.git(
        &remote,
        &["init", "--bare", "--initial-branch=main", "--quiet"],
    );
    let remote_text = remote.to_str().expect("utf-8 remote path");
    fixture.git(&fixture.repo, &["remote", "add", "origin", remote_text]);
    fixture.git(&fixture.repo, &["push", "--quiet", "-u", "origin", "main"]);

    let task = task(16, "Already merged then pushed to a remote");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create");
    fixture.commit_file(&worktree.path, "feature.txt", "done\n", "task work");
    let first = fixture.run_merge(&worktree, Vec::new(), false);
    let commit = match first {
        MergeOutcome::Merged { commit } => commit,
        other => panic!("the local merge lands: {other:?}"),
    };
    let remote_before = fixture
        .git(&remote, &["rev-parse", "main"])
        .trim()
        .to_owned();
    assert_ne!(
        remote_before, commit,
        "the remote is behind the local merge"
    );

    let second = fixture.run_merge(&worktree, Vec::new(), true);

    match second {
        MergeOutcome::AlreadyMerged { commit: reconciled } => {
            assert_eq!(reconciled, commit, "the reconciled merge names the commit");
        }
        other => panic!("expected AlreadyMerged, got {other:?}"),
    }
    assert_eq!(
        fixture.git(&remote, &["rev-parse", "main"]).trim(),
        commit,
        "the reconciled merge's requested push reached the remote"
    );
}

#[test]
fn a_task_branch_lands_as_one_squash_commit_and_keeps_its_branch() {
    // K01 (S2): the task's commits, review fixes included, land on `main` as
    // one ordinary commit; the branch itself stays for inspection.
    let fixture = Fixture::new();
    let task = task(1, "Add the merge queue");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create the worktree");
    fixture.commit_file(&worktree.path, "feature.txt", "done\n", "task work");
    fixture.commit_file(&worktree.path, "feature.txt", "done twice\n", "review fix");
    let before = fixture
        .git(&fixture.repo, &["rev-list", "--count", "main"])
        .trim()
        .parse::<u32>()
        .expect("count");

    let outcome = fixture.run_merge(&worktree, vec![gate("check", "true")], false);
    let commit = match outcome {
        MergeOutcome::Merged { commit } => commit,
        other => panic!("expected the squash to land, got {other:?}"),
    };
    let after = fixture
        .git(&fixture.repo, &["rev-list", "--count", "main"])
        .trim()
        .parse::<u32>()
        .expect("count");
    assert_eq!(
        after,
        before + 1,
        "one task adds exactly one commit to main"
    );
    let parents = fixture.git(
        &fixture.repo,
        &["rev-list", "--parents", "-n", "1", &commit],
    );
    assert_eq!(
        parents.split_whitespace().count(),
        2,
        "the squash commit has a single parent: {parents}"
    );
    assert_eq!(
        fixture
            .git(&fixture.repo, &["log", "-1", "--format=%s", &commit])
            .trim(),
        format!("flow: merge task 01 ({})", worktree.branch)
    );
    let body = fixture.git(&fixture.repo, &["log", "-1", "--format=%B", &commit]);
    assert!(
        body.contains(&format!("Flow-Branch: {}", worktree.branch)),
        "the commit records the branch it squashed: {body}"
    );
    assert_eq!(
        fs::read_to_string(fixture.repo.join("feature.txt")).expect("feature on main"),
        "done twice\n"
    );
    assert!(
        fixture
            .git(&fixture.repo, &["branch", "--list", &worktree.branch])
            .contains(&worktree.branch),
        "the task branch is kept"
    );
}

#[test]
fn the_issue_folder_joins_the_squash_commit_when_a_ledger_is_named() {
    // K01: the run's uncommitted record is staged into the task's commit
    // instead of a `flow: record` commit of its own.
    let fixture = Fixture::new();
    let task = task(1, "Ledger joins");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create the worktree");
    fixture.commit_file(&worktree.path, "feature.txt", "done\n", "task work");
    let issue = fixture.repo.join(".scratch/demo");
    fs::create_dir_all(&issue).expect("issue folder");
    fs::write(issue.join("run.md"), "record\n").expect("run.md");

    let outcome = merge(MergeRequest {
        repo: fixture.repo(),
        worktree: worktree.clone(),
        main: "main".to_owned(),
        gates: Vec::new(),
        push: false,
        ledger: Some(issue.clone()),
    })
    .expect("the merge queue runs");
    assert!(
        matches!(outcome, MergeOutcome::Merged { .. }),
        "{outcome:?}"
    );
    let files = fixture.git(&fixture.repo, &["show", "--name-only", "--format=", "HEAD"]);
    assert!(files.contains("feature.txt"), "{files}");
    assert!(files.contains(".scratch/demo/run.md"), "{files}");
    assert_eq!(fixture.git(&fixture.repo, &["status", "--porcelain"]), "");
}

/// Record the complete gate proof a set of gates passed on `tree`.
fn cache_gate_proof(
    fixture: &Fixture,
    task: u32,
    revision: Option<u32>,
    tree: &str,
    gates: &[Gate],
) {
    write_gate_proof(&fixture.repo(), task, revision, tree, gates).expect("write gate proof");
}

#[test]
fn an_unchanged_rebased_tree_skips_the_per_task_gates_with_a_proof() {
    // K14: the rebased tree is the tree the task's complete gate set passed on,
    // so the merge does not run them again and records the tree-hash proof.
    let fixture = Fixture::new();
    let task = task(1, "Cached gates");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create the worktree");
    fixture.commit_file(&worktree.path, "feature.txt", "done\n", "task work");
    let tree = fixture
        .git(&worktree.path, &["rev-parse", "HEAD^{tree}"])
        .trim()
        .to_owned();
    // This gate fails whenever it runs, so a merge proves it was skipped.
    let gate = gate("check", "exit 1");
    cache_gate_proof(&fixture, 1, None, &tree, std::slice::from_ref(&gate));

    let outcome = fixture.run_merge(&worktree, vec![gate], false);
    assert!(
        matches!(outcome, MergeOutcome::Merged { .. }),
        "the cached gates are skipped: {outcome:?}"
    );
    let proof = fs::read_to_string(
        fixture
            .repo
            .join(".git/warp-flow-cache/gate-tree/task-01.hit"),
    )
    .expect("the cache hit is recorded");
    assert!(proof.contains(&tree), "the proof names the tree: {proof}");
    assert!(fixture.repo.join("feature.txt").exists());
}

#[test]
fn a_rebase_that_changes_the_tree_reruns_the_per_task_gates() {
    // K14: `main` moved with another file, so the rebased tree differs from
    // the cached one and the per-task gates run again.
    let fixture = Fixture::new();
    let task = task(1, "Changed tree");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create the worktree");
    fixture.commit_file(&worktree.path, "feature.txt", "done\n", "task work");
    let tree = fixture
        .git(&worktree.path, &["rev-parse", "HEAD^{tree}"])
        .trim()
        .to_owned();
    let marker = fixture._scratch.path.join("gate-ran");
    let command = format!("touch {}", marker.display());
    let gate = gate("check", &command);
    cache_gate_proof(&fixture, 1, None, &tree, std::slice::from_ref(&gate));
    fixture.commit_file(&fixture.repo, "other.txt", "main moved\n", "main moves");
    let before = fixture.head(&fixture.repo);

    let outcome = fixture.run_merge(&worktree, vec![gate], false);
    assert!(
        matches!(outcome, MergeOutcome::Merged { .. }),
        "the rebased branch merges: {outcome:?}"
    );
    assert_ne!(before, fixture.head(&fixture.repo));
    assert!(marker.exists(), "the per-task gate ran again");
    assert!(
        !fixture
            .repo
            .join(".git/warp-flow-cache/gate-tree/task-01.hit")
            .exists(),
        "no cache hit is recorded when the tree changed"
    );
    let cached_raw =
        fs::read_to_string(fixture.repo.join(".git/warp-flow-cache/gate-tree/task-01"))
            .expect("cached proof");
    let cached: serde_json::Value =
        serde_json::from_str(&cached_raw).expect("the gate proof is JSON");
    let rebased = fixture
        .git(&worktree.path, &["rev-parse", "HEAD^{tree}"])
        .trim()
        .to_owned();
    assert_eq!(
        cached["tree"].as_str(),
        Some(rebased.as_str()),
        "the rerun records the tree it passed"
    );
    assert_ne!(rebased, tree);
}

#[test]
fn a_partial_gate_proof_does_not_skip_the_missing_merge_gates() {
    // EN-04: a gate cached from the lint step on this tree must not let a
    // merge with gates [lint, test] skip `test`, which never measured it.
    let fixture = Fixture::new();
    let task = task(1, "Partial proof");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create the worktree");
    fixture.commit_file(&worktree.path, "feature.txt", "done\n", "task work");
    let tree = fixture
        .git(&worktree.path, &["rev-parse", "HEAD^{tree}"])
        .trim()
        .to_owned();
    let lint = gate("lint", "true");
    cache_gate_proof(&fixture, 1, None, &tree, std::slice::from_ref(&lint));

    let marker = fixture._scratch.path.join("test-ran");
    let test = gate("test", &format!("touch {}", marker.display()));
    let outcome = fixture.run_merge(&worktree, vec![lint, test], false);

    assert!(
        matches!(outcome, MergeOutcome::Merged { .. }),
        "the merge still lands after running the missing gate: {outcome:?}"
    );
    assert!(
        marker.exists(),
        "the missing `test` gate ran on the tree instead of being skipped"
    );
}

#[test]
fn a_gate_proof_from_another_flow_revision_or_command_is_not_used() {
    // EN-04: the cache identity covers the flow revision and each gate's
    // command, so neither can reuse an old proof to skip measurement.
    let fixture = Fixture::new();
    let task = task(1, "Stale proof");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create the worktree");
    fixture.commit_file(&worktree.path, "feature.txt", "done\n", "task work");
    let tree = fixture
        .git(&worktree.path, &["rev-parse", "HEAD^{tree}"])
        .trim()
        .to_owned();
    let failing = gate("check", "exit 1");
    cache_gate_proof(&fixture, 1, Some(1), &tree, std::slice::from_ref(&failing));

    let outcome = merge_with_revision(
        MergeRequest {
            repo: fixture.repo(),
            worktree: worktree.clone(),
            main: "main".to_owned(),
            gates: vec![failing.clone()],
            push: false,
            ledger: None,
        },
        Some(2),
    )
    .expect("the queue runs");
    assert!(
        matches!(outcome, MergeOutcome::GateFailed { .. }),
        "a proof from another flow revision does not skip the gate: {outcome:?}"
    );

    // Same revision and tree, but the gate's command changed: its identity
    // changed, so the old proof (for `true`) cannot vouch for `false`.
    cache_gate_proof(
        &fixture,
        1,
        Some(2),
        &tree,
        std::slice::from_ref(&gate("check", "true")),
    );
    let outcome = merge_with_revision(
        MergeRequest {
            repo: fixture.repo(),
            worktree,
            main: "main".to_owned(),
            gates: vec![failing],
            push: false,
            ledger: None,
        },
        Some(2),
    )
    .expect("the queue runs");
    assert!(
        matches!(outcome, MergeOutcome::GateFailed { .. }),
        "a proof for another command does not skip the changed gate: {outcome:?}"
    );
}

#[test]
fn a_reused_branch_name_with_an_empty_branch_is_not_already_merged() {
    // EN-02: cleanup deletes a merged task branch, and a later issue can
    // recreate the same deterministic branch name at the new main tip with no
    // commits. The old squash's Flow-Branch trailer matches, but its Flow-Tip
    // does not name this empty branch's tip, so the task is NothingToDo rather
    // than AlreadyMerged.
    let fixture = Fixture::new();
    let first = task(1, "Fix login");
    let worktree = TaskWorktree::create(&fixture.repo(), &first).expect("create the worktree");
    fixture.commit_file(&worktree.path, "feature.txt", "done\n", "task work");
    let first_outcome = fixture.run_merge(&worktree, Vec::new(), false);
    assert!(
        matches!(first_outcome, MergeOutcome::Merged { .. }),
        "the first merge lands: {first_outcome:?}"
    );
    let branch = worktree.branch.clone();
    worktree.remove(true).expect("remove the worktree");
    fixture.git(&fixture.repo, &["branch", "-D", "--", &branch]);

    // A new issue creates the same branch name at the current main tip, empty.
    let reused = TaskWorktree::create(&fixture.repo(), &first).expect("recreate the branch");
    assert_eq!(reused.branch, branch);
    let before = fixture.head(&fixture.repo);
    let second = fixture.run_merge(&reused, Vec::new(), false);

    assert_eq!(
        second,
        MergeOutcome::NothingToDo,
        "the recreated empty branch is not the old landed commit"
    );
    assert_eq!(fixture.head(&fixture.repo), before, "main did not move");
}

#[test]
fn a_squash_commit_with_a_mismatched_flow_tip_is_not_reconciled() {
    // EN-02: a squash commit whose Flow-Branch matches but whose Flow-Tip does
    // not name the branch's tip must not be treated as the landed merge.
    let fixture = Fixture::new();
    let task = task(1, "Mismatched tip");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create the worktree");
    fixture.commit_file(&worktree.path, "feature.txt", "done\n", "task work");
    let first = fixture.run_merge(&worktree, Vec::new(), false);
    let commit = match first {
        MergeOutcome::Merged { commit } => commit,
        other => panic!("the first merge lands: {other:?}"),
    };
    // Tamper with the recorded tip on the landed squash commit.
    fixture.git(
        &fixture.repo,
        &[
            "commit",
            "--amend",
            "--no-verify",
            "--quiet",
            "-m",
            &format!(
                "flow: merge task 01 ({})\n\nFlow-Branch: {}\nFlow-Tip: 0000000000000000000000000000000000000000\n",
                worktree.branch, worktree.branch
            ),
        ],
    );
    assert_ne!(fixture.head(&fixture.repo), commit);
    let second = fixture.run_merge(&worktree, Vec::new(), false);
    assert_eq!(
        second,
        MergeOutcome::NothingToDo,
        "the mismatched Flow-Tip is not treated as this branch's landing"
    );
}

#[test]
fn folding_the_ledger_amends_only_the_ledger_path_and_checks_head() {
    // RSK-09: the fold amends with a path-limited commit (an unrelated staged
    // file stays out) and an external commit on main is never amended over.
    let fixture = Fixture::new();
    let task = task(17, "Fold ledger");
    let worktree = TaskWorktree::create(&fixture.repo(), &task).expect("create the worktree");
    fixture.commit_file(&worktree.path, "feature.txt", "done\n", "task work");
    let outcome = fixture.run_merge(&worktree, Vec::new(), false);
    let commit = match outcome {
        MergeOutcome::Merged { commit } => commit,
        other => panic!("the merge lands: {other:?}"),
    };
    let issue = fixture.repo.join(".scratch/demo");
    fs::create_dir_all(&issue).expect("issue folder");
    fs::write(issue.join("run.md"), "record\n").expect("run.md");
    fs::write(fixture.repo.join("unrelated.txt"), "staged work\n").expect("unrelated file");
    fixture.git(&fixture.repo, &["add", "unrelated.txt"]);

    let folded =
        fold_ledger_into(&fixture.repo(), &commit, 17, &issue).expect("the ledger folds in");
    assert_ne!(folded, commit, "amending changes the commit id");
    let in_commit = fixture.git(
        &fixture.repo,
        &["show", "--name-only", "--format=", &folded],
    );
    assert!(in_commit.contains(".scratch/demo/run.md"), "{in_commit}");
    assert!(
        !in_commit.contains("unrelated.txt"),
        "the unrelated staged file did not join the amend: {in_commit}"
    );
    let status = fixture.git(&fixture.repo, &["status", "--porcelain"]);
    assert!(
        status.contains("unrelated.txt"),
        "the unrelated staged file stays staged: {status}"
    );

    // An external commit after the merge makes the fold a no-op.
    fixture.commit_file(&fixture.repo, "external.txt", "x\n", "external");
    let head = fixture.head(&fixture.repo);
    fs::write(issue.join("run.md"), "more record\n").expect("run.md");
    let kept = fold_ledger_into(&fixture.repo(), &folded, 17, &issue).expect("no-op fold");
    assert_eq!(kept, folded, "an old commit is returned unchanged");
    assert_eq!(fixture.head(&fixture.repo), head, "HEAD was not amended");
}
