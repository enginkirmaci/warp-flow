//! One run per repository, across processes.
//!
//! The host already refuses a second run inside one process, but nothing stops
//! the CLI and a window from driving the same issue folder at once. Both write
//! `run.md`, ask questions and stage commits, so two engines would interleave
//! their records and their merges. This lock is held for the runner's whole
//! life; the kernel releases it when the process exits, however it exits, so a
//! crash does not leave a lock a person has to remove.
//!
//! The lock file lives inside the repository's common git directory (`.git/`
//! for the main checkout and every linked worktree), where it cannot make the
//! checkout dirty. A repository without a common git directory falls back to
//! `.scratch/`, and a runner with no repository keeps it in the issue folder.
//! Its contents name the owner for the refusal message; the file itself is not
//! the lock.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

use crate::run::timestamp;
use crate::{Error, Result, VERSION};

/// The lock file's name inside the folder it guards.
const LOCK_FILE: &str = ".warp-flow.lock";

/// How long a successful common-git-dir answer is reused when the checkout's
/// topology has not moved. A marker change invalidates it at once; this bound
/// only catches changes outside the checkout itself, such as git becoming
/// unusable (for example a refused `safe.directory`).
const COMMON_GIT_DIR_TTL: Duration = Duration::from_secs(30);

/// The identity of the nearest `.git` marker above a checkout root, plus the
/// environment variables that redirect git's answer.
///
/// A marker that appears, disappears or moves, a worktree whose `.git` pointer
/// is rewritten, or a `commondir` that changes all produce a different stamp,
/// so a cached lock folder is never reused for a different repository.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TopologyStamp {
    marker: Option<GitMarkerStamp>,
    env: GitEnvStamp,
}

impl TopologyStamp {
    fn of(root: &Path) -> Self {
        Self {
            marker: marker_stamp(root),
            env: GitEnvStamp {
                dir: std::env::var_os("GIT_DIR"),
                common_dir: std::env::var_os("GIT_COMMON_DIR"),
                work_tree: std::env::var_os("GIT_WORK_TREE"),
            },
        }
    }
}

