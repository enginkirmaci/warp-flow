//! The scanner: one repository's reading, cached by fingerprint, and the
//! filesystem facts that decide what changed.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};

use warp_flow_core::flows::{FlowSet, is_valid_id};
use warp_flow_core::graph::{StepKind, Workflow};
use warp_flow_core::layout;
use warp_flow_core::worktree::Repo;

use super::model::{Column, FlowView, RepoView, Run, RunKey, RunState, Snapshot, parse_stamp};
use super::reads::{
    is_attempt_row, open_questions, read_doc, read_evidence, read_repairs, read_sessions,
    read_tasks, read_workflow, table_rows, title_of, workflow_name,
};
use super::views::{log_steps, step_views, task_levels};
use super::{absolute, folder_name};

/// How long a repository's dirty mark is reused. `git status` is the scan's
/// most expensive child, and a ten-second-old dot is not a wrong answer for a
/// board read every two seconds.
const DIRTY_TTL: Duration = Duration::from_secs(10);

/// The metadata of one file, as the cache compares it.
type FileStamp = Option<(u64, Option<SystemTime>)>;

/// The metadata of one repository's whole flow set: the legacy
/// `.flow/workflow.toml` and every valid `.flow/<id>.toml`, keyed by file name.
///
/// A run without a pinned copy reads the repository's default flow, which can
/// be the legacy file or a named one, so a cache that only watched
/// `workflow.toml` could keep serving a graph from a flow that changed or
/// stopped being the default. Unrelated files and subdirectories are ignored,
/// matching [`FlowSet::discover`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
struct FlowStamp {
    files: Vec<(String, FileStamp)>,
    /// Whether `.flow/` exists but could not be read: an unreadable folder is
    /// not an empty one.
    unreadable: bool,
}

impl FlowStamp {
    fn of(repo_root: &Path) -> Self {
        let folder = layout::dir(repo_root);
        let read = match fs::read_dir(&folder) {
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Self::default();
            }
            Err(_) => {
                return Self {
                    files: Vec::new(),
                    unreadable: true,
                };
            }
        };
        let mut files = Vec::new();
        for item in read.flatten() {
            let path = item.path();
            let Some(name) = item.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if path.is_dir() {
                continue;
            }
            let is_flow = name == layout::WORKFLOW_FILE
                || name.strip_suffix(".toml").is_some_and(is_valid_id);
            if !is_flow {
                continue;
            }
            let stamp = fs::metadata(&path)
                .ok()
                .map(|meta| (meta.len(), meta.modified().ok()));
            files.push((name, stamp));
        }
        files.sort();
        Self {
            files,
            unreadable: false,
        }
    }
}

/// The filesystem facts that decide what `Repo::open` would answer, without
/// running git to ask it.
///
/// A folder is inside a checkout when it or one of its ancestors holds a
/// `.git` entry, and which root git reports depends on the highest such
/// ancestor (a worktree's `.git` is a file naming a git dir, a checkout's is a
/// directory). `Repo::open` answers both with one `git rev-parse`, but running
/// it per repository per two-second poll is still a process per repository
/// every poll for an answer that only moves with the checkout's topology, so
/// this stamp reads the same facts more cheaply: the folder's own identity and
/// the identity of the `.git` entry the nearest ancestor holds.
///
/// A `.git` entry that appears, disappears or is replaced moves the stamp, so
/// the cached root is dropped exactly when it could be wrong. Nothing inside
/// `.git/` is inspected: its own files change constantly and none of them
/// changes the root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RepoStamp {
    /// The configured folder's own identity, so a replaced folder re-opens.
    folder: FileStamp,
    /// The nearest ancestor holding `.git`, with that entry's identity.
    marker: Option<(PathBuf, FileStamp)>,
}

impl RepoStamp {
    /// The stamp for `folder` as the filesystem has it now.
    pub(super) fn of(folder: &Path) -> Self {
        Self {
            folder: fs::metadata(folder)
                .ok()
                .map(|meta| (meta.len(), meta.modified().ok())),
            marker: folder
                .ancestors()
                .find(|dir| dir.join(".git").exists())
                .map(|dir| {
                    let stamp = fs::metadata(dir.join(".git"))
                        .ok()
                        .map(|meta| (meta.len(), meta.modified().ok()));
                    (dir.to_path_buf(), stamp)
                }),
        }
    }
}

