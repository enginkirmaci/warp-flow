//! Headless probe for the one scope count: `ScopeCounts` reads the lanes the
//! runs are really in, a dirty tree is a separate fact that never raises the
//! attention number, and the Runs list sentence is built from the same counts
//! the title bar and the rail pip read.
//!
//! No window and no GPUI: small repositories are written to the system temp
//! dir in the shape `tests/board_probe.rs` seeds and read back with
//! `warp_flow::store::scan`. A plain scan reads no settings, so `HOME` is left
//! alone.

use std::path::{Path, PathBuf};
use std::process::Command;

use warp_flow::store::{self, ScopeCounts};
use warp_flow::ui::copy;

/// A fresh folder for one scenario, removed by `cleanup`.
fn scratch_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "warpflow-counts-probe-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn cleanup(dir: PathBuf) {
    let _ = std::fs::remove_dir_all(dir);
}

fn git(repo: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(repo)
        .env("GIT_TERMINAL_PROMPT", "0")
        .status()
        .expect("git runs");
    assert!(
        status.success(),
        "git {args:?} failed in {}",
        repo.display()
    );
}

/// A repository with a `.scratch/` folder, committed so a later write is the
/// only thing that makes its tree dirty.
fn seed_repo(home: &Path, name: &str) -> PathBuf {
    let repo = home.join(name);
    std::fs::create_dir_all(repo.join(".scratch")).expect("repository folder");
    std::fs::write(repo.join(".scratch/.gitkeep"), "").expect("keep");
    git(&repo, &["init", "--initial-branch=main", "--quiet"]);
    git(&repo, &["config", "user.email", "probe@example.com"]);
    git(&repo, &["config", "user.name", "Probe"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    std::fs::write(repo.join("README.md"), "# Probe\n").expect("readme");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "--quiet", "-m", "seed"]);
    repo
}

/// Commit what the fixture wrote, so only a later write can make the tree
/// dirty.
fn commit_all(repo: &Path) {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "--quiet", "-m", "fixture"]);
}

fn issue_dir(repo: &Path, id: &str) -> PathBuf {
    let dir = repo.join(".scratch").join(id);
    std::fs::create_dir_all(&dir).expect("issue folder");
    dir
}

fn seed_spec(repo: &Path, id: &str, status: &str, title: &str) {
    let dir = issue_dir(repo, id);
    std::fs::write(
        dir.join("spec.md"),
        format!("---\nstatus: {status}\n---\n\n# {title}\n\nBody.\n"),
    )
    .expect("spec.md");
}

/// `run.md` in the shape `tests/board_probe.rs` writes: the front matter the
/// scan reads for the status, then a log body.
fn seed_run(repo: &Path, id: &str, status: &str, rows: &[(&str, &str, u32, &str)]) {
    let dir = issue_dir(repo, id);
    let mut body = format!(
        "# Run: implement\n\n**Issue:** `{id}`\n\n**Workflow:** `implement` revision 3\n\n\
         ## Log\n\n| Step | Task | Attempt | Outcome | At |\n\
         | --- | --- | --- | --- | --- |\n"
    );
    for (step, task, attempt, outcome) in rows {
        body.push_str(&format!(
            "| {step} | {task} | {attempt} | {outcome} | 2026-11-21 12:00 |\n"
        ));
    }
    std::fs::write(
        dir.join("run.md"),
        format!(
            "---\nissue: {id}\nworkflow: implement\nrevision: 3\nstatus: {status}\n\
             started: 2026-11-21 11:00\nupdated: 2026-11-21 12:00\n---\n{body}"
        ),
    )
    .expect("run.md");
}

/// A run in a lane nobody has to act on: a clean tree, a paused run, a
/// triage run, a running run and two landed ones — with the two attention
/// runs (one waiting, one blocked) the sentence must count.
fn seed_mixed_repo(home: &Path, name: &str) -> PathBuf {
    let repo = seed_repo(home, name);
    seed_spec(&repo, "waiting", "ready-for-agent", "A waiting run");
    seed_run(
        &repo,
        "waiting",
        "waiting",
        &[("review", "-", 1, "waiting")],
    );
    seed_spec(&repo, "blocked", "ready-for-agent", "A blocked run");
    seed_run(&repo, "blocked", "blocked", &[("code", "-", 1, "blocked")]);
    seed_spec(&repo, "paused", "ready-for-agent", "A paused run");
    seed_run(&repo, "paused", "paused", &[("review", "-", 1, "paused")]);
    // a triage run: its spec exists but no status has been written
    let triage = issue_dir(&repo, "triage");
    std::fs::write(triage.join("spec.md"), "# A new run\n\nBody.\n").expect("triage spec");
    seed_spec(&repo, "moving", "ready-for-agent", "A moving run");
    seed_run(&repo, "moving", "running", &[("code", "-", 1, "running")]);
    seed_spec(&repo, "landed-a", "done", "A landed run");
    seed_run(&repo, "landed-a", "merged", &[("merge", "-", 1, "merged")]);
    seed_spec(&repo, "landed-b", "done", "Another landed run");
    seed_run(&repo, "landed-b", "merged", &[("merge", "-", 1, "merged")]);
    commit_all(&repo);
    repo
}