/// The nearest ancestor holding `.git`, and what that marker says.
#[derive(Clone, Debug, PartialEq, Eq)]
struct GitMarkerStamp {
    holder: PathBuf,
    /// The symlink target when `.git` is a symlink; `None` otherwise.
    link: Option<String>,
    entry: GitEntryStamp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum GitEntryStamp {
    Directory,
    /// A `.git` file: its pointer text and the `commondir` of the git
    /// directory it names (present for linked worktrees, absent for a plain
    /// separate git dir).
    File {
        content: Option<String>,
        common: Option<String>,
    },
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct GitEnvStamp {
    dir: Option<OsString>,
    common_dir: Option<OsString>,
    work_tree: Option<OsString>,
}

/// One cached successful answer, keyed by the root it was asked for.
struct CachedCommonDir {
    stamp: TopologyStamp,
    common: PathBuf,
    checked: Instant,
}

/// Successful answers only: a failed probe must never pin a checkout to the
/// `.scratch/` fallback for the rest of the process.
static COMMON_GIT_DIRS: LazyLock<Mutex<HashMap<PathBuf, CachedCommonDir>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn marker_stamp(root: &Path) -> Option<GitMarkerStamp> {
    let holder = root
        .ancestors()
        .find(|dir| dir.join(".git").symlink_metadata().is_ok())?;
    let git = holder.join(".git");
    let link = fs::symlink_metadata(&git)
        .ok()
        .filter(|meta| meta.file_type().is_symlink())
        .and_then(|_| fs::read_link(&git).ok())
        .map(|target| target.to_string_lossy().into_owned());
    let entry = match fs::metadata(&git) {
        Ok(meta) if meta.is_dir() => GitEntryStamp::Directory,
        Ok(meta) if meta.is_file() => {
            let content = fs::read_to_string(&git).ok();
            let common = content.as_deref().and_then(|text| {
                let pointer = text.trim().strip_prefix("gitdir:")?.trim();
                let gitdir = if Path::new(pointer).is_absolute() {
                    PathBuf::from(pointer)
                } else {
                    holder.join(pointer)
                };
                fs::read_to_string(gitdir.join("commondir")).ok()
            });
            GitEntryStamp::File { content, common }
        }
        _ => GitEntryStamp::Other,
    };
    Some(GitMarkerStamp {
        holder: holder.to_path_buf(),
        link,
        entry,
    })
}

/// The repository's common git directory, as `git rev-parse --git-common-dir`
/// reports it.
///
/// The answer is absolute for a linked worktree and `.git` relative to the
/// checkout for the main one, so a relative answer is resolved against `root`.
/// A directory git does not see as a checkout, and a bare repository (whose
/// common directory is `.`), both answer `None` so the caller keeps its old
/// fallback.
fn git_common_dir(root: &Path) -> Option<PathBuf> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--git-common-dir"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::process::hide_console(&mut command);
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let reported = String::from_utf8_lossy(&output.stdout);
    let reported = reported.trim();
    // A bare repository reports `.`; there is no checkout directory to share
    // a lock through, so keep the non-git fallback.
    if reported.is_empty() || reported == "." {
        return None;
    }
    let path = PathBuf::from(reported);
    Some(if path.is_absolute() {
        path
    } else {
        root.join(path)
    })
}

/// The common git directory for a passive reader (`run_driver`, `lock_path`),
/// reusing a successful answer while the checkout's topology and environment
/// are unchanged and the answer is still fresh. The scan loop asks this for
/// every repository every poll; without the cache each poll spawned a `git`
/// child for an answer that only moves with the checkout's topology.
fn common_git_dir(root: &Path) -> Option<PathBuf> {
    let stamp = TopologyStamp::of(root);
    {
        let cache = COMMON_GIT_DIRS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = cache.get(root)
            && entry.stamp == stamp
            && entry.checked.elapsed() < COMMON_GIT_DIR_TTL
            && entry.common.is_dir()
        {
            return Some(entry.common.clone());
        }
    }
    let computed = git_common_dir(root);
    let mut cache = COMMON_GIT_DIRS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    match computed {
        Some(common) => {
            cache.insert(
                root.to_path_buf(),
                CachedCommonDir {
                    stamp,
                    common: common.clone(),
                    checked: Instant::now(),
                },
            );
            Some(common)
        }
        None => {
            cache.remove(root);
            None
        }
    }
}

/// The folder a run's cross-process lock lives in, for the same choice the
/// runner makes: the repository's common git directory when the checkout has
/// one, the repository's `.scratch/` otherwise, or the issue folder when there
/// is no repository.
fn lock_folder(repo: Option<&Path>, issue: &Path) -> PathBuf {
    match repo {
        Some(root) => {
            if let Some(common) = common_git_dir(root) {
                common
            } else if root.join(".git").is_dir() {
                root.join(".git")
            } else {
                root.join(".scratch")
            }
        }
        None => issue.to_path_buf(),
    }
}

/// The run lock file for `repo`'s repository and `issue`.
///
/// This is the one path rule shared by [`run_driver`], [`RunLock::acquire`]
/// (through the folder its caller passes) and `doctor`: the repository's
/// common git directory, its `.scratch/` as a non-git fallback, or the issue
/// folder when there is no repository.
pub fn lock_path(repo: Option<&Path>, issue: &Path) -> PathBuf {
    lock_folder(repo, issue).join(LOCK_FILE)
}

/// Resolve the folder a caller handed to [`RunLock::acquire`] to the shared
/// lock folder.
///
/// `Runner` passes `.git/` for a checkout whose `.git` is a directory, `.scratch/`
/// when `.git` is a file (a linked worktree) or absent, and the issue folder
/// when there is no repository. A linked worktree therefore lands in the main
/// checkout's common git directory; a genuinely non-git folder keeps the
/// folder the caller chose.
fn resolve_acquire_folder(folder: &Path) -> PathBuf {
    let root = if folder.file_name() == Some(OsStr::new(".git")) && folder.is_dir() {
        folder.parent()
    } else if folder.file_name() == Some(OsStr::new(".scratch")) {
        folder.parent()
    } else {
        None
    };
    if let Some(root) = root
        // Acquisition asks git fresh: this one-shot path must agree with
        // another process's fresh answer even if the passive cache is stale.
        && let Some(common) = git_common_dir(root)
    {
        return common;
    }
    folder.to_path_buf()
}

/// The owner of the live run lock for `issue`'s repository, or `None` when no
/// process is driving a run there.
///
/// The answer is liveness, not the file's text: the check takes the lock for
/// an instant and releases it, and the kernel releases a holder's lock when
/// that process exits, however it exits. A stale file left by a crash reads
/// as `None`, so a record that still says `running` with no holder is a
/// takeover to resume. `Some` names the holder in the lock file's own words
/// (`pid N · <program> V · since …`, e.g. `warp-flow` or `warp-flow-cli`), so
/// the window can say who is driving and a CLI peer can tell a CLI driver from
/// another program before it signals it.
pub fn run_driver(repo: Option<&Path>, issue: &Path) -> Option<String> {
    let path = lock_path(repo, issue);
    // Read-only for the caller: a check never creates the lock file.
    let file = OpenOptions::new().read(true).write(true).open(&path).ok()?;
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            None
        }
        Err(std::fs::TryLockError::WouldBlock) => {
            let owner = fs::read_to_string(&path).unwrap_or_default();
            let owner = owner.trim().replace('\n', " ");
            Some(if owner.is_empty() {
                "an unknown process".to_owned()
            } else {
                owner
            })
        }
        Err(std::fs::TryLockError::Error(_)) => None,
    }
}