/// One issue folder's last reading, and the fingerprint it was read from.
struct CachedRun {
    fingerprint: u64,
    note: Option<String>,
    /// The configured repository path and resolved root this reading came from.
    /// Two configured spellings of one checkout (root and subfolder) keep their
    /// own `Run.key.repo` instead of sharing a key.
    repo_path: PathBuf,
    repo_root: Option<PathBuf>,
    /// The repository's whole flow-set stamp, for a run whose folder carries no
    /// pinned copy: editing the default flow — legacy or named — changes the
    /// graph such a run reads.
    template: FlowStamp,
    run: Run,
}

/// The flow summaries and discovery problem read from one flow-set stamp.
#[derive(Clone)]
struct CachedFlows {
    flows: Vec<FlowView>,
    problem: Option<String>,
}

/// One repository's slow answers: its dirty mark, gate count and flow set.
#[derive(Default)]
pub(super) struct CachedRepo {
    /// The root `Repo::open` resolved for this configured folder, and the
    /// folder's git topology it was resolved from.
    ///
    /// Opening a repository is two `git rev-parse` children — the kit's
    /// `toplevel` call failing into the `is_repository` fallback — and the
    /// answer only changes when the folder stops or starts being a checkout,
    /// which is exactly what [`RepoStamp`] observes.
    pub(super) opened: Option<(RepoStamp, PathBuf)>,
    /// Why the folder did not open as a repository, with the topology it was
    /// asked under and when.
    ///
    /// A refusal is also cached, but only for [`DIRTY_TTL`]: "not a git
    /// repository" is a fact the next poll can reach with local metadata, while
    /// "git could not run" is transient and must not stick until someone runs
    /// `git init`.
    open_failed: Option<(RepoStamp, Instant, String)>,
    dirty: Option<(Instant, bool)>,
    gates: Option<(FileStamp, usize)>,
    /// The flow summaries and their problem, keyed by the whole flow-set stamp
    /// so an edit to any flow — including a named one — refreshes them.
    flows: Option<(FlowStamp, CachedFlows)>,
}

/// A scan that remembers what it read, so a poll that changed nothing does not
/// parse the same folders again. The repository's flow set is cached by a
/// stamp over the legacy file and every valid named flow file, so editing a
/// named flow invalidates its summary and any run that falls back to it.
///
/// The window owns one for its lifetime. An issue folder is fingerprinted by
/// its files' names, sizes and mtimes; an unchanged folder reuses the `Run`
/// it produced last time. The repository's gate count is cached by the
/// workflow file's metadata, and its dirty mark by a short timeout: those are
/// the two answers that cost a process or a parse on every scan, and neither
/// is a live-updating value on the board.
pub struct Scanner {
    runs: HashMap<(PathBuf, PathBuf), CachedRun>,
    pub(super) repos: HashMap<PathBuf, CachedRepo>,
}

impl Scanner {
    /// A scanner with no memory.
    pub fn new() -> Self {
        Self {
            runs: HashMap::new(),
            repos: HashMap::new(),
        }
    }

    /// Read every configured repository. This touches the filesystem, so the
    /// window calls it on the background executor, never inside a frame.
    pub fn scan(&mut self, repos: &[PathBuf]) -> Snapshot {
        Snapshot {
            repos: repos
                .iter()
                .map(|path| self.scan_repo(&absolute(path)))
                .collect(),
        }
    }

