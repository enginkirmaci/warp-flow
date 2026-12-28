//! The headless driver. The desktop app is the product (`src/main.rs`); this
//! second binary drives the same engine from a terminal or CI, over the same
//! `core::prepare` the app's Host uses to drive a run. The engine itself lives
//! in `warp-flow-core`.
//!
//! ```text
//! warp-flow-cli new <repo> --request <text> [--title T] [--slug S] [--flow id]
//!                   [--effort tier] [--source path]... [--dry-run] [--json]
//! warp-flow-cli run <issue-dir> [--flow <id>] [--max-attempts N] [--dry-run] [--json]
//! warp-flow-cli resume <issue-dir> [--flow <id>] [--max-attempts N] [--dry-run] [--json]
//! warp-flow-cli pause <issue-dir> [--json]
//! warp-flow-cli abandon <issue-dir> [--json]
//! warp-flow-cli status <issue-dir> [--json]
//! warp-flow-cli answer <issue-dir> <question> <text>
//! warp-flow-cli doctor <issue-or-repo> [--flow <id>] [--json]
//! warp-flow-cli lint <flow-file-or-issue-or-repo> [--flow <id>] [--json]
//! warp-flow-cli gc <repo-or-issue> [--dry-run] [--clean] [--json] [--item <id>]...
//! warp-flow-cli review <issue-dir> request-changes --task N --note TEXT [--json]
//! warp-flow-cli review <issue-dir> restart --task N [--json]
//! warp-flow-cli review <issue-dir> restore --task N [--json]
//! warp-flow-cli review <issue-dir> approve-held [--json]
//! warp-flow-cli flow validate <flow-file-or-issue-or-repo> [--flow <id>] [--json]
//! warp-flow-cli flow create <repo> <toml-file> [--id <id>] [--json]
//! warp-flow-cli flow rename|duplicate <repo> <flow-id> <new-id>
//! warp-flow-cli flow export <repo> <flow-id>
//! warp-flow-cli flow import <repo> <toml-file> [--replace]
//! warp-flow-cli flow delete <repo> <flow-id> --confirm [--remove-policy] [--remove-machine]
//! ```
//!
//! `<question>` is a question number (`01`) or a harness question's file stem
//! (`ask-analyze`, `ask-code-task-01`).
//!
//! `run` exits 0 when the run is done, 1 when it waits on a question, 2 when
//! it cannot continue (blocked, paused, abandoned or a closed record), and 3
//! on any error.
//! `--flow <id>` selects a repository flow for an unpinned issue: it resolves
//! and pins the chosen graph on a real run, while `--dry-run` resolves and
//! prints it without pinning. An existing pin always wins, and a conflicting
//! selection is refused rather than switching the run.
//! `resume` is the same continuation with a required run record, so a fresh
//! folder is started by `run`, never silently by `resume`.
//!
//! `doctor` and `lint` are read-only preflights over the same core API the app
//! uses: they never start a host and never write a file. `doctor` collects every
//! reason a run would refuse to start (flow resolution and lint, branch, dirty
//! tree, `.scratch/` ignore, run lock and stale lock/cache, gate PATH hints);
//! `lint` prints a flow's collected validation and lint findings. Both exit 0
//! when there is no blocking finding, 2 when a blocking finding is reported,
//! and 3 when the command itself cannot run.
//! `flow validate` is the same collected diagnostics for a flow file, issue pin
//! or repository; `flow create` validates a TOML file and creates a flow
//! through the engine without overwriting and without creating an agent policy
//! (the output says so). Blocking diagnostics exit 2; command errors exit 3.
//!
//! `new` reuses the app's atomic creation layer (`run_create`): it validates
//! the request, sources, resolved flow and optional `--effort` shift through
//! the passive harness catalog, then writes the issue folder, `spec.md`,
//! attachments and pinned `workflow.toml`. `--dry-run` prints the target and
//! writes nothing. It exits 0 on success and 3 on any error.
//!
//! `pause` and `abandon` are headless lifecycle verbs. A real CLI `run`
//! installs Unix `SIGUSR1` (pause) and `SIGUSR2` (abandon) handlers that make
//! its control return `Pause`/`Abandon` at the next step boundary. `pause`
//! signals only a run lock whose owner line names a `warp-flow-cli` process,
//! parsing its pid; a free lock or any other owner is refused with that owner
//! named and exit 3. `abandon` signals a CLI driver (`SIGUSR2`) and waits a
//! bounded moment for `abandoned`; with no driver it records the abandon
//! through the engine by resuming with `Signal::Abandon` already pending,
//! which runs no step and spends no attempt. A closed record is refused with
//! exit 2, and a non-CLI driver is refused with exit 3 and never signalled.
//! On platforms without these signals a live driver is refused with a clear
//! message instead of being signalled.
//!
//! `review` uses the core review API (`request_changes`, `restart_from_code`,
//! `restore_last_good`, `approve_held_result`) and prints applied/refused
//! truthfully. Applied actions that leave work continue through the same
//! driver as `run`; `restore` already records Paused and starts no driver.
//! Refusals exit 2, applied/continued actions follow the run's exit codes, and
//! command/engine failures exit 3.
//!
//! `skip` and `rerun` are the recorded dispositions of ADR-0033. `skip`
//! writes `**Status:** wontfix` + `**Skipped:** <reason> · <timestamp>` on the
//! task file and a `**Record:**` note in `run.md`; `rerun` records
//! `step_windows: <step>@<row index>` and un-completes the target and its
//! downstream closure. Both print applied/refused truthfully, drive the
//! continuation when applied, and exit 0 applied, 2 refused, 3 command/engine
//! error.
//!
//! `--json` is supported by `new`, `status`, `run`, `resume`, `pause`,
//! `abandon`, `review`, `skip`, `rerun`, `doctor`, `lint`, `flow validate`,
//! `flow create` and `gc`: one stable JSON object on stdout, no secrets, human
//! text by default.
//! `run --json` prints the final status/attempt/stop object instead of prose.
//!
//! Read-only paths and local creation never start a host: `new`/`new --dry-run`,
//! `status`, `doctor`, `lint`, `gc`, `flow validate`, `flow create`, `flow
//! export` and `review restore` never call `ensure_started`. A real `run`,
//! `resume` or a review continuation uses the same run-dispatch autostart as
//! the app, lazily when a harness step is actually dispatched. An undriven
//! `abandon` reaches the shared lazy factory but never builds it: the engine
//! reads `Signal::Abandon` before dispatching any step, so it starts no host.
//!
//! There is no argument-parsing crate: the surface is a handful of commands
//! and flags, and the parser below rejects unknown flags instead of guessing.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use warp_flow::run_create::{self, RunEffort, RunNaming, Source};
use warp_flow::store;
use warp_flow_core::artifact::Document;
use warp_flow_core::control::{Control, SharedControl, Signal};
use warp_flow_core::doctor::{self, DoctorReport};
use warp_flow_core::door::DoorHarnessFactory;
use warp_flow_core::flows::{self, DeleteFlowOptions, FlowRef, FlowSet};
use warp_flow_core::gc;
use warp_flow_core::graph::{Diagnostic, Severity, StepKind, Workflow};
use warp_flow_core::layout;
use warp_flow_core::prepare::{Prepared, prepare, prepare_with_flow};
use warp_flow_core::review;
use warp_flow_core::run::{
    DEFAULT_MAX_ATTEMPTS, LogSink, ResumeReason, RunStatus, closed_record_refusal, is_closed_record,
};
use warp_flow_core::worktree::Repo;

/// The run finished every step.
const EXIT_DONE: u8 = 0;
/// The run is paused on a question.
const EXIT_WAITING: u8 = 1;
/// The run cannot continue.
const EXIT_BLOCKED: u8 = 2;
/// The command itself failed.
const EXIT_ERROR: u8 = 3;

/// The one usage block every argument error points at.
const USAGE: &str = "usage:\n  \
    warp-flow-cli new <repo> --request <text> [--title T] [--slug S] [--flow id] [--effort tier] [--source path]... [--dry-run] [--json]\n  \
    warp-flow-cli run <issue-dir> [--flow <id>] [--max-attempts N] [--dry-run] [--json]\n  \
    warp-flow-cli resume <issue-dir> [--flow <id>] [--max-attempts N] [--dry-run] [--json]\n  \
    warp-flow-cli pause <issue-dir> [--json]   (signals a running warp-flow-cli driver only)\n  \
    warp-flow-cli abandon <issue-dir> [--json]   (signals a CLI driver, else records abandoned)\n  \
    warp-flow-cli status <issue-dir> [--json]\n  \
    warp-flow-cli review <issue-dir> request-changes --task N --note TEXT [--json]\n  \
    warp-flow-cli review <issue-dir> restart --task N [--json]\n  \
    warp-flow-cli review <issue-dir> restore --task N [--json]\n  \
    warp-flow-cli review <issue-dir> approve-held [--json]\n  \
    warp-flow-cli skip <issue-dir> <task> --reason TEXT [--json]\n  \
    warp-flow-cli rerun <issue-dir> <step> [--json]\n  \
    warp-flow-cli answer <issue-dir> <question> <text>   (`question` is NN or ask-<step>[-task-NN])\n  \
    warp-flow-cli doctor <issue-or-repo> [--flow <id>] [--json]   (read-only preflight; no host is started)\n  \
    warp-flow-cli lint <flow-file-or-issue-or-repo> [--flow <id>] [--json]   (collected flow diagnostics)\n  \
    warp-flow-cli gc <repo-or-issue> [--dry-run] [--clean] [--json] [--item <id>]...   (debris list; dry run by default)\n  \
    warp-flow-cli flow validate <flow-file-or-issue-or-repo> [--flow <id>] [--json]\n  \
    warp-flow-cli flow create <repo> <toml-file> [--id <id>] [--json]\n  \
    warp-flow-cli flow rename <repo> <flow-id> <new-id>\n  \
    warp-flow-cli flow duplicate <repo> <flow-id> <new-id>\n  \
    warp-flow-cli flow export <repo> <flow-id>\n  \
    warp-flow-cli flow import <repo> <toml-file> [--replace]\n  \
    warp-flow-cli flow delete <repo> <flow-id> --confirm [--remove-policy] [--remove-machine]";

/// The control seam for a CLI-driven run.
///
/// `pause` and `abandon` are typed requests, never files: a separate CLI
/// process sends `SIGUSR1` or `SIGUSR2` to the driver named by the run lock,
/// the handler records one atomic value, and the engine reads it at its next
/// step boundary. On platforms without these signals, nothing is installed
/// and [`CliControl`] never interrupts; `pause`/`abandon` refuse to signal a
/// live driver there and say so.
struct CliControl;

impl Control for CliControl {
    fn check(&mut self) -> Signal {
        #[cfg(unix)]
        {
            signals::take()
        }
        #[cfg(not(unix))]
        {
            Signal::Continue
        }
    }
}

/// Install the driver's pause/abandon signal handlers on Unix.
fn install_signals() -> Result<(), String> {
    #[cfg(unix)]
    {
        signals::install()
    }
    #[cfg(not(unix))]
    {
        Ok(())
    }
}

/// The CLI's Unix signal plumbing: one atomic cell written by the handlers and
/// read at the engine's step boundary.
#[cfg(unix)]
mod signals {
    use std::sync::atomic::{AtomicU8, Ordering};

    use warp_flow_core::control::Signal;

    /// No request is pending.
    const NONE: u8 = 0;
    /// `SIGUSR1` asked for a pause.
    const PAUSE: u8 = 1;
    /// `SIGUSR2` asked for an abandon.
    const ABANDON: u8 = 2;

    /// The latest request. The handler only stores here: no allocation, lock
    /// or I/O happens in signal context, so the engine can read the value at
    /// the next safe boundary.
    static PENDING: AtomicU8 = AtomicU8::new(NONE);

    extern "C" fn on_pause(_signal: libc::c_int) {
        PENDING.store(PAUSE, Ordering::SeqCst);
    }

    extern "C" fn on_abandon(_signal: libc::c_int) {
        PENDING.store(ABANDON, Ordering::SeqCst);
    }

    /// Install handlers for `SIGUSR1` (pause) and `SIGUSR2` (abandon), clear
    /// any stale request and report an installation failure instead of
    /// silently running with default signal actions.
    pub fn install() -> Result<(), String> {
        PENDING.store(NONE, Ordering::SeqCst);
        let pause = on_pause as *const () as libc::sighandler_t;
        let abandon = on_abandon as *const () as libc::sighandler_t;
        let previous_pause = unsafe { libc::signal(libc::SIGUSR1, pause) };
        let previous_abandon = unsafe { libc::signal(libc::SIGUSR2, abandon) };
        if previous_pause == libc::SIG_ERR || previous_abandon == libc::SIG_ERR {
            return Err(format!(
                "could not install pause/abandon signal handlers: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }

    /// Take the pending request, clearing it: one signal stops one boundary.
    pub fn take() -> Signal {
        match PENDING.swap(NONE, Ordering::SeqCst) {
            PAUSE => Signal::Pause,
            ABANDON => Signal::Abandon,
            _ => Signal::Continue,
        }
    }
}

/// Print one JSON value on its own line of stdout.
fn print_json(value: &serde_json::Value) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    println!("{text}");
    Ok(())
}

/// One diagnostic as the stable JSON object the machine surfaces share.
fn diagnostic_json(finding: &Diagnostic) -> serde_json::Value {
    serde_json::json!({
        "severity": finding.severity.label(),
        "code": finding.code,
        "subject": finding.subject,
        "message": finding.message,
        "fix": finding.fix,
    })
}

/// A collected diagnostic list as JSON values.
fn diagnostics_json(diagnostics: &[Diagnostic]) -> Vec<serde_json::Value> {
    diagnostics.iter().map(diagnostic_json).collect()
}

/// The rows of `run.md`'s log table as stable objects (header and separator
/// excluded), keeping the exact cell strings the record wrote.
fn row_objects(body: &str) -> Vec<serde_json::Value> {
    table_rows(body)
        .into_iter()
        .filter_map(|row| {
            let cells: Vec<&str> = row.trim_matches('|').split('|').map(str::trim).collect();
            (cells.len() == 5).then(|| {
                serde_json::json!({
                    "step": cells[0],
                    "task": cells[1],
                    "attempt": cells[2],
                    "outcome": cells[3],
                    "at": cells[4],
                })
            })
        })
        .collect()
}

/// The durable **Run stopped:** note in `run.md`'s body, when the engine wrote
/// one (the note is already redacted by the writer).
fn stop_reason(body: &str) -> Option<String> {
    body.lines()
        .filter_map(|line| line.trim().strip_prefix("**Run stopped:** "))
        .map(str::trim)
        .rfind(|note| !note.is_empty())
        .map(str::to_owned)
}

/// One `run.md` record as a stable JSON object shared by `status`, `run` and
/// `review`.
fn record_json(issue: &Path, document: &Document) -> serde_json::Value {
    let front: serde_json::Map<String, serde_json::Value> = document
        .front
        .iter()
        .map(|(key, value)| (key.to_owned(), serde_json::Value::String(value.to_owned())))
        .collect();
    let canonical = issue.canonicalize().unwrap_or_else(|_| issue.to_path_buf());
    let number = |key: &str| {
        document
            .front
            .get(key)
            .and_then(|value| value.trim().parse::<u32>().ok())
    };
    serde_json::json!({
        "issue": canonical.display().to_string(),
        "run_file": issue.join("run.md").display().to_string(),
        "status": document.front.get("status").map(str::to_owned),
        "flow": document.front.get("workflow").map(str::to_owned),
        "revision": number("revision"),
        "max_attempts": number("max_attempts"),
        "stop_reason": stop_reason(&document.body),
        "attempts": row_objects(&document.body),
        "front": front,
    })
}

/// The record's status word, when `run.md` exists and parses.
fn record_status(issue: &Path) -> Option<String> {
    Document::read(issue.join("run.md"))
        .ok()
        .and_then(|document| document.front.get("status").map(str::to_owned))
}

/// The human meaning of a final engine status for `run --json`'s
/// `exit_reason`.
fn exit_reason(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Done => "every step finished",
        RunStatus::Waiting => "waiting on a question",
        RunStatus::Paused => "paused at a step boundary",
        RunStatus::Abandoned => "abandoned at a step boundary",
        RunStatus::Blocked => "blocked; a step could not continue",
        RunStatus::Running => "the engine returned while the run was still running",
    }
}

/// The final `run --json` object: the engine status plus the record's attempts
/// and stop note when the record is readable.
fn run_result_json(issue: &Path, status: RunStatus) -> serde_json::Value {
    let mut value = match Document::read(issue.join("run.md")) {
        Ok(document) => record_json(issue, &document),
        Err(_) => serde_json::json!({
            "issue": issue.display().to_string(),
            "run_file": issue.join("run.md").display().to_string(),
            "stop_reason": null,
            "attempts": [],
            "front": {},
        }),
    };
    if let Some(object) = value.as_object_mut() {
        object.insert(
            "status".to_owned(),
            serde_json::Value::String(status.as_str().to_owned()),
        );
        object.insert(
            "exit_code".to_owned(),
            serde_json::Value::from(exit_code(status)),
        );
        object.insert(
            "exit_reason".to_owned(),
            serde_json::Value::String(exit_reason(status).to_owned()),
        );
    }
    value
}

fn main() -> ExitCode {
    // Paths on Unix need not be UTF-8; lossy conversion keeps an odd path from
    // panicking the CLI (the command then fails to find it and exits 3).
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    match dispatch(&args) {
        Ok(code) => ExitCode::from(code),
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::from(EXIT_ERROR)
        }
    }
}

/// Route one command line to its command.
fn dispatch(args: &[String]) -> Result<u8, String> {
    let Some((command, rest)) = args.split_first() else {
        return Err(format!("no command\n{USAGE}"));
    };
    match command.as_str() {
        "new" => command_new(rest),
        "run" => command_run(rest),
        "resume" => command_resume(rest),
        "pause" => command_pause(rest),
        "abandon" => command_abandon(rest),
        "status" => command_status(rest),
        "review" => command_review(rest),
        "skip" => command_skip(rest),
        "rerun" => command_rerun(rest),
        "answer" => command_answer(rest),
        "doctor" => command_doctor(rest),
        "lint" => command_lint(rest),
        "gc" => command_gc(rest),
        "flow" => command_flow(rest),
        "help" | "--help" | "-h" => {
            println!("{USAGE}");
            Ok(EXIT_DONE)
        }
        other => Err(format!("unknown command `{other}`\n{USAGE}")),
    }
}

/// The flags and positional repository `new` accepts.
#[derive(Debug)]
struct NewArgs {
    repo: PathBuf,
    request: String,
    title: Option<String>,
    slug: Option<String>,
    flow: Option<String>,
    effort: Option<String>,
    sources: Vec<PathBuf>,
    dry_run: bool,
    json: bool,
}

/// Parse `new <repo> --request <text> [--title T] [--slug S] [--flow id]
/// [--effort tier] [--source path]... [--dry-run] [--json]`.
fn parse_new_args(args: &[String]) -> Result<NewArgs, String> {
    let mut repo: Option<PathBuf> = None;
    let mut request: Option<String> = None;
    let mut title: Option<String> = None;
    let mut slug: Option<String> = None;
    let mut flow: Option<String> = None;
    let mut effort: Option<String> = None;
    let mut sources: Vec<PathBuf> = Vec::new();
    let mut dry_run = false;
    let mut json = false;
    let mut arguments = args.iter();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--request" => request = Some(flag_value(&mut arguments, "--request")?),
            "--title" => title = Some(flag_value(&mut arguments, "--title")?),
            "--slug" => slug = Some(flag_value(&mut arguments, "--slug")?),
            "--flow" => {
                let selected = flag_value(&mut arguments, "--flow")?;
                if selected.trim().is_empty() {
                    return Err(format!("--flow needs a flow id\n{USAGE}"));
                }
                flow = Some(selected);
            }
            "--effort" => {
                let tier = flag_value(&mut arguments, "--effort")?;
                if tier.trim().is_empty() {
                    return Err(format!("--effort needs a tier\n{USAGE}"));
                }
                effort = Some(tier);
            }
            "--source" => {
                let path = flag_value(&mut arguments, "--source")?;
                if path.trim().is_empty() {
                    return Err(format!("--source needs a file path\n{USAGE}"));
                }
                sources.push(PathBuf::from(path));
            }
            "--dry-run" => dry_run = true,
            "--json" => json = true,
            flag if flag.starts_with('-') && flag.len() > 1 => {
                return Err(format!("unknown option `{flag}`\n{USAGE}"));
            }
            value if repo.is_none() => repo = Some(PathBuf::from(value)),
            value => return Err(format!("unexpected argument `{value}`\n{USAGE}")),
        }
    }
    let repo = repo.ok_or_else(|| format!("new needs a repository\n{USAGE}"))?;
    let request = match request {
        Some(request) => request,
        None if sources.is_empty() => {
            return Err(format!(
                "new needs --request <text> (or at least one --source <path>)\n{USAGE}"
            ));
        }
        None => String::new(),
    };
    Ok(NewArgs {
        repo,
        request,
        title,
        slug,
        flow,
        effort,
        sources,
        dry_run,
        json,
    })
}