/// The `issue <path>` segment of a lock owner line, when one was recorded.
///
/// The segment sits after `since` so positional `pid` / program / `since`
/// readers (`LockOwner::parse`) keep their exact fields.
fn owner_issue(owner: &str) -> Option<&str> {
    owner.split('·').map(str::trim).find_map(|part| {
        part.strip_prefix("issue ")
            .map(str::trim)
            .filter(|path| !path.is_empty())
    })
}

/// The live lock holder only when it drives `issue` (or names no issue).
///
/// A driver lock is shared by the whole repository, so without an issue name a
/// driver of issue B makes issue A's stale `running:` label look live. When the
/// owner line carries `· issue <path>`, only a match with `issue`'s canonical
/// path counts. An owner line without the segment (legacy driver or plain
/// [`RunLock::acquire`]) conservatively still counts for any issue.
pub(crate) fn live_driver_for(repo: Option<&Path>, issue: &Path) -> Option<String> {
    let owner = run_driver(repo, issue)?;
    let Some(recorded) = owner_issue(&owner) else {
        return Some(owner);
    };
    let recorded_path = Path::new(recorded);
    let recorded_canonical = recorded_path
        .canonicalize()
        .unwrap_or_else(|_| recorded_path.to_path_buf());
    let wanted = issue.canonicalize().unwrap_or_else(|_| issue.to_path_buf());
    (recorded_canonical == wanted).then_some(owner)
}

/// An exclusive, process-wide claim on one run.
///
/// Dropping it closes the file, which releases the operating-system lock.
#[derive(Debug)]
pub(crate) struct RunLock {
    _file: File,
    _path: PathBuf,
}

impl RunLock {
    /// Claim `folder` for this process, or say who holds it.
    ///
    /// `folder` is the folder the caller chose by the legacy rule (`.git/`,
    /// `.scratch/`, or the issue folder); a repository's folder is resolved to
    /// its common git directory so every linked worktree shares one lock. The
    /// folder is created when missing.
    #[cfg(test)]
    pub(crate) fn acquire(folder: &Path) -> Result<Self> {
        Self::acquire_inner(folder, None)
    }

    /// Claim the repository's lock folder and record which `issue` drives it.
    ///
    /// The lock itself is still the repository-wide one in
    /// [`resolve_acquire_folder`]'s folder; the extra `· issue <path>` tail on
    /// the owner line lets [`live_driver_for`] tell a driver of this issue from
    /// a driver of another issue in the same repository.
    pub(crate) fn acquire_for(folder: &Path, issue: &Path) -> Result<Self> {
        Self::acquire_inner(folder, Some(issue))
    }