    fn scan_repo(&mut self, path: &Path) -> RepoView {
        let name = folder_name(path);
        // A configured folder that is not a git repository is still shown: it
        // is the owner's configuration, and hiding it would explain nothing.
        let (root, mut note) = match self.open_repo(path) {
            Ok(root) => (Some(root), None),
            Err(error) => (None, Some(error)),
        };
        let scan_root = root.clone().unwrap_or_else(|| path.to_path_buf());
        let dirty = root.as_deref().is_some_and(|root| self.dirty(root));
        // the repository's own gate steps, read once per scan: the Repos list shows
        // the count, and a bad file is a note on the rows rather than a failed scan
        let gates = self.gate_count(&scan_root);
        let (flows, flows_problem) = self.flow_summaries(&scan_root);
        let template = template_stamp(root.as_deref());

        let scratch = scan_root.join(".scratch");
        let mut runs = Vec::new();
        let mut seen = BTreeSet::new();
        match fs::read_dir(&scratch) {
            Ok(entries) => {
                for entry in entries.flatten() {
                    let dir = entry.path();
                    if !dir.is_dir() || !is_issue_folder(&dir) {
                        continue;
                    }
                    let dir = canonical_dir(&dir);
                    seen.insert(dir.clone());
                    runs.push(self.run(
                        &dir,
                        path,
                        root.as_deref(),
                        note.as_deref(),
                        template.clone(),
                    ));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                note.get_or_insert_with(|| format!("cannot read {}: {error}", scratch.display()));
            }
        }
        // A folder that left the repository is no longer a cached reading. The
        // check is scoped to this repository's `.scratch/`, so forgetting a
        // repository does not evict another one's entries by accident.
        let scratch = canonical_dir(&scratch);
        self.runs.retain(|(repo_path, dir), _| {
            repo_path.as_path() != path || !dir.starts_with(&scratch) || seen.contains(dir)
        });
        runs.sort_by(|a, b| a.key.id.cmp(&b.key.id));
        // One run per repository, across processes: a live holder of the
        // repository's run lock is a driver this window can see (the CLI or
        // another window), so the run screen can keep its motion and offer no
        // Resume over work that is already continuing.
        let driver = match root.as_deref() {
            Some(root) => warp_flow_core::lock::run_driver(Some(root), &scan_root),
            None => runs
                .iter()
                .find_map(|run| warp_flow_core::lock::run_driver(None, &run.dir)),
        };

        RepoView {
            path: path.to_path_buf(),
            name,
            root,
            dirty,
            note,
            gates,
            flows,
            flows_problem,
            driver,
            runs,
        }
    }

    /// One issue folder, from the cache when its files have not moved.
    fn run(
        &mut self,
        dir: &Path,
        repo_path: &Path,
        repo_root: Option<&Path>,
        note: Option<&str>,
        template: FlowStamp,
    ) -> Run {
        let fingerprint = fingerprint(dir);
        let repo_root_owned = repo_root.map(Path::to_path_buf);
        let cache_key = (repo_path.to_path_buf(), dir.to_path_buf());
        if let Some(cached) = self.runs.get(&cache_key)
            && cached.fingerprint == fingerprint
            && cached.note.as_deref() == note
            && cached.repo_path == repo_path
            && cached.repo_root == repo_root_owned
            && cached.template == template
        {
            return cached.run.clone();
        }
        let scan_stamp = run_stamp(fingerprint, &template, repo_path, repo_root, note);
        let run = scan_run(dir, repo_path, repo_root, note, scan_stamp);
        self.runs.insert(
            cache_key,
            CachedRun {
                fingerprint,
                note: note.map(str::to_owned),
                repo_path: repo_path.to_path_buf(),
                repo_root: repo_root_owned,
                template,
                run: run.clone(),
            },
        );
        run
    }

    /// Whether the checkout is dirty, asked at most once per [`DIRTY_TTL`].
    fn dirty(&mut self, root: &Path) -> bool {
        let entry = self.repos.entry(root.to_path_buf()).or_default();
        if let Some((at, dirty)) = entry.dirty
            && at.elapsed() < DIRTY_TTL
        {
            return dirty;
        }
        let dirty = git_dirty(root);
        entry.dirty = Some((Instant::now(), dirty));
        dirty
    }

    /// Git's top level for `folder`, resolved at most once per poll.
    ///
    /// `Repo::open` shells a `git rev-parse` per repository per scan, so a
    /// board polled every two seconds pays a process a repository per poll to
    /// learn something that only changes when a checkout appears or goes away.
    /// The resolved root is kept per folder and dropped when [`RepoStamp`]
    /// moves, which is the same event that invalidates the folder's own
    /// fingerprint: the folder list, the `.git` marker and the folder's
    /// identity.
    ///
    /// A refusal is cached too, because a folder that is not a checkout costs
    /// the same children to say so and says it every poll. The refusal is held
    /// only for [`DIRTY_TTL`] and only while the topology says the same thing:
    /// an absent `.git` is cheap to notice, but "git could not run" (a missing
    /// binary, a lock timeout) must not outlive the moment it was true, so the
    /// short timeout re-asks and the board recovers on its own.
    fn open_repo(&mut self, folder: &Path) -> std::result::Result<PathBuf, String> {
        let stamp = RepoStamp::of(folder);
        let entry = self.repos.entry(folder.to_path_buf()).or_default();

        if let Some((known, root)) = &entry.opened
            && *known == stamp
        {
            return Ok(root.clone());
        }
        if let Some((known, at, error)) = &entry.open_failed
            && *known == stamp
            && at.elapsed() < DIRTY_TTL
        {
            return Err(error.clone());
        }

        match Repo::open(folder) {
            Ok(repo) => {
                entry.opened = Some((stamp, repo.root.clone()));
                entry.open_failed = None;
                Ok(repo.root)
            }
            Err(error) => {
                let message = error.to_string();
                // a changed topology already dropped the old answer; a
                // different folder under the same key cannot happen, because
                // the key is the folder
                entry.opened = None;
                entry.open_failed = Some((stamp, Instant::now(), message.clone()));
                Err(message)
            }
        }
    }

    /// How many gate steps the repository's template declares.
    fn gate_count(&mut self, scan_root: &Path) -> usize {
        let file = layout::workflow_file(scan_root);
        let stamp = fs::metadata(&file)
            .ok()
            .map(|meta| (meta.len(), meta.modified().ok()));
        let entry = self.repos.entry(scan_root.to_path_buf()).or_default();
        if let Some((known, count)) = entry.gates
            && known == stamp
        {
            return count;
        }
        let count = Workflow::read(&file)
            .map(|workflow| {
                workflow
                    .steps
                    .iter()
                    .filter(|step| step.kind == StepKind::Gate)
                    .count()
            })
            .unwrap_or(0);
        entry.gates = Some((stamp, count));
        count
    }

    /// The repository's flow summaries, from the cache when no flow file moved.
    ///
    /// Discovery is the engine's: a broken flow is a summary with a problem,
    /// and a refused set (for example duplicate identities) yields no
    /// fabricated flows and a repository-level problem instead.
    fn flow_summaries(&mut self, scan_root: &Path) -> (Vec<FlowView>, Option<String>) {
        let stamp = FlowStamp::of(scan_root);
        {
            let entry = self.repos.entry(scan_root.to_path_buf()).or_default();
            if let Some((known, cached)) = &entry.flows
                && *known == stamp
            {
                return (cached.flows.clone(), cached.problem.clone());
            }
        }
        let (flows, problem) = match FlowSet::discover(scan_root) {
            Ok(set) => (set.entries().iter().map(FlowView::from).collect(), None),
            Err(error) => (Vec::new(), Some(error.to_string())),
        };
        let entry = self.repos.entry(scan_root.to_path_buf()).or_default();
        entry.flows = Some((
            stamp,
            CachedFlows {
                flows: flows.clone(),
                problem: problem.clone(),
            },
        ));
        (flows, problem)
    }
}

impl Default for Scanner {
    fn default() -> Self {
        Self::new()
    }
}

/// Read every configured repository, with no memory between calls.
pub fn scan(repos: &[PathBuf]) -> Snapshot {
    Scanner::new().scan(repos)
}

/// A folder's identity for the cache: every descendant's path, size and
/// modified time, hashed in a stable order.
///
/// Reading metadata is the cheap half of a scan; parsing markdown and TOML is
/// the half this avoids. A file added, removed or written moves the
/// fingerprint, and so does a rewrite that keeps its size.
fn fingerprint(dir: &Path) -> u64 {
    let mut state = std::collections::hash_map::DefaultHasher::new();
    fingerprint_into(dir, &mut state);
    state.finish()
}

fn fingerprint_into(dir: &Path, state: &mut impl Hasher) {
    let Ok(entries) = fs::read_dir(dir) else {
        false.hash(state);
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        // Use the entry's own metadata so a directory symlink is hashed but
        // never followed: `.scratch/<issue>/loop -> .` must not recurse
        // forever on every scan.
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        path.hash(state);
        metadata.len().hash(state);
        metadata.modified().ok().hash(state);
        if metadata.is_dir() {
            fingerprint_into(&path, state);
        } else if metadata.file_type().is_symlink()
            && let Ok(target) = fs::metadata(&path)
        {
            // A symlinked file's target can change without the link moving;
            // hash its stamp without walking a symlinked directory.
            if !target.is_dir() {
                target.len().hash(state);
                target.modified().ok().hash(state);
            }
        }
    }
}

/// The metadata that decides whether a repository's default flow may have
/// changed: the whole flow set, legacy and valid named files together.
fn template_stamp(repo_root: Option<&Path>) -> FlowStamp {
    repo_root.map(FlowStamp::of).unwrap_or_default()
}

/// The identity of one scanned reading: folder metadata, template stamp,
/// repository spelling and the scan's note. Two readings with the same stamp
/// produced the same `Run` for practical purposes; the screen uses it to avoid
/// comparing whole transcripts on every refresh.
fn run_stamp(
    fingerprint: u64,
    template: &FlowStamp,
    repo_path: &Path,
    repo_root: Option<&Path>,
    note: Option<&str>,
) -> u64 {
    let mut state = std::collections::hash_map::DefaultHasher::new();
    fingerprint.hash(&mut state);
    template.hash(&mut state);
    repo_path.hash(&mut state);
    repo_root.hash(&mut state);
    note.hash(&mut state);
    state.finish()
}

/// A `.scratch/` child is an issue folder when it holds one of the protocol's
/// files or its task directory. Other scratch folders are not runs.
fn is_issue_folder(dir: &Path) -> bool {
    dir.join("run.md").is_file()
        || dir.join("spec.md").is_file()
        || dir.join("issues").is_dir()
        || dir.join("questions").is_dir()
        || dir.join("repairs").is_dir()
        || layout::pinned_workflow(dir).is_file()
}

fn scan_run(
    dir: &Path,
    repo_path: &Path,
    repo_root: Option<&Path>,
    repo_note: Option<&str>,
    scan_stamp: u64,
) -> Run {
    let dir = &canonical_dir(dir);
    let id = folder_name(dir);
    // The repository's note (not a git checkout, an unreadable `.scratch/`) is
    // context for every run; an artifact problem belongs to this folder only.
    let mut note = repo_note.map(str::to_owned);

    // spec.md: the title, the fallback status, and the prose the detail shows.
    let spec_doc = read_doc(&dir.join("spec.md"), &mut note);
    let spec = spec_doc
        .as_ref()
        .map(|doc| doc.body.clone())
        .unwrap_or_default();
    // summary.md: the result gate's own evidence. Read here so the gate card
    // names and previews the document without touching the filesystem in a
    // frame; an absent or unreadable file is simply no summary.
    let result_summary = fs::read_to_string(dir.join("summary.md")).ok();
    let title = title_of(spec_doc.as_ref(), &id);
    let spec_status = spec_doc.as_ref().and_then(|doc| doc.value("status"));

    // run.md: status, step, workflow and the log table.
    let run_doc = read_doc(&dir.join("run.md"), &mut note);
    let run_body = run_doc.as_ref().map(|doc| doc.body.as_str()).unwrap_or("");
    let status = RunState::read(
        run_doc.as_ref().and_then(|doc| doc.value("status")),
        spec_status,
    );
    let started = run_doc
        .as_ref()
        .and_then(|doc| doc.value("started"))
        .and_then(parse_stamp);
    let held_result = run_doc
        .as_ref()
        .and_then(|doc| doc.value("held_result"))
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("true"));
    let rows = table_rows(run_body);
    // An "attempt" is work the engine tried, not every log row: a `sent-back`
    // row records the edge a step took, a `waiting` row says a question was
    // asked, and a `skipped` row is a disabled step that never ran. Counting
    // those made a three-round rework read as six attempts.
    let attempts = rows.iter().filter(|row| is_attempt_row(row)).count();
    let stop_reason = run_body
        .lines()
        .find_map(|line| line.trim().strip_prefix("**Run stopped:**"))
        .map(str::trim)
        .filter(|reason| !reason.is_empty())
        .map(str::to_owned);
    // A door that is unavailable before a session exists is a wait on the
    // environment, not a person's turn and not a failure. The engine writes
    // `waiting_for: warp-agent`; an older record's stop sentence is the same
    // fact and keeps the warning visible without rewriting the record.
    let waiting_for_door = status == RunState::Waiting
        && (run_doc
            .as_ref()
            .and_then(|doc| doc.value("waiting_for"))
            .is_some_and(|value| value.trim() == "warp-agent")
            || stop_reason
                .as_deref()
                .is_some_and(|reason| reason.starts_with("waiting for the warp-agent door")));
    // `running:` names every step in flight, comma separated; a run with one
    // step in flight reads the same as it always did.
    let step = run_doc
        .as_ref()
        .and_then(|doc| doc.value("running"))
        .map(str::to_owned)
        .or_else(|| rows.last().map(|row| row.step.clone()))
        .unwrap_or_else(|| "—".to_owned());