/// The value following a flag that requires one.
fn flag_value(arguments: &mut std::slice::Iter<'_, String>, flag: &str) -> Result<String, String> {
    arguments
        .next()
        .cloned()
        .ok_or_else(|| format!("{flag} needs a value\n{USAGE}"))
}

/// What `new` determined (and, when not a dry run, wrote).
#[derive(Debug)]
struct NewRunResult {
    repo_root: PathBuf,
    id: String,
    dir: PathBuf,
    title: String,
    flow: String,
    dry_run: bool,
}

/// `warp-flow-cli new ...`: create an issue folder through the app's atomic
/// creation layer, or print the target a dry run would write.
fn command_new(args: &[String]) -> Result<u8, String> {
    let parsed = parse_new_args(args)?;
    let result = new_run(&parsed)?;
    if parsed.json {
        print_json(&serde_json::json!({
            "dry_run": result.dry_run,
            "repo": result.repo_root.display().to_string(),
            "id": result.id,
            "dir": result.dir.display().to_string(),
            "title": result.title,
            "flow": result.flow,
        }))?;
    } else if result.dry_run {
        println!("would create {}", result.dir.display());
    } else {
        println!("{}", result.dir.display());
    }
    Ok(EXIT_DONE)
}

/// Read the harness catalog passively for `new --effort`; this never starts a
/// host, and a missing door is a clear error rather than a silent fallback.
fn load_effort_catalog() -> Result<Vec<store::CatalogEntry>, String> {
    match warp_flow_core::door::read_catalog() {
        Ok(catalog) => Ok(catalog_entries(catalog)),
        Err(error) => {
            // Mirror the New run page: a cached catalog from the last live
            // read is used when the door cannot be reached now. This is a
            // passive settings read, never a host start.
            let cached = store::Settings::load().catalog;
            if cached.is_empty() {
                Err(format!(
                    "cannot read the harness catalog for --effort: {error}"
                ))
            } else {
                Ok(cached)
            }
        }
    }
}

/// The door's live catalog in the app's cached-catalog shape.
fn catalog_entries(catalog: Vec<warp_flow_core::door::CatalogHarness>) -> Vec<store::CatalogEntry> {
    catalog
        .into_iter()
        .map(|harness| store::CatalogEntry {
            id: harness.id,
            label: harness.label,
            models: harness
                .models
                .into_iter()
                .map(|model| store::CatalogModelEntry {
                    key: model.key,
                    variants: model.variants,
                })
                .collect(),
            agents: harness
                .agents
                .into_iter()
                .map(|agent| store::CatalogAgentEntry {
                    name: agent.name,
                    mode: agent.mode,
                    hidden: agent.hidden,
                })
                .collect(),
        })
        .collect()
}

/// The body of `new`: validate the request, sources, resolved flow and
/// optional effort shift, then let `run_create` write the folder atomically
/// (or stop after reporting the same target for `--dry-run`).
fn new_run(args: &NewArgs) -> Result<NewRunResult, String> {
    let request = args.request.trim();
    let mut sources = Vec::new();
    for path in &args.sources {
        let source = Source::local(path)?;
        run_create::add_source(&mut sources, source);
    }
    if !run_create::ready(request, &sources) {
        return Err("Describe what the run should do.".to_owned());
    }
    if !args.repo.is_dir() {
        return Err(format!(
            "{} is not a folder any more.",
            store::display_path(&args.repo)
        ));
    }
    let repo_root = Repo::open(&args.repo)
        .map_err(|_| {
            format!(
                "{} is not a git repository, so a run there has no branch to merge.",
                store::display_path(&args.repo)
            )
        })?
        .root;
    let set = FlowSet::discover(&repo_root).map_err(|error| error.to_string())?;
    if set.is_empty() {
        return Err(format!(
            "the repository has no flows in {}; add one first with `warp-flow-cli flow create {} <toml-file>`",
            layout::dir(&repo_root).display(),
            args.repo.display()
        ));
    }
    let resolved = set
        .resolve(args.flow.as_deref())
        .map_err(|error| error.to_string())?;
    let flow_id = resolved.id.clone();

    let catalog = match args.effort.as_deref() {
        Some(tier) => {
            let catalog = load_effort_catalog()?;
            let plan = warp_flow::run_effort::plan(&resolved.workflow, &catalog, Some(tier))
                .map_err(|error| {
                    format!("--effort `{tier}` cannot be applied to flow `{flow_id}`: {error}")
                })?;
            if !plan.ladder.iter().any(|seen| seen == tier) {
                return Err(format!(
                    "--effort `{tier}` is not a tier of flow `{flow_id}`; choose one of: {}",
                    plan.ladder.join(", ")
                ));
            }
            catalog
        }
        None => Vec::new(),
    };

    let scratch = repo_root.join(".scratch");
    let naming = RunNaming {
        title: args.title.as_deref(),
        slug: args.slug.as_deref(),
    };
    let identity = run_create::resolve_identity(&scratch, request, &sources, naming);
    if args.dry_run {
        // Validate that every source can be copied without writing anything.
        let mut taken: Vec<String> = Vec::new();
        for source in &sources {
            let attachment = source.read(&taken)?;
            taken.push(attachment.name);
        }
        return Ok(NewRunResult {
            repo_root: repo_root.clone(),
            dir: scratch.join(&identity.slug),
            id: identity.slug,
            title: identity.title,
            flow: flow_id,
            dry_run: true,
        });
    }

    let key = run_create::create_issue_with_naming(
        &args.repo,
        request,
        &[],
        &sources,
        Some(&flow_id),
        RunEffort {
            tier: args.effort.as_deref(),
            catalog: &catalog,
        },
        naming,
    )?;
    Ok(NewRunResult {
        dir: repo_root.join(".scratch").join(&key.id),
        repo_root,
        id: key.id,
        title: identity.title,
        flow: flow_id,
        dry_run: false,
    })
}

/// One typed review verb the CLI can dispatch. Skip and rerun are the
/// recorded dispositions of ADR-0033 and have their own top-level verbs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReviewVerb {
    RequestChanges,
    Restart,
    Restore,
    ApproveHeld,
}

impl ReviewVerb {
    fn name(self) -> &'static str {
        match self {
            Self::RequestChanges => "request-changes",
            Self::Restart => "restart",
            Self::Restore => "restore",
            Self::ApproveHeld => "approve-held",
        }
    }

    fn needs_task(self) -> bool {
        !matches!(self, Self::ApproveHeld)
    }
}

/// The parsed arguments of `review <issue> <verb> [args] [--json]`.
#[derive(Debug)]
struct ReviewArgs {
    issue: PathBuf,
    verb: ReviewVerb,
    task: Option<u32>,
    note: Option<String>,
    json: bool,
}

/// Parse `review <issue> <verb> [--task N] [--note TEXT] [--json]` and check
/// the per-verb arguments before doing anything.
fn parse_review_args(args: &[String]) -> Result<ReviewArgs, String> {
    let mut issue: Option<PathBuf> = None;
    let mut verb: Option<String> = None;
    let mut task: Option<u32> = None;
    let mut note: Option<String> = None;
    let mut json = false;
    let mut arguments = args.iter();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--json" => json = true,
            "--task" => {
                let Some(value) = arguments.next() else {
                    return Err(format!("--task needs a task number\n{USAGE}"));
                };
                let number: u32 = value
                    .parse()
                    .map_err(|_| format!("`{value}` is not a task number\n{USAGE}"))?;
                if number == 0 {
                    return Err(format!("task numbers start at 1\n{USAGE}"));
                }
                if task.replace(number).is_some() {
                    return Err(format!("--task given twice\n{USAGE}"));
                }
            }
            "--note" => {
                let Some(value) = arguments.next() else {
                    return Err(format!("--note needs text\n{USAGE}"));
                };
                if note.replace(value.clone()).is_some() {
                    return Err(format!("--note given twice\n{USAGE}"));
                }
            }
            flag if flag.starts_with('-') && flag.len() > 1 => {
                return Err(format!("unknown option `{flag}`\n{USAGE}"));
            }
            value if issue.is_none() => issue = Some(PathBuf::from(value)),
            value if verb.is_none() => verb = Some(value.to_owned()),
            value => return Err(format!("unexpected argument `{value}`\n{USAGE}")),
        }
    }
    let issue = issue.ok_or_else(|| format!("review needs an issue directory\n{USAGE}"))?;
    let verb = verb.ok_or_else(|| format!("review needs a verb\n{USAGE}"))?;
    let verb = match verb.as_str() {
        "request-changes" => ReviewVerb::RequestChanges,
        "restart" => ReviewVerb::Restart,
        "restore" => ReviewVerb::Restore,
        "approve-held" => ReviewVerb::ApproveHeld,
        other => {
            return Err(format!(
                "unknown review verb `{other}`; expected request-changes, restart, restore or \
                 approve-held\n{USAGE}"
            ));
        }
    };
    if verb.needs_task() && task.is_none() {
        return Err(format!("review {} needs --task N\n{USAGE}", verb.name()));
    }
    if !verb.needs_task() && task.is_some() {
        return Err(format!(
            "review {} is run-scoped and takes no --task\n{USAGE}",
            verb.name()
        ));
    }
    match verb {
        ReviewVerb::RequestChanges => {
            let Some(text) = note.as_deref().map(str::trim) else {
                return Err(format!("review request-changes needs --note TEXT\n{USAGE}"));
            };
            if text.is_empty() {
                return Err(format!(
                    "review request-changes needs a non-empty --note\n{USAGE}"
                ));
            }
        }
        ReviewVerb::Restart | ReviewVerb::Restore => {
            if note.is_some() {
                return Err(format!(
                    "--note applies only to review request-changes\n{USAGE}"
                ));
            }
        }
        ReviewVerb::ApproveHeld => {
            if note.is_some() {
                return Err(format!(
                    "--note applies only to review request-changes\n{USAGE}"
                ));
            }
        }
    }
    Ok(ReviewArgs {
        issue,
        verb,
        task,
        note,
        json,
    })
}

/// One review action's engine result, ready to print.
enum ReviewOutcome {
    Applied {
        result: serde_json::Value,
        human: String,
        continue_run: bool,
        outcome: &'static str,
    },
    Refused {
        reason: String,
    },
}

/// `warp-flow-cli review <issue> <verb> [args] [--json]`: apply a typed core
/// review action, report applied/refused truthfully, and drive only when the
/// action leaves work to continue (Restore last good already records Paused
/// and starts no driver).
fn command_review(args: &[String]) -> Result<u8, String> {
    let parsed = parse_review_args(args)?;
    let issue = &parsed.issue;
    let task = parsed.task;
    let verb = parsed.verb;
    if !issue.is_dir() {
        return Err(format!("no issue folder at {}\n{USAGE}", issue.display()));
    }
    // The core review action takes the run lock itself for the moment it
    // applies; installing the handlers here keeps a CLI peer's pause/abandon
    // signal from hitting a default action, and a continuation reads the
    // pending request at its next boundary.
    install_signals()?;
    let outcome = match verb {
        ReviewVerb::RequestChanges => {
            let note = parsed
                .note
                .as_deref()
                .expect("the parser requires a note for request-changes");
            match review::request_changes(issue, task.expect("task required"), note)
                .map_err(|error| error.to_string())?
            {
                review::RequestChangesOutcome::Applied(applied) => ReviewOutcome::Applied {
                    result: serde_json::json!({
                        "task": applied.task,
                        "review_step": applied.review_step,
                        "target": applied.target,
                        "round": applied.round,
                        "budget": applied.budget,
                        "finding": applied.finding.display().to_string(),
                    }),
                    human: format!(
                        "sent task {:02} back to `{}` (review step `{}`, round {} of {}); finding {}",
                        applied.task,
                        applied.target,
                        applied.review_step,
                        applied.round,
                        applied.budget,
                        applied.finding.display()
                    ),
                    continue_run: true,
                    outcome: "continue",
                },
                review::RequestChangesOutcome::Refused { reason } => {
                    ReviewOutcome::Refused { reason }
                }
            }
        }
        ReviewVerb::Restart => {
            match review::restart_from_code(issue, task.expect("task required"))
                .map_err(|error| error.to_string())?
            {
                review::RestartFromCodeOutcome::Applied(applied) => ReviewOutcome::Applied {
                    result: serde_json::json!({
                        "task": applied.task,
                        "code_step": applied.code_step,
                        "reopened": applied.reopened,
                        "attempt_window": applied.attempt_window,
                        "record": applied.record,
                    }),
                    human: format!(
                        "restarted task {:02} from `{}` (reopened {}; window starts at row {})",
                        applied.task,
                        applied.code_step,
                        applied.reopened.join(", "),
                        applied.attempt_window
                    ),
                    continue_run: true,
                    outcome: "continue",
                },
                review::RestartFromCodeOutcome::Refused { reason } => {
                    ReviewOutcome::Refused { reason }
                }
            }
        }
        ReviewVerb::Restore => {
            match review::restore_last_good(issue, task.expect("task required"))
                .map_err(|error| error.to_string())?
            {
                review::RestoreLastGoodOutcome::Applied(applied) => ReviewOutcome::Applied {
                    result: serde_json::json!({
                        "task": applied.task,
                        "branch": applied.branch,
                        "base": applied.base,
                        "code_step": applied.code_step,
                        "reopened": applied.reopened,
                        "attempt_window": applied.attempt_window,
                        "record": applied.record,
                        "removed_worktree": applied
                            .removed_worktree
                            .as_ref()
                            .map(|path| path.display().to_string()),
                    }),
                    human: format!(
                        "restored task {:02}: branch `{}` reset to {} and the run is paused at `{}`",
                        applied.task, applied.branch, applied.base, applied.code_step
                    ),
                    continue_run: false,
                    outcome: "paused",
                },
                review::RestoreLastGoodOutcome::Refused { reason } => {
                    ReviewOutcome::Refused { reason }
                }
            }
        }
        ReviewVerb::ApproveHeld => {
            match review::approve_held_result(issue).map_err(|error| error.to_string())? {
                review::ApproveHeldResultOutcome::Applied(applied) => ReviewOutcome::Applied {
                    result: serde_json::json!({
                        "gate": applied.gate,
                        "record": applied.record,
                    }),
                    human: format!(
                        "approved the held result for gate `{}`; driving the continuation",
                        applied.gate
                    ),
                    continue_run: true,
                    outcome: "continue",
                },
                review::ApproveHeldResultOutcome::Refused { reason } => {
                    ReviewOutcome::Refused { reason }
                }
            }
        }
    };
    let (result, human, continue_run, outcome) = match outcome {
        ReviewOutcome::Applied {
            result,
            human,
            continue_run,
            outcome,
        } => (result, human, continue_run, outcome),
        ReviewOutcome::Refused { reason } => {
            if parsed.json {
                print_json(&serde_json::json!({
                    "verb": verb.name(),
                    "task": task,
                    "applied": false,
                    "outcome": "refused",
                    "reason": reason,
                }))?;
            } else {
                eprintln!("refused: {reason}");
            }
            return Ok(EXIT_BLOCKED);
        }
    };

    if parsed.json {
        // Print nothing until the continuation (if any) returns so stdout is
        // one complete JSON object.
        if continue_run {
            match drive_review_continuation(issue) {
                Ok((prepared_issue, status)) => {
                    let mut value = run_result_json(&prepared_issue, status);
                    if let Some(object) = value.as_object_mut() {
                        object.insert(
                            "verb".to_owned(),
                            serde_json::Value::String(verb.name().to_owned()),
                        );
                        object.insert(
                            "task".to_owned(),
                            task.map_or(serde_json::Value::Null, serde_json::Value::from),
                        );
                        object.insert("applied".to_owned(), serde_json::Value::from(true));
                        object.insert(
                            "outcome".to_owned(),
                            serde_json::Value::String(outcome.to_owned()),
                        );
                        object.insert("result".to_owned(), result);
                    }
                    print_json(&value)?;
                    Ok(exit_code(status))
                }
                Err(error) => {
                    print_json(&serde_json::json!({
                        "verb": verb.name(),
                        "task": task,
                        "applied": true,
                        "outcome": outcome,
                        "result": result,
                        "status": null,
                        "error": error,
                    }))?;
                    Ok(EXIT_ERROR)
                }
            }
        } else {
            let status = record_status(issue);
            let mut value = serde_json::json!({
                "verb": verb.name(),
                "task": task,
                "applied": true,
                "outcome": outcome,
                "result": result,
                "status": status,
                "exit_code": EXIT_DONE,
            });
            if let Ok(document) = Document::read(issue.join("run.md"))
                && let Some(object) = value.as_object_mut()
            {
                object.insert("run".to_owned(), record_json(issue, &document));
            }
            print_json(&value)?;
            Ok(EXIT_DONE)
        }
    } else {
        println!("{human}");
        if continue_run {
            let (_, status) = drive_review_continuation(issue)?;
            println!("status: {status}");
            Ok(exit_code(status))
        } else {
            println!(
                "status: {}",
                record_status(issue).unwrap_or_else(|| "paused".to_owned())
            );
            Ok(EXIT_DONE)
        }
    }
}

