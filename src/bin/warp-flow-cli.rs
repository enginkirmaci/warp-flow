//! The headless driver. The desktop app is the product (`src/main.rs`); this
//! second binary drives the same engine from a terminal or CI, over the same
//! `core::prepare` the app's Host uses to drive a run. The engine itself lives
//! in `warp-flow-core`.
//!
//! ```text
//! warp-flow-cli run <issue-dir> [--flow <id>] [--max-attempts N] [--dry-run]
//! warp-flow-cli status <issue-dir>
//! warp-flow-cli answer <issue-dir> <question> <text>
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
//! There is no argument-parsing crate: the surface is three commands and three
//! flags, and the parser below rejects unknown flags instead of guessing.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use warp_flow_core::artifact::Document;
use warp_flow_core::control::KeepGoing;
use warp_flow_core::door::DoorHarnessFactory;
use warp_flow_core::graph::StepKind;
use warp_flow_core::prepare::{Prepared, prepare, prepare_with_flow};
use warp_flow_core::run::{
    DEFAULT_MAX_ATTEMPTS, LogSink, ResumeReason, RunStatus, closed_record_refusal, is_closed_status,
};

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
    warp-flow-cli run <issue-dir> [--flow <id>] [--max-attempts N] [--dry-run]\n  \
    warp-flow-cli status <issue-dir>\n  \
    warp-flow-cli answer <issue-dir> <question> <text>   (`question` is NN or ask-<step>[-task-NN])";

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
        "run" => command_run(rest),
        "status" => command_status(rest),
        "answer" => command_answer(rest),
        other => Err(format!("unknown command `{other}`\n{USAGE}")),
    }
}

/// `warp-flow-cli run <issue-dir> [--flow <id>] [--max-attempts N] [--dry-run]`.
fn command_run(args: &[String]) -> Result<u8, String> {
    let RunArgs {
        issue,
        flow,
        max_attempts,
        dry_run,
    } = parse_run_args(args)?;

    // A closed record is never driven again: refuse it before preparing or
    // pinning anything, so the record is left exactly as the engine wrote it.
    if let Some(status) = closed_record_status(&issue) {
        eprintln!(
            "error: {}",
            closed_record_refusal(&issue_name(&issue), &status)
        );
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
        print_plan(&prepared, max_attempts, flow.is_some());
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
    // one door connection per dispatched step: a run may have several steps in
    // flight, and one client's event stream cannot serve two sessions
    let mut factory = DoorHarnessFactory::ensure_started();
    if let Some(policy) = prepared.policy.clone() {
        factory = factory.with_flow_agent(policy, prepared.repo.root.clone());
    }
    let mut config =
        prepared.config_with_factory(factory, Box::new(StderrLog), Box::new(KeepGoing), resume);
    config.max_attempts = max_attempts;
    let mut runner = prepared
        .runner_with_factory(config)
        .map_err(|error| error.to_string())?;

    let status = runner.run().map_err(|error| error.to_string())?;
    println!("{status}");
    Ok(exit_code(status))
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
    let status = document.front.get("status")?;
    is_closed_status(status).then(|| status.to_owned())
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

/// `warp-flow-cli status <issue-dir>`: the front matter and the last five rows.
fn command_status(args: &[String]) -> Result<u8, String> {
    let issue = single_path(args, "status")?;
    let path = issue.join("run.md");
    let document = Document::read(&path).map_err(|error| error.to_string())?;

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

/// The flags and positional arguments `run` accepts.
#[derive(Debug)]
struct RunArgs {
    issue: PathBuf,
    flow: Option<String>,
    max_attempts: Option<u32>,
    dry_run: bool,
}

/// Parse `run`'s arguments; unknown flags are errors, not ignored.
fn parse_run_args(args: &[String]) -> Result<RunArgs, String> {
    let mut issue: Option<PathBuf> = None;
    let mut flow = None;
    let mut max_attempts = None;
    let mut dry_run = false;
    let mut arguments = args.iter();

    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--dry-run" => dry_run = true,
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

/// The single positional issue directory `status` accepts.
fn single_path(args: &[String], command: &str) -> Result<PathBuf, String> {
    if let [path] = args {
        if path.starts_with('-') && path.len() > 1 {
            return Err(format!("unknown option `{path}`\n{USAGE}"));
        }
        return Ok(PathBuf::from(path));
    }
    Err(format!(
        "{command} needs exactly one issue directory\n{USAGE}"
    ))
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
}