    // workflow.toml: the graph the run screen draws. A missing or unreadable
    // copy is a note and a log-only fallback, never a failed scan.
    let mut workflow_note = None;
    let workflow_read = read_workflow(dir, repo_root, &mut workflow_note);
    let workflow_path = workflow_read.as_ref().map(|(_, path)| path.clone());
    let graph = workflow_read.map(|(workflow, _)| workflow);
    let workflow = workflow_name(run_doc.as_ref())
        .or_else(|| {
            graph
                .as_ref()
                .map(|graph| format!("{}@{}", graph.name, graph.revision))
        })
        .unwrap_or_else(|| "—".to_owned());

    // questions/: an open one outranks the status.
    let open_questions = open_questions(&dir.join("questions"), &mut note);
    let question = open_questions.first().cloned();
    let (tasks_markdown, task_rows, tasks_done) = read_tasks(dir, repo_root, &mut note);
    let tasks_total = task_rows.len();
    let task_levels = task_levels(&task_rows);
    let sessions = read_sessions(&dir.join("sessions"), &mut note);
    let repairs = read_repairs(&dir.join("repairs"), &mut note);
    let evidence = read_evidence(&dir.join("steps"), &mut note);
    let archived = crate::run_archive::is_archived(dir);
    // The budget is part of the run record (D5): the engine writes its effective
    // `max_attempts` in `run.md`, so the card reads the budget a resumed run
    // and its next repair will spend even before anything failed. An older
    // record without the field falls back to the newest repair's `of:`; with
    // neither, it stays `None`, which is what stops a card from inventing a
    // budget before one was touched.
    let recorded_budget = run_doc
        .as_ref()
        .and_then(|doc| doc.value("max_attempts"))
        .and_then(|value| value.trim().parse::<u32>().ok())
        .filter(|budget| *budget > 0);
    let attempt_budget = recorded_budget.or_else(|| {
        repairs
            .iter()
            .max_by(|left, right| left.at.cmp(&right.at))
            .and_then(|repair| repair.of.trim().parse::<u32>().ok())
            .filter(|budget| *budget > 0)
    });
    let steps = match &graph {
        Some(graph) => step_views(graph, &rows, &task_rows, &open_questions, status, &step),
        None => log_steps(&rows, &open_questions),
    };