/// The parsed arguments of `skip <issue> <task> --reason TEXT [--json]`.
#[derive(Debug)]
struct SkipArgs {
    issue: PathBuf,
    task: u32,
    reason: String,
    json: bool,
}

/// Parse `skip <issue> <task> --reason TEXT [--json]`.
fn parse_skip_args(args: &[String]) -> Result<SkipArgs, String> {
    let mut issue: Option<PathBuf> = None;
    let mut task: Option<u32> = None;
    let mut reason: Option<String> = None;
    let mut json = false;
    let mut arguments = args.iter();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--reason" => {
                let value = flag_value(&mut arguments, "--reason")?;
                if reason.replace(value).is_some() {
                    return Err(format!("--reason given twice\n{USAGE}"));
                }
            }
            "--json" => json = true,
            flag if flag.starts_with('-') && flag.len() > 1 => {
                return Err(format!("unknown option `{flag}`\n{USAGE}"));
            }
            value if issue.is_none() => issue = Some(PathBuf::from(value)),
            value if task.is_none() => {
                let number: u32 = value
                    .parse()
                    .map_err(|_| format!("`{value}` is not a task number\n{USAGE}"))?;
                if number == 0 {
                    return Err(format!("task numbers start at 1\n{USAGE}"));
                }
                task = Some(number);
            }
            value => return Err(format!("unexpected argument `{value}`\n{USAGE}")),
        }
    }
    let issue = issue.ok_or_else(|| format!("skip needs an issue directory\n{USAGE}"))?;
    let task = task.ok_or_else(|| format!("skip needs a task number\n{USAGE}"))?;
    let reason = reason.ok_or_else(|| format!("skip needs --reason TEXT\n{USAGE}"))?;
    Ok(SkipArgs {
        issue,
        task,
        reason,
        json,
    })
}

/// Parse `rerun <issue> <step> [--json]`.
fn parse_rerun_args(args: &[String]) -> Result<(PathBuf, String, bool), String> {
    let mut issue: Option<PathBuf> = None;
    let mut step: Option<String> = None;
    let mut json = false;
    for argument in args {
        match argument.as_str() {
            "--json" => json = true,
            flag if flag.starts_with('-') && flag.len() > 1 => {
                return Err(format!("unknown option `{flag}`\n{USAGE}"));
            }
            value if issue.is_none() => issue = Some(PathBuf::from(value)),
            value if step.is_none() => {
                if value.trim().is_empty() {
                    return Err(format!("rerun needs a step id\n{USAGE}"));
                }
                step = Some(value.to_owned());
            }
            value => return Err(format!("unexpected argument `{value}`\n{USAGE}")),
        }
    }
    let issue = issue.ok_or_else(|| format!("rerun needs an issue directory\n{USAGE}"))?;
    let step = step.ok_or_else(|| format!("rerun needs a step id\n{USAGE}"))?;
    Ok((issue, step, json))
}

/// Print a refused skip/rerun and return the refusal exit code.
fn refuse_action(
    json: bool,
    verb: &str,
    key: &str,
    key_value: serde_json::Value,
    reason: String,
) -> Result<u8, String> {
    if json {
        let mut object = serde_json::Map::new();
        object.insert(
            "verb".to_owned(),
            serde_json::Value::String(verb.to_owned()),
        );
        object.insert(key.to_owned(), key_value);
        object.insert("applied".to_owned(), serde_json::Value::from(false));
        object.insert(
            "outcome".to_owned(),
            serde_json::Value::String("refused".to_owned()),
        );
        object.insert("reason".to_owned(), serde_json::Value::String(reason));
        object.insert(
            "exit_code".to_owned(),
            serde_json::Value::from(EXIT_BLOCKED),
        );
        print_json(&serde_json::Value::Object(object))?;
    } else {
        eprintln!("refused: {reason}");
    }
    Ok(EXIT_BLOCKED)
}

/// Print an applied disposition whose continuation failed.
fn failed_continuation(
    json: bool,
    verb: &str,
    key: &str,
    key_value: serde_json::Value,
    result: serde_json::Value,
    human: &str,
    error: String,
) -> Result<u8, String> {
    if json {
        let mut object = serde_json::Map::new();
        object.insert(
            "verb".to_owned(),
            serde_json::Value::String(verb.to_owned()),
        );
        object.insert(key.to_owned(), key_value);
        object.insert("applied".to_owned(), serde_json::Value::from(true));
        object.insert(
            "outcome".to_owned(),
            serde_json::Value::String("continue".to_owned()),
        );
        object.insert("result".to_owned(), result);
        object.insert("status".to_owned(), serde_json::Value::Null);
        object.insert("error".to_owned(), serde_json::Value::String(error));
        object.insert("exit_code".to_owned(), serde_json::Value::from(EXIT_ERROR));
        print_json(&serde_json::Value::Object(object))?;
    } else {
        println!("{human}");
        eprintln!("error: {error}");
    }
    Ok(EXIT_ERROR)
}

/// `warp-flow-cli skip <issue> <task> --reason TEXT [--json]`: record one
/// task's skip disposition through the engine and drive the continuation.
///
/// Exit 0 applied, 2 refused, 3 command/engine error. A continuation that ends
/// blocked or waiting still exits 0: the disposition applied and the engine
/// reports the run's real status.
fn command_skip(args: &[String]) -> Result<u8, String> {
    let parsed = parse_skip_args(args)?;
    let issue = &parsed.issue;
    if !issue.is_dir() {
        return Err(format!("no issue folder at {}\n{USAGE}", issue.display()));
    }
    install_signals()?;
    let applied = match review::skip_task(issue, parsed.task, &parsed.reason)
        .map_err(|error| error.to_string())?
    {
        review::SkipTaskOutcome::Refused { reason } => {
            return refuse_action(
                parsed.json,
                "skip",
                "task",
                serde_json::Value::from(parsed.task),
                reason,
            );
        }
        review::SkipTaskOutcome::Applied(applied) => applied,
    };
    let result = serde_json::json!({
        "task": applied.task,
        "reason": applied.reason,
        "skipped": applied.skipped,
        "record": applied.record,
    });
    let human = format!(
        "skipped task {:02} as wontfix: {}; record: {}",
        applied.task, applied.reason, applied.record
    );
    let (prepared_issue, status) = match drive_review_continuation(issue) {
        Ok(done) => done,
        Err(error) => {
            return failed_continuation(
                parsed.json,
                "skip",
                "task",
                serde_json::Value::from(parsed.task),
                result,
                &human,
                error,
            );
        }
    };
    if parsed.json {
        let mut value = run_result_json(&prepared_issue, status);
        if let Some(object) = value.as_object_mut() {
            object.insert(
                "verb".to_owned(),
                serde_json::Value::String("skip".to_owned()),
            );
            object.insert("task".to_owned(), serde_json::Value::from(parsed.task));
            object.insert("applied".to_owned(), serde_json::Value::from(true));
            object.insert(
                "outcome".to_owned(),
                serde_json::Value::String("continue".to_owned()),
            );
            object.insert("result".to_owned(), result);
            object.insert("exit_code".to_owned(), serde_json::Value::from(EXIT_DONE));
        }
        print_json(&value)?;
    } else {
        println!("{human}");
        println!("status: {status}");
    }
    Ok(EXIT_DONE)
}

/// `warp-flow-cli rerun <issue> <step> [--json]`: record a rerun window from
/// one step through the engine and drive the continuation.
///
/// Exit 0 applied/continued, 2 refused, 3 command/engine error.
fn command_rerun(args: &[String]) -> Result<u8, String> {
    let (issue, step, json) = parse_rerun_args(args)?;
    if !issue.is_dir() {
        return Err(format!("no issue folder at {}\n{USAGE}", issue.display()));
    }
    install_signals()?;
    let applied = match review::rerun_from_step(&issue, &step).map_err(|error| error.to_string())? {
        review::RerunFromStepOutcome::Refused { reason } => {
            return refuse_action(json, "rerun", "step", serde_json::Value::from(step), reason);
        }
        review::RerunFromStepOutcome::Applied(applied) => applied,
    };
    let result = serde_json::json!({
        "step": applied.step,
        "reopened": applied.reopened,
        "attempt_window": applied.attempt_window,
        "window": applied.window,
        "record": applied.record,
    });
    let human = format!(
        "rerunning from `{}` (reopened {}; window starts at row {})",
        applied.step,
        applied.reopened.join(", "),
        applied.attempt_window
    );
    let (prepared_issue, status) = match drive_review_continuation(&issue) {
        Ok(done) => done,
        Err(error) => {
            return failed_continuation(
                json,
                "rerun",
                "step",
                serde_json::Value::from(step),
                result,
                &human,
                error,
            );
        }
    };
    if json {
        let mut value = run_result_json(&prepared_issue, status);
        if let Some(object) = value.as_object_mut() {
            object.insert(
                "verb".to_owned(),
                serde_json::Value::String("rerun".to_owned()),
            );
            object.insert(
                "step".to_owned(),
                serde_json::Value::String(applied.step.clone()),
            );
            object.insert("applied".to_owned(), serde_json::Value::from(true));
            object.insert(
                "outcome".to_owned(),
                serde_json::Value::String("continue".to_owned()),
            );
            object.insert("result".to_owned(), result);
            object.insert("exit_code".to_owned(), serde_json::Value::from(EXIT_DONE));
        }
        print_json(&value)?;
    } else {
        println!("{human}");
        println!("status: {status}");
    }
    Ok(EXIT_DONE)
}

/// `warp-flow-cli run <issue-dir> [--flow <id>] [--max-attempts N] [--dry-run]
/// [--json]`.
fn command_run(args: &[String]) -> Result<u8, String> {
    run_issue(parse_run_args(args)?, false)
}

/// `warp-flow-cli resume <issue-dir> [--flow <id>] [--max-attempts N]
/// [--dry-run] [--json]`: the same continuation as `run`, but a record must
/// already exist (a fresh issue is started with `run`, not `resume`).
fn command_resume(args: &[String]) -> Result<u8, String> {
    run_issue(parse_run_args(args)?, true)
}

/// The shared body of `run` and `resume`.
fn run_issue(
    RunArgs {
        issue,
        flow,
        max_attempts,
        dry_run,
        json,
    }: RunArgs,
    resume_only: bool,
) -> Result<u8, String> {
    if resume_only && !issue.join("run.md").is_file() {
        return Err(format!(
            "`{}` has no run record to resume; start it with `warp-flow-cli run {}`",
            issue_name(&issue),
            issue.display()
        ));
    }

    // A closed record is never driven again: refuse it before preparing or
    // pinning anything, so the record is left exactly as the engine wrote it.
    if let Some(status) = closed_record_status(&issue) {
        let refusal = closed_record_refusal(&issue_name(&issue), &status);
        if json {
            let canonical = issue.canonicalize().unwrap_or_else(|_| issue.to_path_buf());
            print_json(&serde_json::json!({
                "issue": canonical.display().to_string(),
                "status": status,
                "exit_code": EXIT_BLOCKED,
                "exit_reason": refusal,
                "closed": true,
            }))?;
        } else {
            eprintln!("error: {refusal}");
        }
        return Ok(EXIT_BLOCKED);
    }
    // The attempt budget is part of the record (D5): the flag sets a fresh
    // record's budget, while a resumed record keeps the one it recorded. A
    // conflicting explicit flag is refused rather than shrinking or widening
    // the budget a live run has been spending.
    let max_attempts = resolve_budget(&issue, max_attempts)?;

    // Everything a run needs is validated before the door is contacted, so a
    // bad workflow file cannot leave a session behind. The app's host prepares
    // a run through the same core function. An explicit `--flow` resolves the
    // selection while the issue is unpinned; an existing pin still wins and a
    // conflicting selection is refused by the engine.
    let prepared = match flow.as_deref() {
        Some(selected) => prepare_with_flow(&issue, Some(selected)),
        None => prepare(&issue),
    }
    .map_err(|error| error.to_string())?;
    if dry_run {
        // A dry run prints the plan and starts nothing, so it is also the one
        // path the engine's own `Runner::build` check cannot reach: a person
        // reading the plan is told about a dirty tree here.
        prepared
            .require_clean()
            .map_err(|error| error.to_string())?;
        if json {
            print_json(&plan_json(&prepared, max_attempts, flow.is_some()))?;
        } else {
            print_plan(&prepared, max_attempts, flow.is_some());
        }
        return Ok(EXIT_DONE);
    }
    // the repository's template is pinned into the issue folder, so this run
    // reads the revision it started on
    prepared.pin_workflow().map_err(|error| error.to_string())?;

    // `run` is a person asking for this issue to go on. A record that blocked
    // is continued the way the window's Retry continues it — a new attempt
    // window, recorded in `run.md` — and every other record (paused, waiting on
    // an answered question, a takeover) keeps the budgets it already spent.
    let resume = if prepared.resume() && record_is_blocked(&issue) {
        ResumeReason::Retry
    } else {
        ResumeReason::Continue
    };
    // Install the pause/abandon signal handlers before the engine acquires the
    // run lock, so a CLI peer can only signal a driver whose control can hear it.
    install_signals()?;
    // one door connection per dispatched step: a run may have several steps in
    // flight, and one client's event stream cannot serve two sessions
    let mut factory = DoorHarnessFactory::ensure_started();
    if let Some(policy) = prepared.policy.clone() {
        factory = factory.with_flow_agent(policy, prepared.repo.root.clone());
    }
    let mut config =
        prepared.config_with_factory(factory, Box::new(StderrLog), Box::new(CliControl), resume);
    config.max_attempts = max_attempts;
    let mut runner = prepared
        .runner_with_factory(config)
        .map_err(|error| error.to_string())?;

    let status = runner.run().map_err(|error| error.to_string())?;
    if json {
        print_json(&run_result_json(&prepared.issue, status))?;
    } else {
        println!("{status}");
    }
    Ok(exit_code(status))
}

/// Drive the continuation after an applied review action with the same
/// control, logging and signal handling as `run`. A review action never opens
/// a retry window, so the resume reason is always `Continue`.
fn drive_review_continuation(issue: &Path) -> Result<(PathBuf, RunStatus), String> {
    let prepared = prepare(issue).map_err(|error| error.to_string())?;
    let max_attempts = resolve_budget(issue, None)?;
    let mut factory = DoorHarnessFactory::ensure_started();
    if let Some(policy) = prepared.policy.clone() {
        factory = factory.with_flow_agent(policy, prepared.repo.root.clone());
    }
    let mut config = prepared.config_with_factory(
        factory,
        Box::new(StderrLog),
        Box::new(CliControl),
        ResumeReason::Continue,
    );
    config.max_attempts = max_attempts;
    let mut runner = prepared
        .runner_with_factory(config)
        .map_err(|error| error.to_string())?;
    let status = runner.run().map_err(|error| error.to_string())?;
    Ok((prepared.issue, status))
}

/// The owner line the run lock carries, parsed just enough to tell which
/// process holds it: `pid N · <program> VERSION · since …`.
#[derive(Debug, Clone)]
struct LockOwner {
    raw: String,
    pid: Option<u32>,
    program: Option<String>,
}

impl LockOwner {
    fn parse(raw: &str) -> Self {
        let mut parts = raw.split('·').map(str::trim);
        let pid = parts
            .next()
            .and_then(|part| part.strip_prefix("pid "))
            .and_then(|value| value.trim().parse::<u32>().ok());
        let program = parts
            .next()
            .and_then(|part| part.split_whitespace().next())
            .map(str::to_owned);
        Self {
            raw: raw.to_owned(),
            pid,
            program,
        }
    }

    /// Whether the owner line names a `warp-flow-cli` process.
    fn is_cli(&self) -> bool {
        self.program.as_deref().is_some_and(is_cli_program)
    }
}

/// The invoked program name a CLI driver records, with the Windows suffix
/// accepted beside the Unix basename.
fn is_cli_program(program: &str) -> bool {
    program == "warp-flow-cli" || program.eq_ignore_ascii_case("warp-flow-cli.exe")
}

/// The live driver of `issue`'s run lock, if any, through the same lock folder
/// the engine uses (the repository's common git dir, `.scratch/` or the issue
/// folder).
fn run_lock_owner(issue: &Path) -> Option<LockOwner> {
    let repo = Repo::open(issue).ok().map(|repo| repo.root);
    warp_flow_core::lock::run_driver(repo.as_deref(), issue).map(|raw| LockOwner::parse(&raw))
}

/// Send `SIGUSR1` to a CLI driver. Only Unix has these signals; everywhere
/// else the caller refuses with a clear message and never kills a process.
fn signal_pause(pid: u32) -> Result<(), String> {
    #[cfg(unix)]
    {
        send_unix_signal(pid, libc::SIGUSR1, "SIGUSR1")
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        Err(
            "this platform cannot signal a running warp-flow-cli driver; pause it in its terminal"
                .to_owned(),
        )
    }
}

/// Send `SIGUSR2` to a CLI driver; see [`signal_pause`] for the non-Unix rule.
fn signal_abandon(pid: u32) -> Result<(), String> {
    #[cfg(unix)]
    {
        send_unix_signal(pid, libc::SIGUSR2, "SIGUSR2")
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        Err(
            "this platform cannot signal a running warp-flow-cli driver; abandon it in its \
             terminal"
                .to_owned(),
        )
    }
}

#[cfg(unix)]
fn send_unix_signal(pid: u32, signal: libc::c_int, name: &str) -> Result<(), String> {
    if pid <= 1 {
        return Err(format!(
            "refusing to send {name} to pid {pid}: it is not a run driver"
        ));
    }
    let pid = libc::pid_t::try_from(pid)
        .map_err(|_| format!("refusing to send {name} to out-of-range pid {pid}"))?;
    let result = unsafe { libc::kill(pid, signal) };
    if result == 0 {
        Ok(())
    } else {
        Err(format!(
            "could not send {name} to pid {pid}: {}",
            std::io::Error::last_os_error()
        ))
    }
}

/// Render a structured refusal: JSON on stdout when `--json` was asked for,
/// or the error path that prints one line on stderr and exits 3.
fn structured_refusal(json: bool, value: serde_json::Value, reason: String) -> Result<u8, String> {
    if json {
        print_json(&value)?;
        Ok(EXIT_ERROR)
    } else {
        Err(reason)
    }
}