#[test]
fn attention_is_waiting_plus_blocked_and_paused_and_triage_are_not_counted() {
    let home = scratch_dir("attention");
    let repo = seed_mixed_repo(&home, "repo");

    let snapshot = store::scan(std::slice::from_ref(&repo));
    let counts = snapshot.scope_counts(None);

    assert_eq!((counts.waiting, counts.blocked), (1, 1));
    assert_eq!(counts.attention, 2, "attention is waiting + blocked");
    assert_eq!(counts.paused, 1, "a paused run is its own lane");
    assert_eq!(counts.triage, 1, "a run waiting for a spec is its own lane");
    assert_eq!(counts.running, 1);
    assert_eq!(counts.landed, 2, "done and merged are both landed");
    assert_eq!(counts.ready, 0);
    assert_eq!(counts.total, 7, "every run in the scope is counted once");
    assert_eq!(counts.dirty, 0, "a committed tree is clean");
    assert_eq!(
        counts.waiting
            + counts.blocked
            + counts.running
            + counts.paused
            + counts.triage
            + counts.ready
            + counts.landed,
        counts.total,
        "the lanes partition the runs"
    );

    cleanup(home);
}

#[test]
fn a_dirty_tree_is_reported_beside_attention_and_never_inside_it() {
    let home = scratch_dir("dirty");
    let repo = seed_repo(&home, "repo");
    // one waiting run only, so a stray dirty count would move the number
    seed_spec(&repo, "waiting", "ready-for-agent", "A waiting run");
    seed_run(
        &repo,
        "waiting",
        "waiting",
        &[("review", "-", 1, "waiting")],
    );
    commit_all(&repo);

    let clean = store::scan(std::slice::from_ref(&repo));
    let before = clean.scope_counts(None);
    assert_eq!(before.dirty, 0);
    assert_eq!(before.attention, 1);

    std::fs::write(repo.join("uncommitted.txt"), "not committed").expect("dirty file");
    let dirty = store::scan(std::slice::from_ref(&repo));
    let after = dirty.scope_counts(None);

    assert_eq!(after.dirty, 1, "the uncommitted tree is reported");
    assert_eq!(
        after.attention, before.attention,
        "a dirty tree never raises the attention number"
    );
    assert_eq!(after.total, before.total, "and it is not a run");
    assert_eq!(dirty.need_you_count(None), before.attention);

    cleanup(home);
}

#[test]
fn a_scope_narrows_the_runs_and_the_dirty_repositories_together() {
    let home = scratch_dir("scope");
    let quiet = seed_repo(&home, "repo-quiet");
    seed_spec(&quiet, "landed", "done", "A landed run");
    seed_run(&quiet, "landed", "merged", &[("merge", "-", 1, "merged")]);
    let busy = seed_mixed_repo(&home, "repo-busy");
    std::fs::write(quiet.join("uncommitted.txt"), "not committed").expect("dirty file");

    let snapshot = store::scan(&[quiet.clone(), busy.clone()]);

    let all = snapshot.scope_counts(None);
    assert_eq!(all.total, 8);
    assert_eq!(all.attention, 2);
    assert_eq!(all.dirty, 1, "only the quiet repository is dirty");

    let quiet_counts = snapshot.scope_counts(Some(&quiet));
    assert_eq!(quiet_counts.total, 1);
    assert_eq!(quiet_counts.attention, 0);
    assert_eq!(quiet_counts.landed, 1);
    assert_eq!(quiet_counts.dirty, 1, "the scope's own dirty mark");

    let busy_counts = snapshot.scope_counts(Some(&busy));
    assert_eq!(busy_counts.total, 7);
    assert_eq!(busy_counts.attention, 2);
    assert_eq!(busy_counts.dirty, 0);

    cleanup(home);
}

#[test]
fn need_you_count_reads_the_one_attention_predicate() {
    let home = scratch_dir("one-predicate");
    let repo = seed_mixed_repo(&home, "repo");
    std::fs::write(repo.join("uncommitted.txt"), "not committed").expect("dirty file");

    let snapshot = store::scan(std::slice::from_ref(&repo));
    for scope in [None, Some(repo.as_path())] {
        assert_eq!(
            snapshot.need_you_count(scope),
            snapshot.scope_counts(scope).attention,
            "the title bar and the list sentence read one predicate"
        );
    }
    assert_eq!(snapshot.need_you_count(None), 2);
    assert_eq!(
        snapshot.need_you_count(None),
        snapshot.repos[0].needs_attention(),
        "the repository's own count agrees"
    );

    cleanup(home);
}

#[test]
fn the_list_sentence_reads_the_scope_counts() {
    let home = scratch_dir("sentence");
    let repo = seed_mixed_repo(&home, "repo");
    std::fs::write(repo.join("uncommitted.txt"), "not committed").expect("dirty file");

    let snapshot = store::scan(std::slice::from_ref(&repo));
    let counts = snapshot.scope_counts(None);
    assert_eq!(counts.dirty, 1);

    assert_eq!(
        copy::runs_summary(counts.attention, counts.total, counts.dirty),
        "2 of 7 need attention · 7 runs · 1 dirty",
        "the sentence counts runs, not repositories, and names the dirty tree apart"
    );

    // The paused and triage runs leaving attention is what changed: the same
    // turns count seven runs, and only two of them need a person.
    assert_eq!(counts.attention, counts.waiting + counts.blocked);
    assert_ne!(counts.attention, counts.total);

    cleanup(home);
}

#[test]
fn the_sentence_is_stable_at_zero() {
    let home = scratch_dir("zero");
    let repo = seed_repo(&home, "repo");

    let snapshot = store::scan(std::slice::from_ref(&repo));
    let counts = snapshot.scope_counts(None);
    assert_eq!(
        counts,
        ScopeCounts::default(),
        "an empty scope counts nothing"
    );
    assert_eq!(
        copy::runs_summary(counts.attention, counts.total, counts.dirty),
        "0 of 0 need attention · 0 runs · 0 dirty",
        "the words stay at zero"
    );
    assert_eq!(snapshot.need_you_count(None), 0);

    cleanup(home);
}