    Run {
        key: RunKey {
            repo: repo_path.to_path_buf(),
            id,
        },
        dir: dir.to_path_buf(),
        has_run: dir.join("run.md").is_file(),
        title,
        // A door wait is not a person's turn: keep it out of the attention
        // lanes and show it as the warning it is.
        column: if waiting_for_door {
            Column::Running
        } else {
            Column::from_state(status, question.is_some())
        },
        status,
        held_result,
        waiting_for_door,
        step,
        workflow,
        attempts,
        attempt_budget,
        tasks_total,
        tasks_done,
        task_rows,
        task_levels,
        question,
        open_questions,
        rows,
        stop_reason,
        graph,
        workflow_path,
        workflow_note,
        steps,
        spec,
        result_summary,
        tasks: tasks_markdown,
        sessions,
        repairs,
        evidence,
        note,
        started,
        archived,
        // the age a row shows: `run.md`'s own write, else the folder's
        updated: modified_at(&dir.join("run.md")).or_else(|| modified_at(dir)),
        scan_stamp,
    }
}

/// A path's last write, when the filesystem reports one.
fn modified_at(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|meta| meta.modified()).ok()
}

/// Whether the repository's working tree has uncommitted changes. One cheap
/// `git status` per repository per scan; a failure simply omits the mark.
fn git_dirty(root: &Path) -> bool {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(root)
        .arg("--no-optional-locks")
        .args(["status", "--porcelain"])
        .env("GIT_OPTIONAL_LOCKS", "0");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // A GUI that spawns a console binary flashes a console per scan.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.output().is_ok_and(|output| {
        output.status.success() && !output.stdout.iter().all(|byte| byte.is_ascii_whitespace())
    })
}

/// Resolve an issue folder's path once, during the scan. The run screen and the
/// host compare this path, and neither may touch the filesystem inside a frame.
fn canonical_dir(dir: &Path) -> PathBuf {
    fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf())
}