/// `warp-flow-cli pause <issue-dir> [--json]`.
///
/// Only a live `warp-flow-cli` driver is signalled (`SIGUSR1`); its handler
/// turns the request into [`Signal::Pause`] at the next step boundary. A free
/// lock or any other owner is refused with that owner named and exit 3 —
/// never a signal to an unknown process.
fn command_pause(args: &[String]) -> Result<u8, String> {
    let (issue, json) = parse_issue_args(args, "pause")?;
    let canonical = issue.canonicalize().unwrap_or_else(|_| issue.to_path_buf());
    let refusal_value = |owner: Option<&LockOwner>, reason: String| {
        serde_json::json!({
            "verb": "pause",
            "issue": canonical.display().to_string(),
            "applied": false,
            "outcome": "refused",
            "signalled": false,
            "signal": "SIGUSR1",
            "pid": owner.and_then(|owner| owner.pid),
            "owner": owner.map(|owner| owner.raw.clone()),
            "reason": reason,
        })
    };
    if !issue.is_dir() {
        let reason = format!("no issue folder at {}\n{USAGE}", issue.display());
        return structured_refusal(json, refusal_value(None, reason.clone()), reason);
    }
    let Some(owner) = run_lock_owner(&issue) else {
        let reason = format!(
            "no process is driving `{}` (the run lock is free); `pause` stops a running \
             warp-flow-cli driver at its next step boundary",
            issue_name(&issue)
        );
        return structured_refusal(json, refusal_value(None, reason.clone()), reason);
    };
    if !owner.is_cli() {
        let reason = format!(
            "`{}` is driven by `{}`, which is not a `warp-flow-cli` process; refusing to signal \
             it",
            issue_name(&issue),
            owner.raw
        );
        return structured_refusal(json, refusal_value(Some(&owner), reason.clone()), reason);
    }
    let Some(pid) = owner.pid else {
        let reason = format!(
            "the run lock owner `{}` does not name a pid; refusing to signal it",
            owner.raw
        );
        return structured_refusal(json, refusal_value(Some(&owner), reason.clone()), reason);
    };
    if let Err(reason) = signal_pause(pid) {
        return structured_refusal(json, refusal_value(Some(&owner), reason.clone()), reason);
    }
    if json {
        print_json(&serde_json::json!({
            "verb": "pause",
            "issue": canonical.display().to_string(),
            "applied": true,
            "outcome": "signalled",
            "signalled": true,
            "signal": "SIGUSR1",
            "pid": pid,
            "owner": owner.raw,
        }))?;
    } else {
        println!(
            "pause requested for {} (pid {pid}); the warp-flow-cli driver stops at its next step \
             boundary",
            issue.display()
        );
    }
    Ok(EXIT_DONE)
}

/// How long `abandon` waits for a signalled CLI driver to record `abandoned`
/// before reporting the request as delivered but not yet recorded.
const ABANDON_WAIT: Duration = Duration::from_secs(5);

/// `warp-flow-cli abandon <issue-dir> [--json]`.
///
/// A live CLI driver is signalled with `SIGUSR2` and given a bounded moment to
/// write `abandoned`; a non-CLI owner is refused with its owner named and
/// exit 3. With no driver at all, the engine itself records the abandon by
/// resuming with an already-pending [`Signal::Abandon`] — no step runs and no
/// attempt budget is opened.
fn command_abandon(args: &[String]) -> Result<u8, String> {
    let (issue, json) = parse_issue_args(args, "abandon")?;
    let canonical = issue.canonicalize().unwrap_or_else(|_| issue.to_path_buf());
    if !issue.is_dir() {
        let reason = format!("no issue folder at {}\n{USAGE}", issue.display());
        let value = serde_json::json!({
            "verb": "abandon",
            "issue": canonical.display().to_string(),
            "applied": false,
            "outcome": "refused",
            "signalled": false,
            "reason": reason,
        });
        return structured_refusal(json, value, reason);
    }
    if let Some(status) = closed_record_status(&issue) {
        let refusal = closed_record_refusal(&issue_name(&issue), &status);
        if json {
            print_json(&serde_json::json!({
                "verb": "abandon",
                "issue": canonical.display().to_string(),
                "applied": false,
                "outcome": "refused",
                "signalled": false,
                "status": status,
                "reason": refusal,
            }))?;
        } else {
            eprintln!("error: {refusal}");
        }
        return Ok(EXIT_BLOCKED);
    }
    if let Some(owner) = run_lock_owner(&issue) {
        let refusal_value = |reason: String, status: Option<String>| {
            serde_json::json!({
                "verb": "abandon",
                "issue": canonical.display().to_string(),
                "applied": false,
                "outcome": "refused",
                "signalled": false,
                "signal": "SIGUSR2",
                "pid": owner.pid,
                "owner": owner.raw.clone(),
                "status": status,
                "reason": reason,
            })
        };
        if !owner.is_cli() {
            let reason = format!(
                "`{}` is driven by `{}`, which is not a `warp-flow-cli` process; refusing to \
                 signal it",
                issue_name(&issue),
                owner.raw
            );
            return structured_refusal(json, refusal_value(reason.clone(), None), reason);
        }
        let Some(pid) = owner.pid else {
            let reason = format!(
                "the run lock owner `{}` does not name a pid; refusing to signal it",
                owner.raw
            );
            return structured_refusal(json, refusal_value(reason.clone(), None), reason);
        };
        if let Err(reason) = signal_abandon(pid) {
            return structured_refusal(json, refusal_value(reason.clone(), None), reason);
        }
        // Wait briefly for the driver to reach its boundary and record the
        // abandon; a long gate may take longer, so the wait is bounded and the
        // output says truthfully whether the record already shows it.
        let deadline = Instant::now() + ABANDON_WAIT;
        let mut status = record_status(&issue);
        while status.as_deref() != Some("abandoned") && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(25));
            status = record_status(&issue);
        }
        let recorded = status.as_deref() == Some("abandoned");
        if json {
            print_json(&serde_json::json!({
                "verb": "abandon",
                "issue": canonical.display().to_string(),
                "applied": true,
                "outcome": if recorded { "abandoned" } else { "signalled" },
                "signalled": true,
                "recorded": recorded,
                "signal": "SIGUSR2",
                "pid": pid,
                "owner": owner.raw,
                "status": status,
            }))?;
        } else if recorded {
            println!(
                "abandon requested for {}; the run is abandoned",
                issue.display()
            );
        } else {
            println!(
                "abandon requested for {} (pid {pid}); the warp-flow-cli driver stops at its next \
                 step boundary",
                issue.display()
            );
        }
        return Ok(EXIT_DONE);
    }
    abandon_undriven(&issue, json)
}

/// Record an abandon when no process holds the run lock, by resuming the
/// record with [`Signal::Abandon`] already pending. This is the CLI mirror of
/// `Host::abandon`'s undriven path: the engine writes `abandoned` at the first
/// boundary before any step, session or attempt window.
fn abandon_undriven(issue: &Path, json: bool) -> Result<u8, String> {
    if !issue.join("run.md").is_file() {
        let reason = format!(
            "`{}` has no run record to abandon; start the run first.",
            issue_name(issue)
        );
        let canonical = issue.canonicalize().unwrap_or_else(|_| issue.to_path_buf());
        let value = serde_json::json!({
            "verb": "abandon",
            "issue": canonical.display().to_string(),
            "applied": false,
            "outcome": "refused",
            "signalled": false,
            "reason": reason,
        });
        return structured_refusal(json, value, reason);
    }
    // The resume takes the run lock while it records the abandon; install the
    // handlers first so a peer cannot hit the CLI with a default signal action.
    install_signals()?;
    let prepared = prepare(issue).map_err(|error| error.to_string())?;
    prepared.pin_workflow().map_err(|error| error.to_string())?;
    let max_attempts = resolve_budget(issue, None)?;
    let control = SharedControl::new();
    control.request(Signal::Abandon);
    // The ensure factory is lazy: the engine reads Abandon at the first
    // boundary before any step is dispatched, so it is never built and no
    // host is started on this path.
    let mut factory = DoorHarnessFactory::ensure_started();
    if let Some(policy) = prepared.policy.clone() {
        factory = factory.with_flow_agent(policy, prepared.repo.root.clone());
    }
    let mut config = prepared.config_with_factory(
        factory,
        Box::new(StderrLog),
        Box::new(control),
        ResumeReason::Continue,
    );
    config.max_attempts = max_attempts;
    let mut runner = prepared
        .runner_with_factory(config)
        .map_err(|error| error.to_string())?;
    let status = runner.run().map_err(|error| error.to_string())?;
    let applied = status == RunStatus::Abandoned;
    let command_exit = if applied {
        EXIT_DONE
    } else {
        exit_code(status)
    };
    if json {
        let mut value = run_result_json(&prepared.issue, status);
        if let Some(object) = value.as_object_mut() {
            object.insert(
                "verb".to_owned(),
                serde_json::Value::String("abandon".to_owned()),
            );
            object.insert("applied".to_owned(), serde_json::Value::from(applied));
            object.insert(
                "outcome".to_owned(),
                serde_json::Value::String(
                    if applied { "recorded" } else { "not-abandoned" }.to_owned(),
                ),
            );
            object.insert("signalled".to_owned(), serde_json::Value::from(false));
            object.insert("pid".to_owned(), serde_json::Value::Null);
            object.insert("owner".to_owned(), serde_json::Value::Null);
            object.insert(
                "exit_code".to_owned(),
                serde_json::Value::from(command_exit),
            );
        }
        print_json(&value)?;
    } else if applied {
        println!("abandoned {}", prepared.issue.display());
    } else {
        println!("{status}");
    }
    Ok(command_exit)
}

/// Map the engine's final status onto the CLI's exit contract: `0` done, `1`
/// waiting on a question, `2` cannot continue (blocked, paused or abandoned),
/// and `3` when the engine returned without a final status.
fn exit_code(status: RunStatus) -> u8 {
    match status {
        RunStatus::Done => EXIT_DONE,
        RunStatus::Waiting => EXIT_WAITING,
        RunStatus::Blocked | RunStatus::Paused | RunStatus::Abandoned => EXIT_BLOCKED,
        RunStatus::Running => EXIT_ERROR,
    }
}

/// The issue folder's name, for refusal sentences.
fn issue_name(issue: &Path) -> String {
    issue
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| issue.display().to_string())
}

/// The parsed `run.md` record, when the issue has one that parses.
fn run_record(issue: &Path) -> Option<Document> {
    Document::read(issue.join("run.md")).ok()
}

/// The closed status `run.md` records, if it is one of the four words that end
/// a run for good.
fn closed_record_status(issue: &Path) -> Option<String> {
    let document = run_record(issue)?;
    if !is_closed_record(&document) {
        return None;
    }
    document.front.get("status").map(str::to_owned)
}

/// The attempt budget the record already carries, or `None` for a record that
/// predates `max_attempts`.
fn recorded_budget(issue: &Path) -> Option<u32> {
    run_record(issue)?
        .front
        .get("max_attempts")
        .and_then(|value| value.trim().parse::<u32>().ok())
        .filter(|budget| *budget > 0)
}

/// Resolve the attempt budget `run` will use: a flag sets a fresh record's
/// budget, an existing record keeps its recorded budget (or the default when
/// the field is absent), and a flag that disagrees is refused.
fn resolve_budget(issue: &Path, requested: Option<u32>) -> Result<u32, String> {
    let id = issue_name(issue);
    if !issue.join("run.md").is_file() {
        return Ok(requested.unwrap_or(DEFAULT_MAX_ATTEMPTS));
    }
    let recorded = recorded_budget(issue);
    let effective = recorded.unwrap_or(DEFAULT_MAX_ATTEMPTS);
    match (requested, recorded) {
        (Some(requested), Some(recorded)) if requested != recorded => Err(format!(
            "`{id}` records an attempt budget of {recorded}; --max-attempts {requested} would \
             change it. Resume without the flag to keep {recorded}."
        )),
        (Some(requested), None) if requested != DEFAULT_MAX_ATTEMPTS => Err(format!(
            "`{id}` has a run record with no `max_attempts` (the default is \
             {DEFAULT_MAX_ATTEMPTS}); --max-attempts {requested} would change it. Resume without \
             the flag to keep {DEFAULT_MAX_ATTEMPTS}."
        )),
        _ => Ok(effective),
    }
}

/// Whether `run.md` records this issue as blocked.
///
/// The CLI's `run` is the terminal's Retry, so it is the one headless verb that
/// asks the engine for a new attempt window. The status is read from the record
/// the engine owns rather than guessed: a folder with no record is a first run,
/// and every other status is a continue.
fn record_is_blocked(issue: &Path) -> bool {
    run_record(issue)
        .and_then(|document| document.front.get("status").map(str::to_owned))
        .is_some_and(|status| status == "blocked")
}

/// `warp-flow-cli status <issue-dir> [--json]`: the front matter and the last
/// five rows as text, or the stable record object as JSON.
fn command_status(args: &[String]) -> Result<u8, String> {
    let (issue, json) = parse_issue_args(args, "status")?;
    let path = issue.join("run.md");
    let document = Document::read(&path).map_err(|error| error.to_string())?;
    if json {
        print_json(&record_json(&issue, &document))?;
        return Ok(EXIT_DONE);
    }

    for (key, value) in document.front.iter() {
        println!("{key}: {value}");
    }
    println!();

    let rows = table_rows(&document.body);
    println!("| Step | Task | Attempt | Outcome | At |");
    println!("| --- | --- | --- | --- | --- |");
    let start = rows.len().saturating_sub(5);
    for row in &rows[start..] {
        println!("{row}");
    }
    if let Some(note) = stop_reason(&document.body) {
        println!();
        println!("**Run stopped:** {note}");
    }
    Ok(EXIT_DONE)
}

/// `warp-flow-cli answer <issue-dir> <question> <text>`.
fn command_answer(args: &[String]) -> Result<u8, String> {
    let (issue, question, text) = parse_answer_args(args)?;
    let path = issue.join("questions").join(format!("{question}.md"));
    let mut document = Document::read(&path).map_err(|error| error.to_string())?;
    document.front.set("answer", text);
    document.front.set("state", "answered");
    document
        .write_atomic(&path)
        .map_err(|error| error.to_string())?;

    println!("answer recorded in {}", path.display());
    println!("warp-flow-cli run {}", issue.display());
    Ok(EXIT_DONE)
}

/// `warp-flow-cli doctor <issue-or-repo> [--flow <id>]`: read-only preflight.
fn command_doctor(args: &[String]) -> Result<u8, String> {
    let TargetArgs { path, flow, json } = parse_target_args(args, "doctor")?;
    let report = doctor::doctor_with_flow(&path, flow.as_deref());
    if json {
        print_json(&doctor_json(&report))?;
    } else {
        print!("{}", doctor_text(&report));
    }
    Ok(findings_exit(report.has_blocking()))
}

/// The exit code for a collected-findings command: blocking findings are the
/// same "cannot continue" code `run` uses for a blocked record.
fn findings_exit(blocking: bool) -> u8 {
    if blocking { EXIT_BLOCKED } else { EXIT_DONE }
}

/// The text `doctor` prints: facts first, then every finding with its reason
/// and fix hint, then a one-line verdict.
fn doctor_text(report: &DoctorReport) -> String {
    let mut lines = vec![format!("doctor: {}", report.root.display())];
    if let Some(issue) = &report.issue {
        lines.push(format!("issue: {}", issue.display()));
    }
    let branch = match (&report.branch, report.detached) {
        (Some(branch), _) => format!("branch: {branch}"),
        (None, true) => "branch: detached HEAD".to_owned(),
        (None, false) => "branch: unavailable".to_owned(),
    };
    lines.push(branch);
    if let Some(flow) = &report.flow {
        let revision = report
            .flow_revision
            .map(|revision| format!(" revision {revision}"))
            .unwrap_or_default();
        let path = report
            .flow_path
            .as_ref()
            .map(|path| format!(" ({})", path.display()))
            .unwrap_or_default();
        lines.push(format!("flow: {flow}{revision}{path}"));
    }
    for finding in &report.findings {
        lines.push(finding_text(finding));
    }
    let blocking = report.blocking_count();
    let warnings = report.warning_count();
    let infos = report
        .findings
        .iter()
        .filter(|finding| finding.severity == Severity::Info)
        .count();
    if blocking > 0 {
        lines.push(format!(
            "doctor: {blocking} blocking finding(s), {warnings} warning(s)"
        ));
    } else if warnings > 0 || infos > 0 {
        let mut notes = format!("{warnings} warning(s)");
        if infos > 0 {
            notes.push_str(&format!(", {infos} note(s)"));
        }
        lines.push(format!("doctor: ok ({notes})"));
    } else {
        lines.push("doctor: ok".to_owned());
    }
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

/// The doctor report as the stable JSON object `doctor --json` prints.
fn doctor_json(report: &DoctorReport) -> serde_json::Value {
    let infos = report
        .findings
        .iter()
        .filter(|finding| finding.severity == Severity::Info)
        .count();
    serde_json::json!({
        "root": report.root.display().to_string(),
        "issue": report.issue.as_ref().map(|path| path.display().to_string()),
        "branch": &report.branch,
        "detached": report.detached,
        "flow": &report.flow,
        "flow_revision": report.flow_revision,
        "flow_path": report.flow_path.as_ref().map(|path| path.display().to_string()),
        "findings": diagnostics_json(&report.findings),
        "blocking": report.blocking_count(),
        "warnings": report.warning_count(),
        "notes": infos,
    })
}

/// One finding as text: severity, code, subject, reason and fix hint.
fn finding_text(finding: &Diagnostic) -> String {
    let head = if finding.subject.is_empty() {
        format!(
            "{}: [{}] {}",
            finding.severity.label(),
            finding.code,
            finding.message
        )
    } else {
        format!(
            "{}: [{}] {}: {}",
            finding.severity.label(),
            finding.code,
            finding.subject,
            finding.message
        )
    };
    format!("{head}\n  fix: {}", finding.fix)
}

/// `warp-flow-cli lint <flow-file-or-issue-or-repo> [--flow <id>]`: collected
/// validation and lint findings for one flow, an issue's pin, or a
/// repository's flows.
fn command_lint(args: &[String]) -> Result<u8, String> {
    let TargetArgs { path, flow, json } = parse_target_args(args, "lint")?;
    if json {
        let targets = collect_lint(&path, flow.as_deref())?;
        let blocking = targets_have_blocking(&targets);
        print_json(&lint_json(&targets))?;
        Ok(findings_exit(blocking))
    } else {
        let outcome = lint_target(&path, flow.as_deref())?;
        print!("{}", outcome.text);
        Ok(findings_exit(outcome.blocking))
    }
}

/// The rendered result of `lint`.
struct LintOutcome {
    text: String,
    blocking: bool,
}

/// One linted flow (or one flow that could not be linted).
struct LintTargetResult {
    label: String,
    flow: Option<(String, u32)>,
    diagnostics: Vec<Diagnostic>,
}

/// Lint a flow file, an issue folder's pin, or a repository's flows.
fn lint_target(path: &Path, flow: Option<&str>) -> Result<LintOutcome, String> {
    Ok(render_lint(&collect_lint(path, flow)?, "lint"))
}

/// Collect the lint targets for a flow file, an issue folder's pin, or a
/// repository's flows.
fn collect_lint(path: &Path, flow: Option<&str>) -> Result<Vec<LintTargetResult>, String> {
    if path.is_file() {
        if flow.is_some() {
            return Err(format!(
                "`--flow` applies to an issue folder or repository, not a flow file\n{USAGE}"
            ));
        }
        Ok(vec![lint_flow_file(path, None, false)?])
    } else if path.is_dir() {
        let pin = layout::pinned_workflow(path);
        if pin.is_file() {
            Ok(vec![lint_flow_file(&pin, flow, true)?])
        } else {
            let repo = Repo::open(path).map_err(|error| {
                format!(
                    "{} is not a flow file, an issue folder with a pinned workflow, or a git \
                     repository: {error}\n{USAGE}",
                    path.display()
                )
            })?;
            lint_repository(&repo.root, flow)
        }
    } else {
        Err(format!(
            "no flow file or directory at {}\n{USAGE}",
            path.display()
        ))
    }
}

/// Read and lint one flow file; a parse refusal is a blocking diagnostic
/// rather than a command error, so a broken flow still gets a useful report.
fn lint_flow_file(
    path: &Path,
    selection: Option<&str>,
    pinned: bool,
) -> Result<LintTargetResult, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("could not read {}: {error}", path.display()))?;
    let label = path.display().to_string();
    let workflow = match Workflow::parse(&text) {
        Ok(workflow) => workflow,
        Err(error) => {
            return Ok(LintTargetResult {
                label: label.clone(),
                flow: None,
                diagnostics: vec![Diagnostic::error(
                    "flow-parse",
                    label,
                    format!("the flow does not parse: {}", graph_error_reason(&error)),
                    "fix the TOML syntax or the unsupported field named in the reason",
                )],
            });
        }
    };
    let mut diagnostics = Vec::new();
    if pinned
        && let Some(selected) = selection
        && selected != workflow.name.as_str()
    {
        diagnostics.push(Diagnostic::error(
            "flow-pin-mismatch",
            workflow.name.clone(),
            format!(
                "the issue is already pinned to flow `{}` at {}; the requested flow `{selected}` \
                 does not match it, and a pinned run cannot switch flows",
                workflow.name,
                path.display()
            ),
            format!("use the pinned flow `{}`", workflow.name),
        ));
    }
    diagnostics.extend(workflow.diagnostics());
    diagnostics.sort_by_key(|finding| finding.severity);
    Ok(LintTargetResult {
        label,
        flow: Some((workflow.name.clone(), workflow.revision)),
        diagnostics,
    })
}