    fn acquire_inner(folder: &Path, issue: Option<&Path>) -> Result<Self> {
        let folder = resolve_acquire_folder(folder);
        let folder = folder.as_path();
        fs::create_dir_all(folder).map_err(|error| Error::io(folder, error))?;
        let path = folder.join(LOCK_FILE);
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|error| Error::io(&path, error))?;
        // A lock is per open file description, and a child inherits the
        // descriptions of the process that forked it until it execs. Another
        // run's gate can fork at the instant this run's predecessor releases
        // its lock, so a first `try_lock` can see that short-lived holder.
        // Twenty short retries outlive the fork-to-exec window without waiting
        // on a real second engine.
        let mut waits = 0;
        loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) if waits < 20 => {
                    waits += 1;
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    let owner = fs::read_to_string(&path).unwrap_or_default();
                    let owner = owner.trim().replace('\n', " ");
                    let who = if owner.is_empty() {
                        "an unknown process".to_owned()
                    } else {
                        owner
                    };
                    return Err(Error::Run(format!(
                        "another warp-flow process is already driving this run ({who}); stop \
                         it before starting another engine on `{}`",
                        folder.display()
                    )));
                }
                Err(std::fs::TryLockError::Error(error)) => {
                    return Err(Error::io(&path, error));
                }
            }
        }
        // The lock is ours, so the file may be rewritten with the current
        // owner. A failure to write is not a failure to lock: the message is
        // a convenience, not the claim.
        let _ = file.set_len(0);
        let mut owner = format!(
            "pid {} · {} {} · since {}",
            std::process::id(),
            program_name(),
            VERSION,
            timestamp(SystemTime::now())
        );
        if let Some(issue) = issue {
            let canonical = issue.canonicalize().unwrap_or_else(|_| issue.to_path_buf());
            let display = canonical.to_string_lossy().replace('\n', " ");
            owner.push_str(&format!(" · issue {display}"));
        }
        let _ = writeln!(file, "{owner}");
        let _ = file.flush();
        Ok(Self {
            _file: file,
            _path: path,
        })
    }
}