/// Lint a repository's flows: every flow by default, or the selected flow.
fn lint_repository(
    repo_root: &Path,
    selection: Option<&str>,
) -> Result<Vec<LintTargetResult>, String> {
    let set = FlowSet::discover(repo_root).map_err(|error| error.to_string())?;
    let mut results = Vec::new();
    if let Some(selected) = selection {
        return match set.resolve(Some(selected)) {
            Ok(resolved) => {
                let mut target = lint_resolved(&resolved);
                if let Some(entry) = set.flow(&resolved.id)
                    && let Some(problem) = &entry.policy_problem
                {
                    target.diagnostics.push(Diagnostic::warning(
                        "agent-policy-problem",
                        entry.path.display().to_string(),
                        problem.clone(),
                        "fix the flow's agent policy or remove it under `.flow/agents/`",
                    ));
                    target.diagnostics.sort_by_key(|finding| finding.severity);
                }
                results.push(target);
                Ok(results)
            }
            Err(error) => {
                let message = error.to_string();
                let code = if message.contains("no flow named") {
                    "flow-unknown"
                } else if message.contains("is broken") {
                    "flow-broken"
                } else {
                    "flow-unresolved"
                };
                let available = set
                    .entries()
                    .iter()
                    .map(|entry| entry.label())
                    .collect::<Vec<_>>()
                    .join(", ");
                Ok(vec![LintTargetResult {
                    label: layout::dir(repo_root).display().to_string(),
                    flow: None,
                    diagnostics: vec![Diagnostic::error(
                        code,
                        layout::dir(repo_root).display().to_string(),
                        message,
                        format!("pass a flow that exists; available flows: {available}"),
                    )],
                }])
            }
        };
    }
    if set.is_empty() {
        results.push(LintTargetResult {
            label: layout::dir(repo_root).display().to_string(),
            flow: None,
            diagnostics: vec![Diagnostic::error(
                "flow-missing",
                layout::dir(repo_root).display().to_string(),
                format!(
                    "the repository has no flow files in {}",
                    layout::dir(repo_root).display()
                ),
                "add `.flow/workflow.toml` (the legacy default) or `.flow/<id>.toml` in the flow \
                 editor",
            )],
        });
        return Ok(results);
    }
    for entry in set.entries() {
        if let Some(problem) = &entry.problem {
            // A flow discovery marked broken still parses often enough to
            // collect every validation and lint finding, not just the first
            // refusal discovery recorded.
            let mut target = lint_flow_file(&entry.path, None, false)?;
            let reason = problem
                .strip_prefix("invalid workflow: ")
                .unwrap_or(problem);
            let covered = target
                .diagnostics
                .iter()
                .any(|finding| finding.severity.is_blocking() && finding.message == reason);
            if !covered {
                target.diagnostics.push(Diagnostic::error(
                    "flow-broken",
                    entry.path.display().to_string(),
                    format!(
                        "flow `{}` at {} is broken: {problem}",
                        entry.label(),
                        entry.path.display()
                    ),
                    format!(
                        "fix the flow file; `warp-flow-cli lint {}` lists every finding once it \
                         parses",
                        entry.path.display()
                    ),
                ));
            }
            target.diagnostics.sort_by_key(|finding| finding.severity);
            results.push(target);
            continue;
        }
        if let Some(workflow) = &entry.workflow {
            let mut diagnostics = workflow.diagnostics();
            if let Some(problem) = &entry.policy_problem {
                diagnostics.push(Diagnostic::warning(
                    "agent-policy-problem",
                    entry.path.display().to_string(),
                    problem.clone(),
                    "fix the flow's agent policy or remove it under `.flow/agents/`",
                ));
            }
            diagnostics.sort_by_key(|finding| finding.severity);
            results.push(LintTargetResult {
                label: entry.path.display().to_string(),
                flow: Some((workflow.name.clone(), workflow.revision)),
                diagnostics,
            });
        }
    }
    for problem in set.policy_problems() {
        results.push(LintTargetResult {
            label: layout::agents_dir(repo_root).display().to_string(),
            flow: None,
            diagnostics: vec![Diagnostic::warning(
                "agent-policy-problem",
                layout::agents_dir(repo_root).display().to_string(),
                problem.clone(),
                "fix or remove the policy file under `.flow/agents/`",
            )],
        });
    }
    Ok(results)
}

/// Lint one resolved repository flow.
fn lint_resolved(resolved: &warp_flow_core::flows::ResolvedFlow) -> LintTargetResult {
    let mut diagnostics = resolved.workflow.diagnostics();
    diagnostics.sort_by_key(|finding| finding.severity);
    LintTargetResult {
        label: resolved.path.display().to_string(),
        flow: Some((resolved.workflow.name.clone(), resolved.workflow.revision)),
        diagnostics,
    }
}

/// Render collected targets into the text a diagnostics command prints and
/// whether any finding blocks. `heading` is the command word (`lint` or
/// `validate`) the lines open and close with.
fn render_lint(targets: &[LintTargetResult], heading: &str) -> LintOutcome {
    let mut lines = Vec::new();
    let mut blocking = 0usize;
    let mut warnings = 0usize;
    for target in targets {
        lines.push(format!("{heading}: {}", target.label));
        if let Some((name, revision)) = &target.flow {
            lines.push(format!("flow: {name} revision {revision}"));
        }
        for finding in &target.diagnostics {
            lines.push(finding_text(finding));
            if finding.severity.is_blocking() {
                blocking += 1;
            } else if finding.severity == Severity::Warning {
                warnings += 1;
            }
        }
    }
    if blocking > 0 {
        lines.push(format!(
            "{heading}: {blocking} blocking finding(s), {warnings} warning(s)"
        ));
    } else if warnings > 0 {
        lines.push(format!("{heading}: ok ({warnings} warning(s))"));
    } else {
        lines.push(format!("{heading}: ok"));
    }
    let mut text = lines.join("\n");
    text.push('\n');
    LintOutcome {
        text,
        blocking: blocking > 0,
    }
}

/// Whether any collected target holds a blocking finding.
fn targets_have_blocking(targets: &[LintTargetResult]) -> bool {
    targets.iter().any(|target| {
        target
            .diagnostics
            .iter()
            .any(|finding| finding.severity.is_blocking())
    })
}

/// The collected targets as the stable JSON object `lint --json` and
/// `flow validate --json` print.
fn lint_json(targets: &[LintTargetResult]) -> serde_json::Value {
    let mut blocking = 0usize;
    let mut warnings = 0usize;
    let mut entries = Vec::with_capacity(targets.len());
    for target in targets {
        for finding in &target.diagnostics {
            if finding.severity.is_blocking() {
                blocking += 1;
            } else if finding.severity == Severity::Warning {
                warnings += 1;
            }
        }
        let flow = target
            .flow
            .as_ref()
            .map(|(name, revision)| serde_json::json!({"name": name, "revision": revision}));
        entries.push(serde_json::json!({
            "label": target.label,
            "flow": flow,
            "diagnostics": diagnostics_json(&target.diagnostics),
        }));
    }
    serde_json::json!({
        "targets": entries,
        "blocking": blocking,
        "warnings": warnings,
    })
}

/// The raw reason inside an engine error, without the display prefix.
fn graph_error_reason(error: &warp_flow_core::Error) -> String {
    match error {
        warp_flow_core::Error::Workflow(reason) => reason.clone(),
        other => other.to_string(),
    }
}

/// The flags and target `gc` accepts.
#[derive(Debug)]
struct GcArgs {
    target: PathBuf,
    dry_run: bool,
    json: bool,
    items: Vec<String>,
}

fn parse_gc_args(args: &[String]) -> Result<GcArgs, String> {
    let mut target: Option<PathBuf> = None;
    let mut dry_run = false;
    let mut clean = false;
    let mut json = false;
    let mut items: Vec<String> = Vec::new();
    let mut arguments = args.iter();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--dry-run" => dry_run = true,
            "--clean" => clean = true,
            "--json" => json = true,
            "--item" => {
                let Some(value) = arguments.next() else {
                    return Err(format!("--item needs a debris item id\n{USAGE}"));
                };
                if value.trim().is_empty() {
                    return Err(format!("--item needs a debris item id\n{USAGE}"));
                }
                items.push(value.clone());
            }
            flag if flag.starts_with('-') && flag.len() > 1 => {
                return Err(format!("unknown option `{flag}`\n{USAGE}"));
            }
            value if target.is_none() => target = Some(PathBuf::from(value)),
            value => return Err(format!("unexpected argument `{value}`\n{USAGE}")),
        }
    }
    if dry_run && clean {
        return Err(format!(
            "--dry-run and --clean are mutually exclusive\n{USAGE}"
        ));
    }
    let target = target.ok_or_else(|| format!("gc needs a repository or issue folder\n{USAGE}"))?;
    Ok(GcArgs {
        target,
        dry_run: !clean,
        json,
        items,
    })
}

/// `warp-flow-cli gc <repo-or-issue> [--dry-run] [--clean] [--json] [--item <id>]...`.
///
/// A dry run (the default) is strictly read-only: it lists every item with
/// whether it is safe or needs explicit selection and prints what `--clean`
/// would remove. `--clean` removes the selected items (safe ones by default,
/// or exact `--item` ids), logs what it removed to `<repo>/.scratch/gc-log.md`
/// and never touches arbitrary branches, the main checkout or user folders.
fn command_gc(args: &[String]) -> Result<u8, String> {
    let GcArgs {
        target,
        dry_run,
        json,
        items,
    } = parse_gc_args(args)?;
    let report = gc::collect(&target).map_err(|error| error.to_string())?;
    let selection = if items.is_empty() {
        None
    } else {
        Some(items.as_slice())
    };
    let outcome = gc::clean(&target, selection, dry_run).map_err(|error| error.to_string())?;
    if json {
        let value = if dry_run {
            serde_json::json!({
                "dry_run": true,
                "report": report,
                "planned": outcome.planned,
            })
        } else {
            serde_json::to_value(&outcome).map_err(|error| error.to_string())?
        };
        println!(
            "{}",
            serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?
        );
    } else {
        print!("{}", gc_text(&report, &outcome));
    }
    if !dry_run && !outcome.failures.is_empty() {
        return Ok(EXIT_BLOCKED);
    }
    Ok(EXIT_DONE)
}

/// The human output for `gc`.
fn gc_text(report: &gc::GcReport, outcome: &gc::GcOutcome) -> String {
    let mut lines = Vec::new();
    lines.push(format!("repo: {}", report.repo.display()));
    if let Some(scope) = &report.scope {
        lines.push(format!("issue: {}", scope.display()));
    }
    for note in &report.notes {
        lines.push(format!("note: {note}"));
    }
    if report.items.is_empty() {
        lines.push("No engine-owned debris found.".to_owned());
    } else {
        lines.push(format!("Debris items ({}):", report.items.len()));
        for item in &report.items {
            let status = if item.safe && item.selectable {
                "safe"
            } else if item.selectable {
                "select"
            } else {
                "blocked"
            };
            lines.push(format!(
                "- [{status}] {} `{}`: {} — {}",
                item.kind.label(),
                item.id,
                item.describe(),
                item.reason
            ));
        }
    }
    if outcome.dry_run {
        if outcome.planned.is_empty() {
            lines.push(
                "Would remove nothing. Select items explicitly with --item <id> --clean."
                    .to_owned(),
            );
        } else {
            lines.push(format!("Would remove {} item(s):", outcome.planned.len()));
            for item in &outcome.planned {
                lines.push(format!("- {} `{}`", item.kind.label(), item.id));
            }
        }
        lines.push("Dry run: nothing was removed.".to_owned());
    } else {
        if outcome.removed.is_empty() {
            lines.push("Removed nothing.".to_owned());
        } else {
            lines.push(format!("Removed {} item(s):", outcome.removed.len()));
            for item in &outcome.removed {
                lines.push(format!("- {}", item.line()));
            }
        }
        if let Some(log) = &outcome.log_path {
            lines.push(format!("logged to {}", log.display()));
        }
        for failure in &outcome.failures {
            lines.push(format!("failed: {failure}"));
        }
    }
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

/// Resolve a flow id to its slot in `repo`.
fn flow_slot(repo: &Path, id: &str) -> Result<FlowRef, String> {
    let set = FlowSet::discover(repo).map_err(|error| error.to_string())?;
    set.flow(id)
        .map(|entry| entry.source.clone())
        .ok_or_else(|| {
            let available: Vec<String> = set.entries().iter().map(|entry| entry.label()).collect();
            format!(
                "no flow named `{id}` in {}; available flows: {}",
                repo.display(),
                if available.is_empty() {
                    "none".to_owned()
                } else {
                    available.join(", ")
                }
            )
        })
}

/// `warp-flow-cli flow <verb> ...`: lifecycle verbs over the engine's flow-set API.
fn command_flow(args: &[String]) -> Result<u8, String> {
    let Some((verb, rest)) = args.split_first() else {
        return Err(format!(
            "flow needs a verb (validate, create, rename, duplicate, export, import, delete)\n{USAGE}"
        ));
    };
    match verb.as_str() {
        "validate" => {
            let TargetArgs { path, flow, json } = parse_target_args(rest, "flow validate")?;
            let targets = collect_lint(&path, flow.as_deref())?;
            let blocking = targets_have_blocking(&targets);
            if json {
                print_json(&lint_json(&targets))?;
            } else {
                print!("{}", render_lint(&targets, "validate").text);
            }
            Ok(findings_exit(blocking))
        }
        "create" => command_flow_create(rest),
        "rename" => {
            let (repo, id, new_id) =
                flow_three_args(rest, "flow rename <repo> <flow-id> <new-id>")?;
            let slot = flow_slot(&repo, &id)?;
            let renamed = flows::rename_flow(&repo, &slot, &new_id).map_err(|e| e.to_string())?;
            println!(
                "renamed flow `{}` to `{}` ({})",
                renamed.previous_id,
                renamed.id,
                renamed.path.display()
            );
            if let Some(policy) = &renamed.policy {
                println!(
                    "carried agent policy `{}` for flow `{}` at revision {}",
                    policy.agent, policy.flow, policy.revision
                );
            }
            Ok(EXIT_DONE)
        }
        "duplicate" => {
            let (repo, id, new_id) =
                flow_three_args(rest, "flow duplicate <repo> <flow-id> <new-id>")?;
            let slot = flow_slot(&repo, &id)?;
            let copy = flows::duplicate_flow(&repo, &slot, &new_id).map_err(|e| e.to_string())?;
            println!(
                "duplicated flow `{id}` as `{}` ({})",
                copy.flow.id,
                copy.flow.path.display()
            );
            println!("{}", copy.notice);
            if let Some(policy) = &copy.policy {
                println!(
                    "fresh policy: agent `{}` for flow `{}` at revision {}",
                    policy.agent, policy.flow, policy.revision
                );
            }
            Ok(EXIT_DONE)
        }
        "export" => {
            let (repo, id) = flow_two_args(rest, "flow export <repo> <flow-id>")?;
            let slot = flow_slot(&repo, &id)?;
            let text = flows::export_flow(&repo, &slot).map_err(|e| e.to_string())?;
            print!("{text}");
            Ok(EXIT_DONE)
        }
        "import" => {
            let mut repo: Option<PathBuf> = None;
            let mut file: Option<PathBuf> = None;
            let mut replace = false;
            for argument in rest {
                match argument.as_str() {
                    "--replace" => replace = true,
                    flag if flag.starts_with('-') && flag.len() > 1 => {
                        return Err(format!("unknown option `{flag}`\n{USAGE}"));
                    }
                    value if repo.is_none() => repo = Some(PathBuf::from(value)),
                    value if file.is_none() => file = Some(PathBuf::from(value)),
                    value => return Err(format!("unexpected argument `{value}`\n{USAGE}")),
                }
            }
            let repo = repo.ok_or_else(|| format!("flow import needs a repository\n{USAGE}"))?;
            let file = file.ok_or_else(|| format!("flow import needs a TOML file\n{USAGE}"))?;
            let text = std::fs::read_to_string(&file)
                .map_err(|error| format!("could not read {}: {error}", file.display()))?;
            let imported =
                flows::import_flow(&repo, &text, replace).map_err(|error| error.to_string())?;
            println!(
                "{} flow `{}` at {} (revision {})",
                if imported.replaced {
                    "replaced"
                } else {
                    "imported"
                },
                imported.id,
                imported.path.display(),
                imported.workflow.revision
            );
            if let Some(notice) = &imported.notice {
                println!("{notice}");
            }
            Ok(EXIT_DONE)
        }
        "delete" => {
            let mut repo: Option<PathBuf> = None;
            let mut id: Option<String> = None;
            let mut confirm = false;
            let mut remove_policy = false;
            let mut remove_machine = false;
            for argument in rest {
                match argument.as_str() {
                    "--confirm" => confirm = true,
                    "--remove-policy" => remove_policy = true,
                    "--remove-machine" => remove_machine = true,
                    flag if flag.starts_with('-') && flag.len() > 1 => {
                        return Err(format!("unknown option `{flag}`\n{USAGE}"));
                    }
                    value if repo.is_none() => repo = Some(PathBuf::from(value)),
                    value if id.is_none() => id = Some(value.to_string()),
                    value => return Err(format!("unexpected argument `{value}`\n{USAGE}")),
                }
            }
            let repo = repo.ok_or_else(|| format!("flow delete needs a repository\n{USAGE}"))?;
            let id = id.ok_or_else(|| format!("flow delete needs a flow id\n{USAGE}"))?;
            if !confirm {
                return Err(format!(
                    "refusing to delete flow `{id}` without --confirm\n{USAGE}"
                ));
            }
            let slot = flow_slot(&repo, &id)?;
            let deleted = flows::delete_flow(&repo, &slot, DeleteFlowOptions { remove_policy })
                .map_err(|error| error.to_string())?;
            println!("deleted flow `{}` ({})", deleted.id, deleted.path.display());
            if let Some(notice) = &deleted.notice {
                println!("{notice}");
            }
            let mut failures = 0usize;
            if remove_machine {
                for agent in &deleted.agents {
                    match warp_flow::isolation_install::uninstall_agent(agent) {
                        Ok(()) => println!("removed machine definitions for `{agent}`"),
                        Err(error) => {
                            eprintln!(
                                "warning: could not remove machine definitions for `{agent}`: {error}"
                            );
                            failures += 1;
                        }
                    }
                }
            }
            if failures > 0 {
                Ok(EXIT_BLOCKED)
            } else {
                Ok(EXIT_DONE)
            }
        }
        other => Err(format!("unknown flow verb `{other}`\n{USAGE}")),
    }
}

/// `flow create <repo> <toml-file> [--id <id>] [--json]`.
///
/// The TOML is parsed and validated first; blocking diagnostics are printed
/// with their fixes and nothing is written (exit 2). An accepted graph is
/// created through the engine's `flows::create_flow`, which never overwrites
/// and always starts at revision 1. No agent policy is created — the output
/// says so.
fn command_flow_create(args: &[String]) -> Result<u8, String> {
    let mut repo: Option<PathBuf> = None;
    let mut file: Option<PathBuf> = None;
    let mut id: Option<String> = None;
    let mut json = false;
    let mut arguments = args.iter();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--json" => json = true,
            "--id" => {
                let Some(value) = arguments.next() else {
                    return Err(format!("--id needs a flow id\n{USAGE}"));
                };
                if value.trim().is_empty() {
                    return Err(format!("--id needs a flow id\n{USAGE}"));
                }
                id = Some(value.clone());
            }
            flag if flag.starts_with('-') && flag.len() > 1 => {
                return Err(format!("unknown option `{flag}`\n{USAGE}"));
            }
            value if repo.is_none() => repo = Some(PathBuf::from(value)),
            value if file.is_none() => file = Some(PathBuf::from(value)),
            value => return Err(format!("unexpected argument `{value}`\n{USAGE}")),
        }
    }
    let repo = repo.ok_or_else(|| format!("flow create needs a repository\n{USAGE}"))?;
    let file = file.ok_or_else(|| format!("flow create needs a TOML file\n{USAGE}"))?;
    if !repo.is_dir() {
        return Err(format!(
            "{} is not a folder\n{USAGE}",
            store::display_path(&repo)
        ));
    }
    let text = std::fs::read_to_string(&file)
        .map_err(|error| format!("could not read {}: {error}", file.display()))?;
    let label = file.display().to_string();
    let mut workflow = match Workflow::parse(&text) {
        Ok(workflow) => workflow,
        Err(error) => {
            let diagnostic = Diagnostic::error(
                "flow-parse",
                label.clone(),
                format!("the flow does not parse: {}", graph_error_reason(&error)),
                "fix the TOML syntax or the unsupported field named in the reason",
            );
            return report_create_diagnostics(&label, None, vec![diagnostic], json);
        }
    };
    if let Some(override_id) = &id {
        flows::validate_id(override_id).map_err(|error| error.to_string())?;
        workflow.name = override_id.clone();
    }
    let diagnostics = workflow.diagnostics();
    if diagnostics
        .iter()
        .any(|finding| finding.severity.is_blocking())
    {
        return report_create_diagnostics(
            &label,
            Some((workflow.name.clone(), workflow.revision)),
            diagnostics,
            json,
        );
    }
    let created = flows::create_flow(&repo, &workflow).map_err(|error| error.to_string())?;
    let notice = format!(
        "created flow `{}` without an agent policy; assign one in the flow editor if the flow has \
         harness steps",
        created.id
    );
    if json {
        print_json(&serde_json::json!({
            "created": true,
            "id": created.id,
            "path": created.path.display().to_string(),
            "source": match &created.source {
                FlowRef::Legacy => "legacy",
                FlowRef::Named(_) => "named",
            },
            "revision": created.workflow.revision,
            "policy_created": false,
            "notice": notice,
            "diagnostics": diagnostics_json(&diagnostics),
        }))?;
    } else {
        println!(
            "created flow `{}` at {} (revision {})",
            created.id,
            created.path.display(),
            created.workflow.revision
        );
        println!("{notice}");
        for finding in &diagnostics {
            eprintln!("{}", finding_text(finding));
        }
    }
    Ok(EXIT_DONE)
}

/// Report blocking create diagnostics (as JSON or the validation text) and
/// return the blocking exit code without writing anything.
fn report_create_diagnostics(
    label: &str,
    flow: Option<(String, u32)>,
    diagnostics: Vec<Diagnostic>,
    json: bool,
) -> Result<u8, String> {
    let target = LintTargetResult {
        label: label.to_owned(),
        flow,
        diagnostics,
    };
    if json {
        print_json(&lint_json(&[target]))?;
    } else {
        print!("{}", render_lint(&[target], "create").text);
    }
    Ok(EXIT_BLOCKED)
}

fn flow_three_args(args: &[String], syntax: &str) -> Result<(PathBuf, String, String), String> {
    for argument in args {
        if argument.starts_with('-') && argument.len() > 1 {
            return Err(format!("unknown option `{argument}`\n{USAGE}"));
        }
    }
    match args {
        [repo, id, new_id] => Ok((PathBuf::from(repo), id.clone(), new_id.clone())),
        _ => Err(format!("usage: warp-flow-cli {syntax}")),
    }
}

fn flow_two_args(args: &[String], syntax: &str) -> Result<(PathBuf, String), String> {
    for argument in args {
        if argument.starts_with('-') && argument.len() > 1 {
            return Err(format!("unknown option `{argument}`\n{USAGE}"));
        }
    }
    match args {
        [repo, id] => Ok((PathBuf::from(repo), id.clone())),
        _ => Err(format!("usage: warp-flow-cli {syntax}")),
    }
}

/// The path and optional flow selection `doctor` and `lint` accept.
#[derive(Debug)]
struct TargetArgs {
    path: PathBuf,
    flow: Option<String>,
    json: bool,
}

/// Parse a target path plus optional `--flow <id>` and `--json` in any order.
fn parse_target_args(args: &[String], command: &str) -> Result<TargetArgs, String> {
    let mut path: Option<PathBuf> = None;
    let mut flow: Option<String> = None;
    let mut json = false;
    let mut arguments = args.iter();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--json" => json = true,
            "--flow" => {
                let Some(value) = arguments.next() else {
                    return Err(format!("--flow needs a flow id\n{USAGE}"));
                };
                if value.trim().is_empty() {
                    return Err(format!("--flow needs a flow id\n{USAGE}"));
                }
                if flow.replace(value.clone()).is_some() {
                    return Err(format!("--flow given twice\n{USAGE}"));
                }
            }
            flag if flag.starts_with('-') && flag.len() > 1 => {
                return Err(format!("unknown option `{flag}`\n{USAGE}"));
            }
            value if path.is_none() => path = Some(PathBuf::from(value)),
            value => return Err(format!("unexpected argument `{value}`\n{USAGE}")),
        }
    }
    let path = path.ok_or_else(|| {
        format!("{command} needs an issue folder, flow file, or repository\n{USAGE}")
    })?;
    Ok(TargetArgs { path, flow, json })
}

/// The flags and positional arguments `run` accepts.
#[derive(Debug)]
struct RunArgs {
    issue: PathBuf,
    flow: Option<String>,
    max_attempts: Option<u32>,
    dry_run: bool,
    json: bool,
}

/// Parse `run`'s arguments; unknown flags are errors, not ignored.
fn parse_run_args(args: &[String]) -> Result<RunArgs, String> {
    let mut issue: Option<PathBuf> = None;
    let mut flow = None;
    let mut max_attempts = None;
    let mut dry_run = false;
    let mut json = false;
    let mut arguments = args.iter();

    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--dry-run" => dry_run = true,
            "--json" => json = true,
            "--flow" => {
                let Some(value) = arguments.next() else {
                    return Err(format!("--flow needs a flow id\n{USAGE}"));
                };
                if value.is_empty() {
                    return Err(format!("--flow needs a flow id\n{USAGE}"));
                }
                flow = Some(value.clone());
            }
            "--max-attempts" => {
                let Some(value) = arguments.next() else {
                    return Err(format!("--max-attempts needs a number\n{USAGE}"));
                };
                let budget: u32 = value
                    .parse()
                    .map_err(|_| format!("`{value}` is not an attempt budget\n{USAGE}"))?;
                if budget == 0 {
                    return Err(format!("--max-attempts must be at least 1\n{USAGE}"));
                }
                max_attempts = Some(budget);
            }
            flag if flag.starts_with('-') && flag.len() > 1 => {
                return Err(format!("unknown option `{flag}`\n{USAGE}"));
            }
            value if issue.is_none() => issue = Some(PathBuf::from(value)),
            value => return Err(format!("unexpected argument `{value}`\n{USAGE}")),
        }
    }

    let issue = issue.ok_or_else(|| format!("run needs an issue directory\n{USAGE}"))?;
    Ok(RunArgs {
        issue,
        flow,
        max_attempts,
        dry_run,
        json,
    })
}

/// The two positional arguments and the free-form answer `answer` accepts.
///
/// The question is either a question step's number (`01`) or a harness
/// session's question stem (`ask-analyze`, `ask-code-task-01`). A stem is
/// accepted only when it is a plain `ask-…` name so it cannot escape
/// `questions/`.
fn parse_answer_args(args: &[String]) -> Result<(PathBuf, String, String), String> {
    let mut issue: Option<PathBuf> = None;
    let mut question: Option<String> = None;
    let mut words: Vec<&str> = Vec::new();

    for argument in args {
        if question.is_some() {
            words.push(argument);
            continue;
        }
        if argument.starts_with('-') && argument.len() > 1 {
            return Err(format!("unknown option `{argument}`\n{USAGE}"));
        }
        if issue.is_none() {
            issue = Some(PathBuf::from(argument));
            continue;
        }
        if let Ok(parsed) = argument.parse::<u32>() {
            if parsed == 0 {
                return Err(format!("question numbers start at 01\n{USAGE}"));
            }
            question = Some(format!("{parsed:02}"));
        } else if argument.starts_with("ask-")
            && !argument.starts_with('.')
            && argument
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '-')
        {
            question = Some(argument.clone());
        } else {
            return Err(format!(
                "`{argument}` is not a question number or ask-<step> name\n{USAGE}"
            ));
        }
    }

    let issue = issue.ok_or_else(|| format!("answer needs an issue directory\n{USAGE}"))?;
    let question = question.ok_or_else(|| format!("answer needs a question number\n{USAGE}"))?;
    if words.is_empty() {
        return Err(format!("answer needs the answer text\n{USAGE}"));
    }
    Ok((issue, question, words.join(" ")))
}

/// One issue directory plus the optional `--json` flag, in any order.
fn parse_issue_args(args: &[String], command: &str) -> Result<(PathBuf, bool), String> {
    let mut issue: Option<PathBuf> = None;
    let mut json = false;
    for argument in args {
        match argument.as_str() {
            "--json" => json = true,
            flag if flag.starts_with('-') && flag.len() > 1 => {
                return Err(format!("unknown option `{flag}`\n{USAGE}"));
            }
            value if issue.is_none() => issue = Some(PathBuf::from(value)),
            value => return Err(format!("unexpected argument `{value}`\n{USAGE}")),
        }
    }
    let issue =
        issue.ok_or_else(|| format!("{command} needs exactly one issue directory\n{USAGE}"))?;
    Ok((issue, json))
}

/// Print what a run would do, without connecting to the door or writing a file.
fn print_plan(prepared: &Prepared, max_attempts: u32, explicit_flow: bool) {
    print!("{}", plan_text(prepared, max_attempts, explicit_flow));
}

/// The dry run's plan, one line per fact, ending in a newline.
///
/// `explicit_flow` adds the resolved flow's identity so a `--flow` dry run
/// names what it chose; a run without the flag keeps the existing plan text.
fn plan_text(prepared: &Prepared, max_attempts: u32, explicit_flow: bool) -> String {
    let repo = &prepared.repo;
    let issue = &prepared.issue;
    let workflow = &prepared.workflow;
    let issue_state = &prepared.state;
    let mut lines = vec![
        format!("repo: {}", repo.root.display()),
        format!("issue: {}", issue.display()),
        format!("workflow: {} revision {}", workflow.name, workflow.revision),
        format!("max parallel: {}", workflow.max_parallel),
        format!("max attempts: {max_attempts}"),
        format!("resume: {}", if prepared.resume() { "yes" } else { "no" }),
        "steps:".to_owned(),
    ];
    if explicit_flow {
        // After the issue, before the workflow: the plan reads location, then
        // which flow was chosen, then the graph it resolved to.
        lines.insert(2, format!("flow: {}", prepared.flow_id));
    }
    for step in &workflow.steps {
        let mut line = format!("  {}: {}", step.id, kind_name(step.kind));
        if !step.enabled {
            line.push_str(" (disabled)");
        }
        if step.per_task {
            line.push_str(" per task");
        }
        // the three states, spelled out: the file's order, nothing, or names
        match &step.depends_on {
            None => line.push_str(" (after all above)"),
            Some(named) if named.is_empty() => line.push_str(" (after nothing)"),
            Some(named) => line.push_str(&format!(" (after {})", named.join(", "))),
        }
        if let Some(command) = &step.command {
            line.push_str(&format!(" `{command}`"));
        }
        if let Some(harness) = &step.harness {
            line.push_str(&format!(" harness {harness}"));
        }
        if let Some(model) = &step.model {
            line.push_str(&format!(" model {model}"));
        }
        if let Some(effort) = &step.effort {
            line.push_str(&format!(" effort {effort}"));
        }
        lines.push(line);
    }

    lines.push("tasks:".to_owned());
    if issue_state.tasks().is_empty() {
        lines.push("  (none yet; the analyze step writes them)".to_owned());
    }
    for task in issue_state.tasks() {
        let blocked = if task.blocked_by.is_empty() {
            String::new()
        } else {
            let numbers: Vec<String> = task
                .blocked_by
                .iter()
                .map(|number| format!("{number:02}"))
                .collect();
            format!(", blocked by {}", numbers.join(", "))
        };
        lines.push(format!(
            "  {:02}: {} [{}]{}",
            task.number, task.title, task.status, blocked
        ));
    }
    lines.push("dry run: nothing was run".to_owned());
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// The dry run's plan as the stable JSON object `run --dry-run --json` prints.
fn plan_json(prepared: &Prepared, max_attempts: u32, explicit_flow: bool) -> serde_json::Value {
    let steps: Vec<serde_json::Value> = prepared
        .workflow
        .steps
        .iter()
        .map(|step| {
            serde_json::json!({
                "id": &step.id,
                "kind": kind_name(step.kind),
                "enabled": step.enabled,
                "per_task": step.per_task,
                "depends_on": &step.depends_on,
                "command": &step.command,
                "harness": &step.harness,
                "model": &step.model,
                "effort": &step.effort,
            })
        })
        .collect();
    let tasks: Vec<serde_json::Value> = prepared
        .state
        .tasks()
        .iter()
        .map(|task| {
            serde_json::json!({
                "number": task.number,
                "title": &task.title,
                "status": task.status.to_string(),
                "blocked_by": &task.blocked_by,
            })
        })
        .collect();
    serde_json::json!({
        "dry_run": true,
        "repo": prepared.repo.root.display().to_string(),
        "issue": prepared.issue.display().to_string(),
        "flow": &prepared.flow_id,
        "flow_selected": explicit_flow,
        "workflow": &prepared.workflow.name,
        "revision": prepared.workflow.revision,
        "max_parallel": prepared.workflow.max_parallel,
        "max_attempts": max_attempts,
        "resume": prepared.resume(),
        "steps": steps,
        "tasks": tasks,
    })
}

/// The word the graph uses for a step kind.
fn kind_name(kind: StepKind) -> &'static str {
    match kind {
        StepKind::Harness => "harness",
        StepKind::Gate => "gate",
        StepKind::Merge => "merge",
        StepKind::Question => "question",
        StepKind::Summary => "summary",
        StepKind::Cleanup => "cleanup",
    }
}

/// The log-table rows in `run.md`'s body, header and separator excluded.
fn table_rows(body: &str) -> Vec<&str> {
    body.lines()
        .map(str::trim)
        .filter(|line| line.starts_with('|') && line.ends_with('|'))
        .filter(|line| {
            let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
            cells.len() == 5
                && cells[0] != "Step"
                && !cells[0].chars().all(|character| character == '-')
        })
        .collect()
}

/// Writes every engine log line to stderr, one line each.
struct StderrLog;