/// The basename this process was invoked as, so the lock's owner line names
/// `warp-flow-cli` for a CLI driver and `warp-flow` for the window (and the
/// test binary for a probe). Never empty.
fn program_name() -> String {
    std::env::args_os()
        .next()
        .and_then(|arg| {
            Path::new(&arg)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "warp-flow".to_owned())
}

impl Drop for RunLock {
    fn drop(&mut self) {
        let _ = self._file.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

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

    /// A repository with `main`, one commit and a local identity.
    fn repository(dir: &TempDir) -> PathBuf {
        let root = dir.path().join("repo");
        fs::create_dir(&root).expect("repository directory");
        git(&root, &["init", "--initial-branch=main", "--quiet"]);
        git(&root, &["config", "user.email", "engine@example.com"]);
        git(&root, &["config", "user.name", "Engine Probe"]);
        git(&root, &["config", "commit.gpgsign", "false"]);
        fs::write(root.join("readme.md"), "probe\n").expect("readme");
        git(&root, &["add", "readme.md"]);
        git(&root, &["commit", "--quiet", "-m", "first"]);
        root
    }

    /// Add a linked worktree of `root` at `path` on a fresh branch.
    fn linked_worktree(root: &Path, path: &Path) {
        git(
            root,
            &[
                "worktree",
                "add",
                "--quiet",
                "-b",
                "linked",
                &path.to_string_lossy(),
            ],
        );
    }

    #[test]
    fn the_lock_path_is_the_common_git_dir_for_a_linked_worktree() {
        let dir = TempDir::new();
        let root = repository(&dir);
        let linked = dir.path().join("linked");
        linked_worktree(&root, &linked);

        let main_lock = lock_path(Some(&root), &root);
        let linked_lock = lock_path(Some(&linked), &linked);
        assert_eq!(
            main_lock.file_name(),
            Some(OsStr::new(LOCK_FILE)),
            "{main_lock:?}"
        );
        assert_eq!(
            linked_lock.file_name(),
            Some(OsStr::new(LOCK_FILE)),
            "{linked_lock:?}"
        );
        let main_dir = main_lock.parent().expect("main lock folder");
        let linked_dir = linked_lock.parent().expect("linked lock folder");
        assert_eq!(
            main_dir.canonicalize().expect("main folder canonical"),
            linked_dir.canonicalize().expect("linked folder canonical"),
            "the main checkout and its linked worktree share one lock folder"
        );
        assert_eq!(
            linked_dir.canonicalize().expect("linked folder canonical"),
            root.join(".git")
                .canonicalize()
                .expect("common dir canonical"),
        );
    }

    #[test]
    fn a_lock_in_the_main_checkout_excludes_its_linked_worktree() {
        let dir = TempDir::new();
        let root = repository(&dir);
        let linked = dir.path().join("linked");
        linked_worktree(&root, &linked);

        // These are the folders Runner::build passes: `.git` in the main
        // checkout (where `.git` is a directory) and `.scratch` in a linked
        // worktree (where `.git` is a file).
        let main_lock = RunLock::acquire(&root.join(".git")).expect("main lock");
        let owner = fs::read_to_string(root.join(".git").join(LOCK_FILE)).expect("owner line");
        assert!(
            owner.contains(&format!("pid {}", std::process::id())),
            "the owner line names this process: {owner}"
        );
        assert!(
            owner.contains(" · "),
            "the owner line keeps its fields: {owner}"
        );
        assert!(
            run_driver(Some(&root), &root).is_some(),
            "the main checkout sees the lock it holds"
        );
        assert!(
            run_driver(Some(&linked), &linked).is_some(),
            "the linked worktree sees the main checkout's lock"
        );

        let error = RunLock::acquire(&linked.join(".scratch"))
            .expect_err("the linked worktree must be excluded");
        let message = error.to_string();
        assert!(
            message.contains("another warp-flow process is already driving this run"),
            "{message}"
        );
        assert!(
            !linked.join(".scratch").join(LOCK_FILE).exists(),
            "the excluded worktree got no private lock file"
        );
        drop(main_lock);

        assert!(
            run_driver(Some(&linked), &linked).is_none(),
            "dropping the main lock releases the worktree"
        );
        let linked_lock = RunLock::acquire(&linked.join(".scratch"))
            .expect("the linked worktree takes the shared lock");
        let error = RunLock::acquire(&root.join(".git"))
            .expect_err("the main checkout is excluded while the worktree drives");
        assert!(
            error
                .to_string()
                .contains("another warp-flow process is already driving this run"),
            "{error}"
        );
        drop(linked_lock);
    }

    #[test]
    fn a_non_git_or_bare_repository_keeps_its_fallback_folder() {
        let dir = TempDir::new();
        let plain = dir.path().join("plain");
        fs::create_dir(&plain).expect("plain folder");
        let issue = plain.join(".scratch/demo");
        fs::create_dir_all(&issue).expect("issue folder");
        assert_eq!(
            lock_path(Some(&plain), &issue),
            plain.join(".scratch").join(LOCK_FILE),
            "a non-git folder keeps the `.scratch/` fallback"
        );
        assert_eq!(
            lock_path(None, &issue),
            issue.join(LOCK_FILE),
            "a runner with no repository keeps the issue-folder fallback"
        );
        let lock = RunLock::acquire(&plain.join(".scratch")).expect("fallback lock");
        assert!(
            plain.join(".scratch").join(LOCK_FILE).is_file(),
            "the fallback lock file exists"
        );
        drop(lock);

        let bare = dir.path().join("bare.git");
        fs::create_dir(&bare).expect("bare folder");
        git(&bare, &["init", "--bare", "--quiet"]);
        assert_eq!(
            lock_path(Some(&bare), &bare),
            bare.join(".scratch").join(LOCK_FILE),
            "a bare repository keeps the `.scratch/` fallback"
        );
    }

    #[test]
    fn a_successful_common_dir_answer_is_cached_while_the_checkout_stays() {
        let dir = TempDir::new();
        let root = repository(&dir);
        let expected = root.join(".git").join(LOCK_FILE);
        assert_eq!(lock_path(Some(&root), &root), expected);
        let first = COMMON_GIT_DIRS
            .lock()
            .expect("common-dir cache")
            .get(&root)
            .expect("the successful answer is cached")
            .checked;

        assert_eq!(lock_path(Some(&root), &root), expected);
        let second = COMMON_GIT_DIRS
            .lock()
            .expect("common-dir cache")
            .get(&root)
            .expect("the cached answer stays")
            .checked;
        assert_eq!(first, second, "the repeated read reused the cached answer");
    }

    #[test]
    fn a_failed_answer_is_not_cached_and_a_changed_marker_is_seen() {
        let dir = TempDir::new();
        let root = dir.path().join("repo-later");
        fs::create_dir(&root).expect("plain folder");
        assert_eq!(
            lock_path(Some(&root), &root),
            root.join(".scratch").join(LOCK_FILE),
            "a folder that is not a checkout keeps the fallback"
        );
        assert!(
            !COMMON_GIT_DIRS
                .lock()
                .expect("common-dir cache")
                .contains_key(&root),
            "a failed probe is not cached"
        );

        git(&root, &["init", "--initial-branch=main", "--quiet"]);
        assert_eq!(
            lock_path(Some(&root), &root),
            root.join(".git").join(LOCK_FILE),
            "a repository created after the failed probe is seen"
        );

        fs::remove_dir_all(root.join(".git")).expect("remove .git");
        assert_eq!(
            lock_path(Some(&root), &root),
            root.join(".scratch").join(LOCK_FILE),
            "a removed .git marker falls back at once instead of keeping the cached path"
        );
    }

    #[test]
    fn a_rewritten_worktree_pointer_invalidates_the_cached_common_dir() {
        let dir = TempDir::new();
        let root = repository(&dir);
        let linked = dir.path().join("linked");
        linked_worktree(&root, &linked);
        let before = lock_path(Some(&linked), &linked);
        assert_eq!(
            before
                .parent()
                .expect("lock folder")
                .canonicalize()
                .expect("lock folder canonical"),
            root.join(".git").canonicalize().expect("common canonical"),
            "the worktree starts on the main checkout's common dir"
        );

        // Move the main checkout; the worktree's `.git` pointer is now stale.
        // The cached common dir must not be served for it.
        let moved = dir.path().join("moved");
        fs::rename(&root, &moved).expect("move main checkout");
        assert_ne!(
            lock_path(Some(&linked), &linked),
            root.join(".git").join(LOCK_FILE),
            "the moved common directory is not served from the cache"
        );

        // Repairing the worktree rewrites its `.git` pointer to the new
        // common directory, and the fresh answer must be picked up.
        git(&moved, &["worktree", "repair", &linked.to_string_lossy()]);
        assert_eq!(
            lock_path(Some(&linked), &linked),
            moved.join(".git").join(LOCK_FILE),
            "the repaired worktree's new common directory is used"
        );
    }

    #[test]
    fn owner_issue_reads_only_the_trailing_issue_segment() {
        assert_eq!(
            owner_issue("pid 4242 · warp-flow-cli 0.1.245 · since 2026-12-27T21:00:00+03:00"),
            None,
            "a legacy owner line names no issue"
        );
        let owner = "pid 4242 · warp-flow-cli 0.1.245 · since 2026-12-27T21:00:00+03:00 · issue /repo/.scratch/a b";
        assert_eq!(owner_issue(owner), Some("/repo/.scratch/a b"));
        let segments: Vec<&str> = owner.split('·').map(str::trim).collect();
        assert_eq!(segments[0], "pid 4242");
        assert_eq!(
            segments[1].split_whitespace().next(),
            Some("warp-flow-cli"),
            "LockOwner::parse still reads the program as the second segment"
        );
        assert!(segments[2].starts_with("since "));
    }

    #[test]
    fn acquire_for_writes_issue_tail_and_live_driver_for_filters_by_issue() {
        let dir = TempDir::new();
        let root = repository(&dir);
        let issue_a = root.join(".scratch/issue-a");
        let issue_b = root.join(".scratch/issue-b");
        fs::create_dir_all(&issue_a).expect("issue a folder");
        fs::create_dir_all(&issue_b).expect("issue b folder");

        let lock = RunLock::acquire_for(&root.join(".git"), &issue_a).expect("issue a lock");
        let owner = fs::read_to_string(root.join(".git").join(LOCK_FILE)).expect("owner line");
        assert!(
            owner.contains(&format!("pid {}", std::process::id())),
            "{owner}"
        );
        assert!(
            owner.contains(&format!(" {} {} ", program_name(), VERSION)),
            "{owner}"
        );
        assert!(
            owner.trim_end().ends_with(&format!(
                " · issue {}",
                issue_a.canonicalize().expect("canonical issue a").display()
            )),
            "the issue segment sits last after `since`: {owner}"
        );

        // `run_driver` stays repo-wide and returns the raw owner text.
        assert_eq!(
            run_driver(Some(&root), &issue_b).as_deref(),
            Some(owner.trim())
        );
        assert!(live_driver_for(Some(&root), &issue_a).is_some());
        assert!(
            live_driver_for(Some(&root), &issue_b).is_none(),
            "issue B does not read issue A's lock as driving issue B"
        );
        drop(lock);

        assert!(live_driver_for(Some(&root), &issue_a).is_none());
        let legacy = RunLock::acquire(&root.join(".git")).expect("legacy lock");
        let legacy_owner = fs::read_to_string(root.join(".git").join(LOCK_FILE)).expect("owner");
        assert_eq!(owner_issue(legacy_owner.trim()), None);
        assert!(
            live_driver_for(Some(&root), &issue_b).is_some(),
            "an owner line without an issue segment stays conservative"
        );
        drop(legacy);
    }
}