impl LogSink for StderrLog {
    fn write_line(&mut self, line: &str) {
        eprintln!("{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use warp_flow_core::doctor::doctor_with_flow;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn run_accepts_flags_on_either_side_of_the_issue() {
        let parsed = parse_run_args(&args(&[
            "--max-attempts",
            "5",
            ".scratch/demo",
            "--dry-run",
        ]))
        .expect("arguments parse");
        assert_eq!(parsed.issue, PathBuf::from(".scratch/demo"));
        assert_eq!(parsed.flow, None);
        assert_eq!(parsed.max_attempts, Some(5));
        assert!(parsed.dry_run);
    }

    #[test]
    fn run_accepts_flow_before_and_after_the_issue() {
        for arguments in [
            &["--flow", "review", ".scratch/demo", "--dry-run"][..],
            &[".scratch/demo", "--flow", "review", "--dry-run"][..],
        ] {
            let parsed = parse_run_args(&args(arguments)).expect("arguments parse");
            assert_eq!(
                parsed.issue,
                PathBuf::from(".scratch/demo"),
                "{arguments:?}"
            );
            assert_eq!(parsed.flow.as_deref(), Some("review"), "{arguments:?}");
            assert!(parsed.dry_run, "{arguments:?}");
        }
    }

    #[test]
    fn flow_needs_an_id_and_is_never_a_missing_flag_value() {
        for arguments in [&["--flow"][..], &[".scratch/demo", "--flow"][..]] {
            let error = parse_run_args(&args(arguments)).expect_err("--flow needs an id");
            assert!(error.contains("--flow needs a flow id"), "{error}");
            assert!(error.contains("usage:"), "{error}");
        }
        let error = parse_run_args(&args(&[".scratch/demo", "--flow", ""]))
            .expect_err("an empty flow id is no id");
        assert!(error.contains("--flow needs a flow id"), "{error}");
    }

    #[test]
    fn no_max_attempts_flag_leaves_the_budget_to_the_record() {
        let parsed = parse_run_args(&args(&[".scratch/demo"])).expect("arguments parse");
        assert_eq!(parsed.max_attempts, None);
        assert_eq!(parsed.flow, None);
    }

    #[test]
    fn an_unknown_flag_is_an_error_with_the_usage() {
        let error = parse_run_args(&args(&["--dry", ".scratch/demo"])).expect_err("unknown option");
        assert!(error.contains("unknown option `--dry`"), "{error}");
        assert!(error.contains("usage:"), "{error}");
    }

    #[test]
    fn answer_joins_every_word_after_the_number() {
        let (issue, question, text) =
            parse_answer_args(&args(&["demo", "02", "yes,", "go", "ahead"]))
                .expect("arguments parse");
        assert_eq!(issue, PathBuf::from("demo"));
        assert_eq!(question, "02");
        assert_eq!(text, "yes, go ahead");
    }

    #[test]
    fn answer_accepts_a_harness_question_stem() {
        let (issue, question, text) =
            parse_answer_args(&args(&["demo", "ask-analyze", "Option", "2"]))
                .expect("a harness question parses");
        assert_eq!(issue, PathBuf::from("demo"));
        assert_eq!(question, "ask-analyze");
        assert_eq!(text, "Option 2");
    }

    #[test]
    fn answer_refuses_a_question_path_that_escapes() {
        for bad in [
            "../ask-analyze",
            "ask-analyze/../../x",
            "ask-analyze/x",
            "other",
        ] {
            assert!(
                parse_answer_args(&args(&["demo", bad, "yes"])).is_err(),
                "`{bad}` must be refused"
            );
        }
    }

    #[test]
    fn table_rows_skip_the_header_and_the_separator() {
        let body = "## Log\n\n| Step | Task | Attempt | Outcome | At |\n\
                    | --- | --- | --- | --- | --- |\n\
                    | analyze | - | 1 | done | now |\n";
        assert_eq!(table_rows(body), vec!["| analyze | - | 1 | done | now |"]);
    }

    /// `run` is the terminal's Retry: only a record the engine blocked is
    /// continued with a fresh attempt window. A paused or waiting one is a
    /// continue, and a folder with no record is a first run.
    #[test]
    fn only_a_blocked_record_is_continued_as_a_retry() {
        let dir = std::env::temp_dir().join(format!("warp-flow-cli-retry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("issue folder");

        assert!(!record_is_blocked(&dir), "no record is not a blocked one");

        let write = |status: &str| {
            std::fs::write(
                dir.join("run.md"),
                format!("---\nstatus: {status}\n---\n\n# Run\n"),
            )
            .expect("run.md");
        };
        write("blocked");
        assert!(record_is_blocked(&dir), "a blocked record is a retry");
        for status in ["paused", "waiting", "running", "done", "abandoned"] {
            write(status);
            assert!(
                !record_is_blocked(&dir),
                "`{status}` is a continue, not a retry"
            );
        }

        // a record that does not parse is not a retry either: guessing would
        // widen a budget on a file the engine did not write
        std::fs::write(dir.join("run.md"), "not a record\n").expect("garbage");
        assert!(!record_is_blocked(&dir));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_exit_code_tells_a_waiting_run_from_one_that_cannot_continue() {
        assert_eq!(exit_code(RunStatus::Done), EXIT_DONE);
        assert_eq!(exit_code(RunStatus::Waiting), EXIT_WAITING);
        assert_eq!(
            exit_code(RunStatus::Blocked),
            EXIT_BLOCKED,
            "a blocked run cannot continue"
        );
        assert_eq!(
            exit_code(RunStatus::Paused),
            EXIT_BLOCKED,
            "a run paused at a boundary cannot continue until it is resumed"
        );
        assert_eq!(
            exit_code(RunStatus::Abandoned),
            EXIT_BLOCKED,
            "an abandoned run cannot continue"
        );
        assert_eq!(
            exit_code(RunStatus::Running),
            EXIT_ERROR,
            "the engine returning mid-run is an error, not a result"
        );
    }

    /// A fresh temporary folder for the CLI's record-only checks.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("warp-flow-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch folder");
        dir
    }

    #[test]
    fn a_closed_record_is_refused_and_left_untouched() {
        // Task 09: `run` refuses every closed status with the documented
        // blocked exit code, before preparing or pinning anything, and leaves
        // `run.md` exactly as the closing writer left it.
        for status in ["done", "merged", "abandoned", "wontfix"] {
            let dir = scratch(&format!("closed-{status}"));
            let content = format!(
                "---\nissue: demo\nworkflow: probe\nrevision: 1\nstatus: {status}\n---\n\n\
                 # Run: probe\n"
            );
            std::fs::write(dir.join("run.md"), &content).expect("run.md");
            let code = command_run(&[dir.display().to_string()])
                .expect("a closed record is refused, not a command error");
            assert_eq!(
                code, EXIT_BLOCKED,
                "`{status}` exits with the blocked code, not zero"
            );
            assert_eq!(
                std::fs::read_to_string(dir.join("run.md")).expect("run.md"),
                content,
                "`{status}` was not touched"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_conflicting_budget_flag_is_refused_and_the_record_kept() {
        let dir = scratch("budget-conflict");
        let content = "---\nissue: demo\nworkflow: probe\nrevision: 1\nstatus: paused\n\
             max_attempts: 5\n---\n\n# Run: probe\n";
        std::fs::write(dir.join("run.md"), content).expect("run.md");

        let error = command_run(&[
            dir.display().to_string(),
            "--max-attempts".to_owned(),
            "3".to_owned(),
        ])
        .expect_err("a conflicting budget is refused");
        assert!(
            error.contains("max-attempts") && error.contains('5') && error.contains('3'),
            "{error}"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("run.md")).expect("run.md"),
            content,
            "the refused command did not touch the record"
        );

        // The same value is not a conflict, and the recorded budget wins when
        // the flag is absent.
        assert_eq!(resolve_budget(&dir, Some(5)).expect("same budget"), 5);
        assert_eq!(resolve_budget(&dir, None).expect("recorded budget"), 5);

        // An older record with no field keeps the default and refuses widening.
        let old = scratch("budget-old");
        std::fs::write(
            old.join("run.md"),
            "---\nissue: demo\nstatus: paused\n---\n\n# Run\n",
        )
        .expect("old run.md");
        assert_eq!(
            resolve_budget(&old, None).expect("default budget"),
            DEFAULT_MAX_ATTEMPTS
        );
        assert_eq!(
            resolve_budget(&old, Some(DEFAULT_MAX_ATTEMPTS)).expect("the same default"),
            DEFAULT_MAX_ATTEMPTS
        );
        let error = resolve_budget(&old, Some(5)).expect_err("widening an old record");
        assert!(
            error.contains("max_attempts") && error.contains('5'),
            "{error}"
        );

        // A folder with no record takes the flag (or the default).
        let fresh = scratch("budget-fresh");
        assert_eq!(resolve_budget(&fresh, Some(5)).expect("fresh flag"), 5);
        assert_eq!(
            resolve_budget(&fresh, None).expect("fresh default"),
            DEFAULT_MAX_ATTEMPTS
        );

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&old);
        let _ = std::fs::remove_dir_all(&fresh);
    }

    const GATE_WORKFLOW: &str = r#"
schema = 3
name = "probe"
revision = 1

[[step]]
id = "check"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 30
"#;

    const FAILING_GATE_WORKFLOW: &str = r#"
schema = 3
name = "probe"
revision = 1

[[step]]
id = "check"
kind = "gate"
command = "exit 1"
cwd = "."
timeout_secs = 30
"#;

    const HARNESS_WORKFLOW: &str = r#"
schema = 3
name = "probe"
revision = 1

[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"
harness = "dsh"
model = "commandcode/deepseek/deepseek-v4.1-flash"
effort = "max"
"#;

    /// A gate-only flow named `name` at `revision` whose command touches
    /// `marker` inside the issue folder, so a run proves which graph ran
    /// without dirtying the working tree outside `.scratch/`.
    fn marker_flow(name: &str, revision: u32, marker: &str) -> String {
        format!(
            r#"
schema = 3
name = "{name}"
revision = {revision}

[[step]]
id = "check"
kind = "gate"
command = "touch {marker}"
cwd = "."
timeout_secs = 30
"#
        )
    }

    fn git(dir: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .expect("git runs");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// A committed repository with one issue folder, an optional pinned
    /// `workflow.toml`, and repository flow files under `.flow/` named by their
    /// file name. Returns the scratch root, the repository and the canonical
    /// issue folder.
    fn cli_repo_with_flows(
        name: &str,
        pinned: Option<&str>,
        flows: &[(&str, &str)],
    ) -> (PathBuf, PathBuf, PathBuf) {
        let root = scratch(name);
        let repo = root.join("repo");
        std::fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--initial-branch=main", "--quiet"]);
        git(&repo, &["config", "user.email", "engine@example.com"]);
        git(&repo, &["config", "user.name", "Engine Probe"]);
        git(&repo, &["config", "commit.gpgsign", "false"]);
        let issue = repo.join(".scratch/demo");
        std::fs::create_dir_all(issue.join("issues")).expect("issue folder");
        if let Some(workflow) = pinned {
            std::fs::write(warp_flow_core::layout::pinned_workflow(&issue), workflow)
                .expect("workflow.toml");
        }
        for (file, contents) in flows {
            let path = match file.strip_suffix(".toml") {
                Some("workflow") => warp_flow_core::layout::workflow_file(&repo),
                Some(id) => warp_flow_core::layout::named_flow_file(&repo, id),
                None => panic!("`{file}` is not a flow file"),
            };
            std::fs::create_dir_all(path.parent().expect("the flow folder")).expect("create .flow");
            std::fs::write(path, contents).expect("repository flow");
        }
        std::fs::write(
            issue.join("spec.md"),
            "---\nstatus: ready-for-agent\n---\n\n# Probe run\n",
        )
        .expect("spec.md");
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "--quiet", "-m", "issue"]);
        (root, repo, issue.canonicalize().expect("canonical issue"))
    }

    /// A committed repository with one issue folder and `workflow` pinned.
    /// Returns the scratch root and the canonical issue folder.
    fn cli_repo(name: &str, workflow: &str) -> (PathBuf, PathBuf) {
        let (root, _repo, issue) = cli_repo_with_flows(name, Some(workflow), &[]);
        (root, issue)
    }

    /// A dry run's plan names every catalog choice a harness step makes, so a
    /// step that names a harness is not printed as if the door picked one.
    #[test]
    fn a_dry_run_plan_prints_the_harness_model_and_effort() {
        let (root, issue) = cli_repo("plan-harness", HARNESS_WORKFLOW);
        let prepared = prepare(&issue).expect("the harness workflow prepares");
        let plan = plan_text(&prepared, DEFAULT_MAX_ATTEMPTS, false);
        let line = plan
            .lines()
            .find(|line| line.trim_start().starts_with("analyze:"))
            .expect("the harness step is in the plan");
        assert!(line.contains(" harness dsh"), "{line}");
        assert!(
            line.contains(" model commandcode/deepseek/deepseek-v4.1-flash"),
            "{line}"
        );
        assert!(line.contains(" effort max"), "{line}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn no_flow_flag_keeps_default_resolution_and_the_existing_plan_output() {
        let legacy = marker_flow("probe", 2, ".scratch/demo/probe.txt");
        let review = marker_flow("review", 4, ".scratch/demo/review.txt");
        let flows = [
            ("workflow.toml", legacy.as_str()),
            ("review.toml", review.as_str()),
        ];
        let (root, repo, issue) = cli_repo_with_flows("flow-default", None, &flows);
        let legacy_before =
            std::fs::read(warp_flow_core::layout::workflow_file(&repo)).expect("the legacy flow");

        // No flag, dry run: the default flow resolves and nothing is pinned.
        let code = command_run(&[issue.display().to_string(), "--dry-run".to_owned()])
            .expect("the default dry run");
        assert_eq!(code, EXIT_DONE);
        assert!(
            !warp_flow_core::layout::pinned_workflow(&issue).exists(),
            "a dry run never pins"
        );
        let prepared = prepare(&issue).expect("the legacy default prepares");
        assert_eq!(prepared.flow_id, "probe");
        let plan = plan_text(&prepared, DEFAULT_MAX_ATTEMPTS, false);
        let prefix = format!(
            "repo: {}\nissue: {}\nworkflow: probe revision 2\n",
            prepared.repo.root.display(),
            prepared.issue.display()
        );
        assert!(
            plan.starts_with(&prefix),
            "the no-flag plan keeps its existing lines: {plan}"
        );
        assert!(
            !plan.lines().any(|line| line.starts_with("flow: ")),
            "the no-flag plan adds no flow line: {plan}"
        );
        assert!(!issue.join("probe.txt").exists() && !issue.join("review.txt").exists());

        // No flag, real run: the legacy default is pinned and runs.
        let code = command_run(&[issue.display().to_string()]).expect("the default real run");
        assert_eq!(code, EXIT_DONE);
        let pin = warp_flow_core::layout::pinned_workflow(&issue);
        let pinned = warp_flow_core::graph::Workflow::read(&pin).expect("the pin reads");
        assert_eq!(pinned.name, "probe");
        assert_eq!(pinned.revision, 2);
        let record = Document::read(issue.join("run.md")).expect("run.md parses");
        assert_eq!(record.front.get("workflow"), Some("probe"));
        assert_eq!(record.front.get("revision"), Some("2"));
        assert!(issue.join("probe.txt").is_file());
        assert!(
            !issue.join("review.txt").exists(),
            "the default run did not pick the named flow"
        );
        assert_eq!(
            std::fs::read(warp_flow_core::layout::workflow_file(&repo)).expect("the legacy flow"),
            legacy_before,
            "the selected flow's repository file is untouched"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_flow_dry_run_resolves_and_prints_without_pinning() {
        let legacy = marker_flow("probe", 2, ".scratch/demo/probe.txt");
        let review = marker_flow("review", 4, ".scratch/demo/review.txt");
        let flows = [
            ("workflow.toml", legacy.as_str()),
            ("review.toml", review.as_str()),
        ];
        let (root, _repo, issue) = cli_repo_with_flows("flow-dry-run", None, &flows);

        let code = command_run(&[
            issue.display().to_string(),
            "--flow".to_owned(),
            "review".to_owned(),
            "--dry-run".to_owned(),
        ])
        .expect("the selected dry run");
        assert_eq!(code, EXIT_DONE);
        assert!(
            !warp_flow_core::layout::pinned_workflow(&issue).exists(),
            "a --flow dry run never pins"
        );
        assert!(!issue.join("run.md").exists(), "a dry run starts nothing");
        assert!(
            !issue.join("probe.txt").exists() && !issue.join("review.txt").exists(),
            "a dry run runs no step"
        );

        // The plan names the chosen flow and the graph it resolved to.
        let prepared = prepare_with_flow(&issue, Some("review")).expect("the selected flow");
        assert_eq!(prepared.flow_id, "review");
        let plan = plan_text(&prepared, DEFAULT_MAX_ATTEMPTS, true);
        assert!(
            plan.lines().any(|line| line == "flow: review"),
            "the plan names the chosen flow: {plan}"
        );
        assert!(
            plan.contains("workflow: review revision 4"),
            "the plan carries the chosen graph: {plan}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_flow_real_run_pins_the_selected_flow_and_runs_it() {
        let legacy = marker_flow("probe", 2, ".scratch/demo/probe.txt");
        let review = marker_flow("review", 4, ".scratch/demo/review.txt");
        let flows = [
            ("workflow.toml", legacy.as_str()),
            ("review.toml", review.as_str()),
        ];
        let (root, repo, issue) = cli_repo_with_flows("flow-pin", None, &flows);
        let legacy_before =
            std::fs::read(warp_flow_core::layout::workflow_file(&repo)).expect("the legacy flow");

        // The flag is accepted before the issue, like any other run flag.
        let code = command_run(&[
            "--flow".to_owned(),
            "review".to_owned(),
            issue.display().to_string(),
        ])
        .expect("the selected real run");
        assert_eq!(code, EXIT_DONE);

        let pin = warp_flow_core::layout::pinned_workflow(&issue);
        let pinned = warp_flow_core::graph::Workflow::read(&pin).expect("the pin reads");
        assert_eq!(pinned.name, "review");
        assert_eq!(pinned.revision, 4);
        let record = Document::read(issue.join("run.md")).expect("run.md parses");
        assert_eq!(record.front.get("workflow"), Some("review"));
        assert_eq!(record.front.get("revision"), Some("4"));
        assert!(
            issue.join("review.txt").is_file(),
            "the selected flow's step ran"
        );
        assert!(
            !issue.join("probe.txt").exists(),
            "the legacy default did not run"
        );
        assert_eq!(
            std::fs::read(warp_flow_core::layout::workflow_file(&repo)).expect("the legacy flow"),
            legacy_before,
            "pinning copies the selected flow without touching its source"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_conflicting_flow_is_refused_and_a_matching_selection_is_a_no_op() {
        let pinned_flow = marker_flow("probe", 1, ".scratch/demo/probe.txt");
        let review = marker_flow("review", 4, ".scratch/demo/review.txt");
        let flows = [("review.toml", review.as_str())];
        let (root, _repo, issue) = cli_repo_with_flows("flow-conflict", Some(&pinned_flow), &flows);
        let pin = warp_flow_core::layout::pinned_workflow(&issue);
        let before = std::fs::read(&pin).expect("the pin");

        let error = command_run(&[
            issue.display().to_string(),
            "--flow".to_owned(),
            "review".to_owned(),
        ])
        .expect_err("a conflicting selection is refused");
        assert!(error.contains("pinned to flow `probe`"), "{error}");
        assert!(error.contains("`review`"), "{error}");
        assert!(error.contains("cannot switch"), "{error}");
        assert_eq!(
            std::fs::read(&pin).expect("the pin"),
            before,
            "a refused selection leaves the pin unchanged"
        );
        assert!(
            !issue.join("run.md").exists(),
            "a refused selection starts no run"
        );
        assert!(!issue.join("probe.txt").exists() && !issue.join("review.txt").exists());

        let code = command_run(&[
            issue.display().to_string(),
            "--flow".to_owned(),
            "probe".to_owned(),
        ])
        .expect("a matching selection is a no-op");
        assert_eq!(code, EXIT_DONE);
        assert_eq!(
            std::fs::read(&pin).expect("the pin"),
            before,
            "a matching selection keeps the pin byte for byte"
        );
        let record = Document::read(issue.join("run.md")).expect("run.md parses");
        assert_eq!(record.front.get("workflow"), Some("probe"));
        assert!(issue.join("probe.txt").is_file());
        assert!(!issue.join("review.txt").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_unknown_or_ambiguous_flow_is_a_clear_error() {
        let legacy = marker_flow("probe", 1, ".scratch/demo/probe.txt");
        let review = marker_flow("review", 1, ".scratch/demo/review.txt");
        let flows = [
            ("workflow.toml", legacy.as_str()),
            ("review.toml", review.as_str()),
        ];
        let (unknown_root, _repo, issue) = cli_repo_with_flows("flow-unknown", None, &flows);
        let error = command_run(&[
            issue.display().to_string(),
            "--flow".to_owned(),
            "missing".to_owned(),
            "--dry-run".to_owned(),
        ])
        .expect_err("an unknown flow is refused");
        assert!(error.contains("no flow named `missing`"), "{error}");
        assert!(
            error.contains("probe") && error.contains("review"),
            "the refusal names the available flows: {error}"
        );
        assert!(!warp_flow_core::layout::pinned_workflow(&issue).exists());

        let review = marker_flow("review", 1, ".scratch/demo/review.txt");
        let build = marker_flow("build", 1, ".scratch/demo/build.txt");
        let flows = [
            ("review.toml", review.as_str()),
            ("build.toml", build.as_str()),
        ];
        let (ambiguous_root, _repo, issue) = cli_repo_with_flows("flow-ambiguous", None, &flows);
        let error = command_run(&[issue.display().to_string(), "--dry-run".to_owned()])
            .expect_err("multiple named flows without a selection are ambiguous");
        assert!(error.contains("choose a flow explicitly"), "{error}");
        assert!(
            error.contains("review") && error.contains("build"),
            "the refusal names the available flows: {error}"
        );
        assert!(!warp_flow_core::layout::pinned_workflow(&issue).exists());

        // The explicit selection resolves the ambiguity without pinning in a
        // dry run.
        let code = command_run(&[
            issue.display().to_string(),
            "--flow".to_owned(),
            "build".to_owned(),
            "--dry-run".to_owned(),
        ])
        .expect("an explicit selection resolves the ambiguity");
        assert_eq!(code, EXIT_DONE);
        assert!(
            !warp_flow_core::layout::pinned_workflow(&issue).exists(),
            "resolving the selection in a dry run pins nothing"
        );

        let _ = std::fs::remove_dir_all(&unknown_root);
        let _ = std::fs::remove_dir_all(&ambiguous_root);
    }

    #[test]
    fn a_fresh_cli_run_records_the_attempt_budget_and_a_done_record_is_closed() {
        let (root, issue) = cli_repo("fresh-budget", GATE_WORKFLOW);

        let code = command_run(&[
            issue.display().to_string(),
            "--max-attempts".to_owned(),
            "5".to_owned(),
        ])
        .expect("fresh run");
        assert_eq!(code, EXIT_DONE);
        let record = Document::read(issue.join("run.md")).expect("run.md");
        assert_eq!(
            record.front.get("max_attempts"),
            Some("5"),
            "the flag sets a fresh record's effective budget"
        );
        assert_eq!(record.front.get("status"), Some("done"));

        // The finished record is closed: a second `run` exits non-zero and
        // leaves the file byte for byte as the engine wrote it.
        let before = std::fs::read(issue.join("run.md")).expect("run.md bytes");
        let code = command_run(&[issue.display().to_string()]).expect("a closed record");
        assert_eq!(code, EXIT_BLOCKED);
        assert_eq!(
            std::fs::read(issue.join("run.md")).expect("run.md bytes"),
            before,
            "the closed record is untouched"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_cli_resume_spends_the_budget_recorded_in_run_md() {
        let (root, issue) = cli_repo("resume-budget", FAILING_GATE_WORKFLOW);
        std::fs::write(
            issue.join("run.md"),
            "---\nissue: demo\nworkflow: probe\nrevision: 1\nstatus: paused\n\
             max_attempts: 5\nstarted: 2026-01-01T00:00:00Z\n---\n\n# Run: probe\n",
        )
        .expect("run.md");

        let code = command_run(&[issue.display().to_string()]).expect("resume");
        assert_eq!(
            code, EXIT_BLOCKED,
            "the failing gate blocks after the recorded five attempts"
        );
        let record = Document::read(issue.join("run.md")).expect("run.md");
        assert_eq!(record.front.get("max_attempts"), Some("5"));
        assert_eq!(record.front.get("status"), Some("blocked"));
        let repair =
            std::fs::read_to_string(issue.join("repairs/05.md")).expect("the fifth repair");
        assert!(repair.contains("of: 5"), "{repair}");
        assert_eq!(
            record.body.matches("| check | - | ").count(),
            5,
            "the CLI spent the recorded budget: {}",
            record.body
        );

        // A conflicting flag is refused and leaves the record untouched.
        let before = std::fs::read(issue.join("run.md")).expect("run.md bytes");
        let error = command_run(&[
            issue.display().to_string(),
            "--max-attempts".to_owned(),
            "3".to_owned(),
        ])
        .expect_err("a conflicting budget is refused");
        assert!(
            error.contains("max-attempts") && error.contains('5') && error.contains('3'),
            "{error}"
        );
        assert_eq!(
            std::fs::read(issue.join("run.md")).expect("run.md bytes"),
            before
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn doctor_lists_branch_dirty_and_lint_findings_and_exits_nonzero_on_blocking() {
        let (root, issue) = cli_repo("doctor-text", GATE_WORKFLOW);
        let report = doctor_with_flow(&issue, None);
        let text = doctor_text(&report);
        assert!(text.contains("branch: main"), "{text}");
        assert!(text.contains("flow: probe revision 1"), "{text}");
        assert!(text.contains("info: [scratch-not-ignored]"), "{text}");
        assert!(text.contains("fix: "), "{text}");
        assert!(text.contains("doctor: ok"), "{text}");
        assert_eq!(
            command_doctor(&[issue.display().to_string()]).expect("doctor runs"),
            EXIT_DONE
        );

        let repo = issue.parent().and_then(Path::parent).expect("repo root");
        std::fs::write(repo.join("uncommitted.txt"), "oops\n").expect("dirty file");
        let report = doctor_with_flow(&issue, None);
        let text = doctor_text(&report);
        assert!(text.contains("error: [dirty-tree]"), "{text}");
        assert!(text.contains("uncommitted.txt"), "{text}");
        assert!(text.contains("doctor: 1 blocking finding(s)"), "{text}");
        assert_eq!(
            command_doctor(&[issue.display().to_string()]).expect("doctor runs"),
            EXIT_BLOCKED
        );
        let _ = std::fs::remove_file(repo.join("uncommitted.txt"));
        git(repo, &["checkout", "--quiet", "-b", "feature"]);
        let report = doctor_with_flow(&issue, None);
        let text = doctor_text(&report);
        assert!(text.contains("branch: feature"), "{text}");
        assert!(text.contains("error: [branch-not-main]"), "{text}");
        assert_eq!(
            command_doctor(&[issue.display().to_string()]).expect("doctor runs"),
            EXIT_BLOCKED
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn lint_collects_placeholder_and_timeout_findings_and_exits_nonzero() {
        let broken = r#"
schema = 3
name = "probe"
revision = 1

[[step]]
id = "test"
kind = "gate"
command = "REPLACE: the repository's test command"
timeout_secs = 0
"#;
        let (root, _issue) = cli_repo("lint-broken", broken);
        let pin = warp_flow_core::layout::pinned_workflow(root.join("repo/.scratch/demo"));
        let outcome = lint_target(&pin, None).expect("lint runs");
        assert!(outcome.blocking);
        for expected in [
            "lint: ",
            "flow: probe revision 1",
            "error: [replace-placeholder]",
            "error: [gate-timeout-zero]",
            "fix: ",
            "2 blocking finding(s)",
        ] {
            assert!(
                outcome.text.contains(expected),
                "missing `{expected}` in:\n{}",
                outcome.text
            );
        }
        assert_eq!(
            command_lint(&[pin.display().to_string()]).expect("lint runs"),
            EXIT_BLOCKED
        );

        // A clean flow lints with no blocking finding and exits zero.
        let (clean_root, _issue) = cli_repo("lint-clean", GATE_WORKFLOW);
        let clean_pin =
            warp_flow_core::layout::pinned_workflow(clean_root.join("repo/.scratch/demo"));
        let outcome = lint_target(&clean_pin, None).expect("lint runs");
        assert!(!outcome.blocking);
        assert!(outcome.text.contains("lint: ok"), "{}", outcome.text);
        assert_eq!(
            command_lint(&[clean_pin.display().to_string()]).expect("lint runs"),
            EXIT_DONE
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&clean_root);
    }

    #[test]
    fn lint_on_a_repository_lints_every_flow_and_honors_flow_selection() {
        let legacy = marker_flow("probe", 1, ".scratch/demo/probe.txt");
        let broken = r#"
schema = 3
name = "review"
revision = 1

[[step]]
id = "bad id"
kind = "gate"
command = "true"

[[step]]
id = "empty"
kind = "gate"
command = ""
"#;
        let flows = [("workflow.toml", legacy.as_str()), ("review.toml", broken)];
        let (root, repo, _issue) = cli_repo_with_flows("lint-repo", None, &flows);
        let outcome = lint_target(&repo, None).expect("lint runs");
        assert!(outcome.blocking);
        assert!(
            outcome.text.contains("flow: probe revision 1")
                && outcome.text.contains("error: [step-id-character]")
                && outcome.text.contains("error: [gate-no-command]")
                && outcome.text.contains("flow: review revision 1"),
            "{}",
            outcome.text
        );
        assert!(
            outcome.text.contains("review.toml"),
            "the broken flow is named: {}",
            outcome.text
        );

        let outcome = lint_target(&repo, Some("probe")).expect("selected lint runs");
        assert!(!outcome.blocking, "{}", outcome.text);
        assert!(
            outcome.text.contains("flow: probe revision 1"),
            "{}",
            outcome.text
        );
        assert_eq!(
            command_lint(&[
                repo.display().to_string(),
                "--flow".to_owned(),
                "probe".to_owned(),
            ])
            .expect("lint runs"),
            EXIT_DONE
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn doctor_and_lint_arguments_and_help_are_documented() {
        for command in ["doctor", "lint"] {
            let parsed = parse_target_args(&args(&["--flow", "review", ".scratch/demo"]), command)
                .expect("arguments parse");
            assert_eq!(parsed.path, PathBuf::from(".scratch/demo"));
            assert_eq!(parsed.flow.as_deref(), Some("review"));
            let parsed = parse_target_args(&args(&[".scratch/demo", "--flow", "review"]), command)
                .expect("arguments parse");
            assert_eq!(parsed.flow.as_deref(), Some("review"));
            let error =
                parse_target_args(&args(&["--flow"]), command).expect_err("--flow needs an id");
            assert!(error.contains("--flow needs a flow id"), "{error}");
            let error = parse_target_args(&args(&["--dry-run", ".scratch/demo"]), command)
                .expect_err("unknown option");
            assert!(error.contains("unknown option `--dry-run`"), "{error}");
            let error = parse_target_args(&args(&[]), command).expect_err("missing path");
            assert!(error.contains(command), "{error}");
        }
        assert!(USAGE.contains("warp-flow-cli doctor"));
        assert!(USAGE.contains("warp-flow-cli lint"));
        assert!(USAGE.contains("read-only preflight"));
        assert!(USAGE.contains("warp-flow-cli new"));
        assert!(USAGE.contains("warp-flow-cli pause"));
        assert!(USAGE.contains("warp-flow-cli abandon"));
        assert!(USAGE.contains("warp-flow-cli review"));
        assert!(USAGE.contains("warp-flow-cli flow validate"));
        assert!(USAGE.contains("warp-flow-cli flow create"));
        assert_eq!(dispatch(&args(&["--help"])).expect("help runs"), EXIT_DONE);
    }

    #[test]
    fn new_parser_accepts_every_flag_in_any_order() {
        let parsed = parse_new_args(&args(&[
            "--json",
            "--request",
            "Fix it",
            "repo",
            "--source",
            "a.md",
            "--source",
            "b.png",
            "--title",
            "Title",
            "--slug",
            "slug",
            "--flow",
            "review",
            "--effort",
            "high",
            "--dry-run",
        ]))
        .expect("new arguments parse");
        assert_eq!(parsed.repo, PathBuf::from("repo"));
        assert_eq!(parsed.request, "Fix it");
        assert_eq!(parsed.title.as_deref(), Some("Title"));
        assert_eq!(parsed.slug.as_deref(), Some("slug"));
        assert_eq!(parsed.flow.as_deref(), Some("review"));
        assert_eq!(parsed.effort.as_deref(), Some("high"));
        assert_eq!(
            parsed.sources,
            vec![PathBuf::from("a.md"), PathBuf::from("b.png")]
        );
        assert!(parsed.dry_run && parsed.json);

        let error = parse_new_args(&args(&["repo", "--json"])).expect_err("needs a request");
        assert!(error.contains("--request"), "{error}");
        let error = parse_new_args(&args(&["repo", "--request", "x", "--bogus"]))
            .expect_err("unknown option");
        assert!(error.contains("unknown option `--bogus`"), "{error}");
        let error = parse_new_args(&args(&["repo", "--request"])).expect_err("missing value");
        assert!(error.contains("--request needs a value"), "{error}");
        // A source-only new is valid.
        let parsed = parse_new_args(&args(&["repo", "--source", "notes.md"]))
            .expect("source-only new parses");
        assert_eq!(parsed.request, "");
        assert_eq!(parsed.sources, vec![PathBuf::from("notes.md")]);
    }

    #[test]
    fn status_pause_and_abandon_accept_json_and_reject_unknown_flags() {
        for command in ["status", "pause", "abandon"] {
            let (issue, json) =
                parse_issue_args(&args(&["--json", ".scratch/demo"]), command).expect("parses");
            assert_eq!(issue, PathBuf::from(".scratch/demo"));
            assert!(json);
            let (issue, json) =
                parse_issue_args(&args(&[".scratch/demo"]), command).expect("parses");
            assert_eq!(issue, PathBuf::from(".scratch/demo"));
            assert!(!json);
            let error = parse_issue_args(&args(&["--bogus", ".scratch/demo"]), command)
                .expect_err("unknown option");
            assert!(error.contains("unknown option `--bogus`"), "{error}");
            let error = parse_issue_args(&args(&[]), command).expect_err("missing issue");
            assert!(error.contains(command), "{error}");
        }
        for command in ["doctor", "lint"] {
            let parsed = parse_target_args(&args(&[".scratch/demo", "--json"]), command)
                .expect("json flag parses");
            assert!(parsed.json);
        }
    }

    #[test]
    fn run_and_resume_accept_json() {
        for verb in [
            &["--json", ".scratch/demo"][..],
            &[".scratch/demo", "--json"][..],
        ] {
            let parsed = parse_run_args(&args(verb)).expect("arguments parse");
            assert!(parsed.json);
        }
    }

    #[test]
    fn review_parser_checks_the_per_verb_arguments() {
        let parsed = parse_review_args(&args(&[
            "demo",
            "request-changes",
            "--note",
            "Change it",
            "--task",
            "2",
            "--json",
        ]))
        .expect("request-changes parses");
        assert_eq!(parsed.verb, ReviewVerb::RequestChanges);
        assert_eq!(parsed.task, Some(2));
        assert_eq!(parsed.note.as_deref(), Some("Change it"));
        assert!(parsed.json);

        for (verb, expected) in [
            ("restart", ReviewVerb::Restart),
            ("restore", ReviewVerb::Restore),
        ] {
            let parsed =
                parse_review_args(&args(&["demo", verb, "--task", "1"])).expect("task verb parses");
            assert_eq!(parsed.verb, expected);
            assert_eq!(parsed.task, Some(1));
            assert_eq!(parsed.note, None);
        }
        let parsed =
            parse_review_args(&args(&["demo", "approve-held"])).expect("approve-held parses");
        assert_eq!(parsed.verb, ReviewVerb::ApproveHeld);
        assert_eq!(parsed.task, None);

        let error = parse_review_args(&args(&["demo", "request-changes", "--task", "1"]))
            .expect_err("needs a note");
        assert!(error.contains("--note"), "{error}");
        let error = parse_review_args(&args(&[
            "demo",
            "request-changes",
            "--task",
            "1",
            "--note",
            "  ",
        ]))
        .expect_err("needs a non-empty note");
        assert!(error.contains("non-empty"), "{error}");
        let error = parse_review_args(&args(&["demo", "restart"])).expect_err("needs a task");
        assert!(error.contains("--task"), "{error}");
        let error = parse_review_args(&args(&["demo", "restart", "--task", "0"]))
            .expect_err("task numbers start at 1");
        assert!(error.contains("start at 1"), "{error}");
        let error = parse_review_args(&args(&["demo", "restart", "--task", "1", "--note", "x"]))
            .expect_err("note only applies to request-changes");
        assert!(error.contains("--note"), "{error}");
        let error = parse_review_args(&args(&["demo", "approve-held", "--task", "1"]))
            .expect_err("approve-held is run-scoped");
        assert!(error.contains("run-scoped"), "{error}");
        let error = parse_review_args(&args(&["demo", "skip"])).expect_err("skip is not wired yet");
        assert!(error.contains("unknown review verb"), "{error}");
    }

    #[test]
    fn lock_owner_parsing_recognizes_only_the_cli_program() {
        let owner =
            LockOwner::parse("pid 4242 · warp-flow-cli 0.1.245 · since 2026-12-27T21:00:00+03:00");
        assert_eq!(owner.pid, Some(4242));
        assert_eq!(owner.program.as_deref(), Some("warp-flow-cli"));
        assert!(owner.is_cli());

        let owner = LockOwner::parse("pid 7 · warp-flow 0.1.245 · since then");
        assert_eq!(owner.pid, Some(7));
        assert_eq!(owner.program.as_deref(), Some("warp-flow"));
        assert!(!owner.is_cli(), "the desktop app is not a CLI driver");

        let owner = LockOwner::parse("an unknown process");
        assert_eq!(owner.pid, None);
        assert!(!owner.is_cli());

        let owner = LockOwner::parse("pid 9 · warp-flow-cli-helper 0.1.245 · since then");
        assert!(!owner.is_cli(), "a lookalike program is not the CLI");
    }

    #[test]
    fn machine_json_views_for_doctor_lint_and_the_dry_run_plan_are_stable() {
        let (root, issue) = cli_repo("json-views", GATE_WORKFLOW);
        let report = doctor::doctor_with_flow(&issue, None);
        let doctor = doctor_json(&report);
        assert!(doctor["root"].is_string());
        assert!(doctor["findings"].is_array());
        assert!(doctor["blocking"].is_number());
        assert!(doctor["warnings"].is_number());

        let targets = collect_lint(&issue, None).expect("lint collects");
        let lint = lint_json(&targets);
        assert!(lint["blocking"].is_number());
        assert!(lint["warnings"].is_number());
        assert!(lint["targets"].is_array());
        assert!(lint["targets"][0]["diagnostics"].is_array());
        assert_eq!(lint["targets"][0]["flow"]["name"], "probe");

        let prepared = prepare(&issue).expect("the flow prepares");
        let plan = plan_json(&prepared, DEFAULT_MAX_ATTEMPTS, false);
        assert_eq!(plan["dry_run"], true);
        assert_eq!(plan["flow"], "probe");
        assert_eq!(plan["workflow"], "probe");
        assert!(plan["steps"].is_array());
        assert!(plan["tasks"].is_array());
        let _ = std::fs::remove_dir_all(&root);
    }
}
