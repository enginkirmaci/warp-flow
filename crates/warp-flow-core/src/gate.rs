//! Gates: a shell check a step's result must pass.
//!
//! A gate is nothing language-specific: a command, a working directory, a
//! timeout and an exit code. On Unix the command runs through `sh -c`; on
//! Windows through `cmd /C`. Both run in their own process group through the
//! shared [`crate::process`] helper, so a timeout terminates the whole tree
//! while the captured output stays bounded. The dispatched gate and the
//! one-shot [`run_once`] the desktop screen offers share that path, so a gate
//! that passes on one platform is measured by the same code as the other.

use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::time::Duration;

use crate::{Error, Result};

/// How often a running gate is checked for exit.
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// How many lines of a gate's combined output are kept.
const TAIL_LINES: usize = 20;

/// How many bytes of a gate's captured output are read back for the
/// twenty-line tail.
///
/// Only the last [`TAIL_LINES`] lines are ever kept, so reading the whole
/// capture would load a command's entire output — a build log, a test run —
/// into memory to throw all but its end away. 64 KiB is far more than 20 lines
/// of anything a person can read (a 3 KiB single line still leaves room for
/// nineteen more), and it bounds the read whatever the command printed.
const TAIL_BYTES: u64 = 64 * 1024;

/// The most of a gate's output that is kept as its full log artifact.
///
/// The complete output of a failed gate is what a person needs to diagnose the
/// failure, but an unbounded capture is a record that grows with every retry.
/// Two megabytes holds a long test or build run while keeping every committed
/// issue folder bounded; a longer output keeps its last two megabytes and is
/// marked truncated.
pub const FULL_LOG_BYTES: usize = 2 * 1024 * 1024;

/// The shell a gate's command runs through, named for error messages.
#[cfg(unix)]
const SHELL_NAME: &str = "sh -c";

/// The shell a one-shot gate's command runs through, named for error messages.
#[cfg(windows)]
const SHELL_NAME: &str = "cmd /C";

/// A check a step's result must pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gate {
    /// The id of the gate step this gate was built from: what the engine
    /// reports the outcome under.
    pub name: String,
    /// The shell command, run through `sh -c` on Unix.
    pub command: String,
    /// The directory the command runs in.
    pub cwd: PathBuf,
    /// How long the command may run before it is killed.
    pub timeout: Duration,
    /// Extra environment variables the flow's `[env]` table sets for every
    /// gate, in sorted key order. These override the inherited environment;
    /// the flow's own toolchain path lives here when a gate command relies on
    /// it.
    pub env: Vec<(String, String)>,
}

/// What happened when a gate ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateOutcome {
    /// The command exited zero.
    Passed {
        /// How long the command took.
        took: Duration,
        /// The last 20 lines of combined stdout and stderr.
        tail: String,
        /// The bounded full combined output, after secret redaction. It keeps
        /// the last [`FULL_LOG_BYTES`] bytes of the command's output.
        full: String,
        /// Whether the command printed more than [`FULL_LOG_BYTES`] and the
        /// beginning of `full` was dropped.
        truncated: bool,
    },
    /// The command exited non-zero.
    Failed {
        /// The exit code, or `-1` when a signal ended the command.
        code: i32,
        /// How long the command took.
        took: Duration,
        /// The last 20 lines of combined stdout and stderr.
        tail: String,
        /// The bounded full combined output, after secret redaction. It keeps
        /// the last [`FULL_LOG_BYTES`] bytes of the command's output.
        full: String,
        /// Whether the command printed more than [`FULL_LOG_BYTES`] and the
        /// beginning of `full` was dropped.
        truncated: bool,
    },
    /// The command was killed after its timeout.
    TimedOut {
        /// How long the command ran before it was killed.
        took: Duration,
    },
}

impl Gate {
    /// Run the gate and report what it did.
    ///
    /// On Unix this spawns `sh -c <command>` with both output streams captured
    /// together into a bounded capture (the last [`FULL_LOG_BYTES`] bytes),
    /// polls for exit every 50 ms, and on timeout sends TERM to the whole
    /// process group, waits a short grace, then KILLs the group so a shell's
    /// children cannot outlive it. On Windows it spawns `cmd /C` without a
    /// console window and ends the process tree with `taskkill /T` on timeout.
    pub fn run(&self) -> Result<GateOutcome> {
        if !self.cwd.is_dir() {
            return Err(Error::Gate {
                gate: self.name.clone(),
                reason: format!(
                    "working directory {} is not a directory",
                    self.cwd.display()
                ),
            });
        }
        let executed = execute(self, &self.cwd, FULL_LOG_BYTES)?;
        // Redact the whole capture before keeping the last lines: a
        // multi-line private-key block must be recognized before its header
        // falls outside the 20-line tail, and a secret must never reach a
        // record that is committed with the issue folder.
        let full = crate::redact::redact(&executed.output);
        let tail = tail_lines(&full, TAIL_LINES);
        Ok(match executed.status {
            None => GateOutcome::TimedOut {
                took: executed.took,
            },
            Some(status) if status.success() => GateOutcome::Passed {
                took: executed.took,
                tail,
                full,
                truncated: executed.truncated,
            },
            Some(status) => GateOutcome::Failed {
                code: status.code().unwrap_or(-1),
                took: executed.took,
                tail,
                full,
                truncated: executed.truncated,
            },
        })
    }
}

/// What one manual run of a gate did, for the Repos & gates screen's `Run
/// once`: the exit code, how long it took and the end of its output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateReport {
    /// The exit code the command returned, or `None` when a signal or the
    /// timeout ended it.
    pub exit: Option<i32>,
    /// Whether the gate's own timeout, not the command, ended the run.
    pub timed_out: bool,
    /// How long the command ran.
    pub took: Duration,
    /// The last 20 lines of stdout and stderr together.
    pub tail: String,
}

impl GateReport {
    /// Whether the command exited zero before its timeout.
    pub fn passed(&self) -> bool {
        !self.timed_out && self.exit == Some(0)
    }
}

/// Run `gate` once, outside the engine, and report what it did.
///
/// `repo` is the repository root the gate's relative `cwd` is resolved
/// against, which is what the Repos & gates screen holds: the gate is run in
/// the same directory the merge queue would use, so a wrong path shows up
/// before a run depends on it. A command that outlives [`Gate::timeout`] is
/// killed with its children and reported as a timeout; everything the command
/// printed is captured, and the report keeps its last 20 lines.
///
/// # Errors
///
/// Returns [`Error::Gate`] when the resolved working directory is not a
/// directory or the shell cannot start, and [`Error::Io`] when the output
/// cannot be captured.
pub fn run_once(gate: &Gate, repo: &Path) -> Result<GateReport> {
    let cwd = if gate.cwd.is_absolute() {
        gate.cwd.clone()
    } else {
        repo.join(&gate.cwd)
    };
    if !cwd.is_dir() {
        return Err(Error::Gate {
            gate: gate.name.clone(),
            reason: format!("working directory {} is not a directory", cwd.display()),
        });
    }
    let executed = execute(gate, &cwd, TAIL_BYTES as usize)?;
    Ok(GateReport {
        exit: executed.status.and_then(|status| status.code()),
        timed_out: executed.status.is_none(),
        took: executed.took,
        tail: tail_lines(&crate::redact::redact(&executed.output), TAIL_LINES),
    })
}

/// One spawned command, before it is shaped into a public outcome.
struct Executed {
    /// The exit status, or `None` when the timeout killed the command.
    status: Option<ExitStatus>,
    /// How long the command ran.
    took: Duration,
    /// The command's stdout and stderr, together: the last `limit` bytes of
    /// the capture.
    output: String,
    /// Whether the capture held more than `limit` bytes and its beginning was
    /// dropped.
    truncated: bool,
}

/// Run a gate's shell command in `cwd`, capturing at most the last `limit`
/// bytes of its combined output.
///
/// The bounded capture is held in memory while the command runs, so a noisy
/// command cannot fill the disk or grow the process without bound. The
/// timeout, process-group termination and bounded reader join live in
/// [`crate::process::run`].
#[cfg(any(unix, windows))]
fn execute(gate: &Gate, cwd: &Path, limit: usize) -> Result<Executed> {
    let mut command = shell(&gate.command);
    command.current_dir(cwd);
    let environment = gate_environment(&gate.env);
    command.envs(
        environment
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str())),
    );
    let mut options =
        crate::process::Options::new(gate.timeout, crate::process::Capture::Combined { limit });
    options.poll_interval = POLL_INTERVAL;
    let captured = crate::process::run(command, options).map_err(|failure| match failure {
        crate::process::Failure::Spawn(error) => Error::Gate {
            gate: gate.name.clone(),
            reason: format!("could not start `{SHELL_NAME}`: {error}"),
        },
        crate::process::Failure::Wait(error) => Error::Gate {
            gate: gate.name.clone(),
            reason: format!("could not wait for the command: {error}"),
        },
    })?;
    Ok(Executed {
        status: captured.status,
        took: captured.took,
        output: String::from_utf8_lossy(&captured.stdout).into_owned(),
        truncated: captured.truncated,
    })
}

/// Run a gate's shell command in `cwd`, capturing both output streams.
#[cfg(not(any(unix, windows)))]
fn execute(_gate: &Gate, _cwd: &Path, _limit: usize) -> Result<Executed> {
    Err(Error::Unsupported(
        "gates need a shell; this platform has none",
    ))
}

/// The environment a gate's shell command runs with: the workflow's `env`
/// entries, except that a `PATH` entry is **prepended** to the inherited
/// `PATH` instead of replacing it. A repository adds its toolchain directory
/// once and keeps the standard commands (`sh`, `git`, the system tools) the
/// shell and a gate's script call. Every other key overrides the inherited
/// value.
#[cfg(any(unix, windows))]
fn gate_environment(env: &[(String, String)]) -> Vec<(String, String)> {
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    env.iter()
        .map(|(key, value)| {
            let is_path = if cfg!(windows) {
                key.eq_ignore_ascii_case("PATH")
            } else {
                key == "PATH"
            };
            if is_path {
                (key.clone(), prepend_to_path(value, &inherited))
            } else {
                (key.clone(), value.clone())
            }
        })
        .collect()
}

/// Prepend every non-empty directory in `value` to `inherited`, keeping
/// `inherited` reachable. An empty or whitespace-only `value` prepends nothing;
/// if `value` cannot be joined (for example a stray quote on Windows), the
/// inherited `PATH` is kept rather than dropped.
#[cfg(any(unix, windows))]
fn prepend_to_path(value: &str, inherited: &std::ffi::OsStr) -> String {
    let mut paths: Vec<std::path::PathBuf> = if value.trim().is_empty() {
        Vec::new()
    } else {
        std::env::split_paths(value)
            .filter(|path| !path.as_os_str().is_empty())
            .collect()
    };
    paths.extend(std::env::split_paths(inherited));
    let joined = std::env::join_paths(&paths).unwrap_or_else(|_| inherited.to_os_string());
    joined.to_string_lossy().into_owned()
}

/// The shell command for `line`, ready for `spawn`.
#[cfg(unix)]
fn shell(line: &str) -> std::process::Command {
    let mut command = std::process::Command::new("sh");
    command.arg("-c").arg(line);
    crate::process::hide_console(&mut command);
    command
}

/// The shell command for `line`, ready for `spawn`.
#[cfg(windows)]
fn shell(line: &str) -> std::process::Command {
    let mut command = std::process::Command::new("cmd");
    command.arg("/C").arg(line);
    crate::process::hide_console(&mut command);
    command
}

/// The last `count` lines of `text`, without their line endings.
fn tail_lines(text: &str, count: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(count);
    lines.get(start..).unwrap_or_default().join("\n")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    fn gate(command: &str, cwd: &std::path::Path, timeout_ms: u64) -> Gate {
        Gate {
            name: "check".to_owned(),
            command: command.to_owned(),
            cwd: cwd.to_path_buf(),
            timeout: Duration::from_millis(timeout_ms),
            env: Vec::new(),
        }
    }

    #[test]
    fn a_passing_command_passes() {
        let dir = TempDir::new();
        let outcome = gate("true", dir.path(), 5_000).run().expect("run");
        match outcome {
            GateOutcome::Passed { took, .. } => assert!(took < Duration::from_secs(5)),
            other => panic!("expected a pass, got {other:?}"),
        }
    }

    #[test]
    fn a_gate_runs_with_the_flows_environment_and_prepends_path() {
        let dir = TempDir::new();
        let mut gate = gate("printf '%s|%s' \"$FLOW_GATE\" \"$PATH\"", dir.path(), 5_000);
        gate.env = vec![
            ("FLOW_GATE".to_owned(), "from-the-flow".to_owned()),
            ("PATH".to_owned(), "/flow-only/bin".to_owned()),
        ];
        let outcome = gate.run().expect("run");
        match outcome {
            GateOutcome::Passed { tail, .. } => {
                let (value, path) = tail.split_once('|').expect("the printed pair");
                assert_eq!(value, "from-the-flow");
                assert!(
                    path.starts_with("/flow-only/bin:"),
                    "the flow's PATH is prepended: {path}"
                );
                assert!(
                    path.ends_with(&std::env::var("PATH").unwrap_or_default()),
                    "the inherited PATH stays behind it: {path}"
                );
            }
            other => panic!("expected a pass, got {other:?}"),
        }
    }

    #[test]
    fn a_passing_command_keeps_the_last_twenty_lines() {
        let dir = TempDir::new();
        let command = "for i in $(seq 1 25); do echo \"ok $i\"; done";
        let outcome = gate(command, dir.path(), 5_000).run().expect("run");
        match outcome {
            GateOutcome::Passed { tail, .. } => {
                assert_eq!(tail.lines().count(), 20);
                assert!(tail.starts_with("ok 6"), "{tail}");
                assert!(tail.ends_with("ok 25"), "{tail}");
            }
            other => panic!("expected a pass, got {other:?}"),
        }
    }

    #[test]
    fn a_timeout_beyond_the_clock_does_not_panic() {
        let dir = TempDir::new();
        let gate = Gate {
            name: "check".to_owned(),
            command: "true".to_owned(),
            cwd: dir.path().to_path_buf(),
            timeout: Duration::from_secs(u64::MAX),
            env: Vec::new(),
        };
        let outcome = gate.run().expect("an unreachable deadline still runs");
        assert!(matches!(outcome, GateOutcome::Passed { .. }), "{outcome:?}");
    }

    #[test]
    fn a_failing_command_reports_its_code_and_tail() {
        let dir = TempDir::new();
        let command = "for i in $(seq 1 25); do echo \"line $i\"; done; echo oops >&2; exit 3";
        let outcome = gate(command, dir.path(), 5_000).run().expect("run");
        match outcome {
            GateOutcome::Failed { code, tail, .. } => {
                assert_eq!(code, 3);
                assert_eq!(tail.lines().count(), 20);
                assert!(tail.starts_with("line 7"), "{tail}");
                assert!(tail.ends_with("oops"), "{tail}");
            }
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    #[test]
    fn a_slow_command_times_out_and_is_killed() {
        let dir = TempDir::new();
        let outcome = gate("sleep 5", dir.path(), 100).run().expect("run");
        match outcome {
            GateOutcome::TimedOut { took } => {
                assert!(took < Duration::from_secs(4), "took {took:?}");
            }
            other => panic!("expected a timeout, got {other:?}"),
        }
    }

    #[test]
    fn a_command_runs_in_its_cwd() {
        let dir = TempDir::new();
        let outcome = gate("echo made > made.txt", dir.path(), 5_000)
            .run()
            .expect("run");
        assert!(matches!(outcome, GateOutcome::Passed { .. }));
        assert!(dir.path().join("made.txt").is_file());
    }

    #[test]
    fn a_missing_cwd_is_an_error() {
        let dir = TempDir::new();
        let error = gate("true", &dir.path().join("missing"), 5_000)
            .run()
            .expect_err("missing cwd");
        assert!(error.to_string().contains("not a directory"), "{error}");
    }

    #[test]
    fn tail_keeps_the_last_lines() {
        let text = (1..=5)
            .map(|number| format!("line {number}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(tail_lines(&text, 3), "line 3\nline 4\nline 5");
        assert_eq!(tail_lines("", 3), "");
    }

    // ---- one-shot runs -----------------------------------------------------

    #[test]
    fn one_shot_reports_the_exit_code_the_output_and_the_time() {
        let dir = TempDir::new();
        let gate = gate("echo one; echo two; exit 7", dir.path(), 5_000);
        let report = run_once(&gate, dir.path()).expect("run once");
        assert_eq!(report.exit, Some(7));
        assert!(!report.timed_out);
        assert!(!report.passed());
        assert!(report.took < Duration::from_secs(5));
        assert_eq!(report.tail, "one\ntwo");
    }

    #[test]
    fn one_shot_passes_a_true_command() {
        let dir = TempDir::new();
        let gate = gate("true", dir.path(), 5_000);
        let report = run_once(&gate, dir.path()).expect("run once");
        assert_eq!(report.exit, Some(0));
        assert!(report.passed());
    }

    #[test]
    fn one_shot_resolves_a_relative_cwd_against_the_repository() {
        let dir = TempDir::new();
        let nested = dir.path().join("crates/inner");
        std::fs::create_dir_all(&nested).expect("nested cwd");
        let mut gate = gate("echo here > made.txt", dir.path(), 5_000);
        gate.cwd = PathBuf::from("crates/inner");
        let report = run_once(&gate, dir.path()).expect("run once");
        assert!(report.passed(), "{report:?}");
        assert!(nested.join("made.txt").is_file());
    }

    #[test]
    fn one_shot_reports_a_timeout_as_a_timeout() {
        let dir = TempDir::new();
        let gate = gate("sleep 5", dir.path(), 100);
        let report = run_once(&gate, dir.path()).expect("run once");
        assert!(report.timed_out, "{report:?}");
        assert_eq!(report.exit, None);
        assert!(!report.passed());
        assert!(report.took < Duration::from_secs(4), "{:?}", report.took);
    }

    #[test]
    fn one_shot_caps_the_tail() {
        let dir = TempDir::new();
        let command = "for i in $(seq 1 40); do echo \"line $i\"; done";
        let gate = gate(command, dir.path(), 5_000);
        let report = run_once(&gate, dir.path()).expect("run once");
        assert_eq!(report.tail.lines().count(), TAIL_LINES);
        assert!(report.tail.ends_with("line 40"), "{}", report.tail);
    }

    /// The full log keeps what the twenty-line tail drops, still redacted;
    /// the tail stays the fallback it always was.
    #[test]
    fn a_gate_keeps_a_full_redacted_log_past_the_twenty_line_tail() {
        let dir = TempDir::new();
        let command = "for i in $(seq 1 40); do echo \"line $i\"; done; \
                       echo 'token=SENTINEL_FULL_GATE_TOKEN'; exit 3";
        let outcome = gate(command, dir.path(), 5_000).run().expect("run");
        match outcome {
            GateOutcome::Failed {
                tail,
                full,
                truncated,
                ..
            } => {
                assert_eq!(tail.lines().count(), 20, "{tail}");
                assert!(tail.starts_with("line 22"), "{tail}");
                assert!(full.contains("line 1\n"), "the head is kept: {full}");
                assert!(full.contains("line 40"), "the end is kept: {full}");
                assert!(
                    !full.contains("SENTINEL_FULL_GATE_TOKEN"),
                    "the full log is redacted: {full}"
                );
                assert!(full.contains("<redacted>"), "{full}");
                assert!(!truncated, "40 lines fit in the 2 MiB bound");
            }
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    /// RSK-03: a gate's capture is bounded while the command runs, so a noisy
    /// command cannot grow the capture without limit. The stored full log
    /// keeps only the last [`FULL_LOG_BYTES`] and is marked truncated; the
    /// twenty-line tail still names the end.
    #[test]
    fn a_noisy_gate_capture_is_bounded_to_the_full_log_limit() {
        let dir = TempDir::new();
        let command = "printf 'FIRST LINE\\n'; \
                       yes 'gate padding padding padding padding padding padding padding' \
                           | head -c 6000000; \
                       printf '\\nLAST LINE\\n'";
        let outcome = gate(command, dir.path(), 20_000).run().expect("run");
        match outcome {
            GateOutcome::Passed {
                full,
                tail,
                truncated,
                ..
            } => {
                assert!(truncated, "6 MB of output is past the 2 MiB full-log bound");
                assert!(
                    full.len() <= FULL_LOG_BYTES,
                    "the capture kept {} bytes, over the {FULL_LOG_BYTES}-byte bound",
                    full.len()
                );
                assert!(
                    full.len() > FULL_LOG_BYTES - 1024,
                    "the full log keeps the whole bounded tail, got {} bytes",
                    full.len()
                );
                assert!(
                    !full.contains("FIRST LINE"),
                    "the head of the output was dropped"
                );
                assert!(
                    full.trim_end().ends_with("LAST LINE"),
                    "the end of the output is kept: {:?}",
                    &full[full.len().saturating_sub(80)..]
                );
                assert!(
                    tail.trim_end().ends_with("LAST LINE"),
                    "the twenty-line tail names the end: {tail}"
                );
            }
            other => panic!("expected a pass, got {other:?}"),
        }
        assert_eq!(FULL_LOG_BYTES, 2 * 1024 * 1024);
    }

    /// A gate that prints far more than the one-shot tail cap (`TAIL_BYTES`)
    /// still reports the exact end of its output; the capture never grows past
    /// what the helper retains.
    #[test]
    fn a_noisy_one_shot_gate_keeps_its_tail_bounded() {
        let dir = TempDir::new();
        let command = "printf 'HEAD\\n'; \
                       yes 'line padding padding padding padding padding padding' \
                           | head -c 500000; \
                       printf '\\nTAIL END\\n'";
        let report = run_once(&gate(command, dir.path(), 20_000), dir.path()).expect("run once");
        assert!(report.passed(), "{report:?}");
        assert!(
            report.tail.len() <= TAIL_BYTES as usize,
            "the tail kept {} bytes, over the {TAIL_BYTES}-byte bound",
            report.tail.len()
        );
        assert!(
            report.tail.ends_with("TAIL END"),
            "the tail keeps the end: {:?}",
            &report.tail[report.tail.len().saturating_sub(80)..]
        );
        assert!(!report.tail.contains("HEAD"), "the head is not in the tail");
    }

    #[test]
    fn one_shot_refuses_a_missing_working_directory() {
        let dir = TempDir::new();
        let mut gate = gate("true", dir.path(), 5_000);
        gate.cwd = PathBuf::from("missing");
        let error = run_once(&gate, dir.path()).expect_err("missing cwd");
        assert!(error.to_string().contains("working directory"), "{error}");
    }

    /// RSK-02: a gate's output is redacted before it is returned, so a secret
    /// a command prints never reaches an evidence file, a repair or a record.
    #[test]
    fn a_gate_tail_redacts_secrets_from_the_capture() {
        let dir = TempDir::new();
        let command = "echo 'token=SENTINEL_GATE_TAIL_TOKEN'; \
                       echo 'ghp_SENTINEL_GATE_TAIL_PREFIX'; \
                       echo 'password: SENTINEL_GATE_TAIL_PASSWORD'; exit 1";
        let outcome = gate(command, dir.path(), 5_000).run().expect("run");
        match outcome {
            GateOutcome::Failed { tail, .. } => {
                for secret in [
                    "SENTINEL_GATE_TAIL_TOKEN",
                    "SENTINEL_GATE_TAIL_PREFIX",
                    "SENTINEL_GATE_TAIL_PASSWORD",
                ] {
                    assert!(!tail.contains(secret), "{secret} leaked in {tail}");
                }
                assert!(tail.contains("<redacted>"), "{tail}");
            }
            other => panic!("expected a failure, got {other:?}"),
        }

        let report = run_once(
            &gate("echo 'token=SENTINEL_ONCE_TOKEN'", dir.path(), 5_000),
            dir.path(),
        )
        .expect("run once");
        assert!(
            !report.tail.contains("SENTINEL_ONCE_TOKEN"),
            "{:?}",
            report.tail
        );
        assert!(report.tail.contains("<redacted>"), "{:?}", report.tail);
    }

    #[test]
    fn path_env_prepends_all_directories_and_preserves_inherited() {
        let inherited = std::ffi::OsStr::new("/usr/bin:/bin");
        let multi = prepend_to_path("/opt/toolchain/bin:/opt/node/bin", inherited);
        let dirs: Vec<_> = std::env::split_paths(&multi).collect();
        assert_eq!(
            dirs,
            vec![
                PathBuf::from("/opt/toolchain/bin"),
                PathBuf::from("/opt/node/bin"),
                PathBuf::from("/usr/bin"),
                PathBuf::from("/bin"),
            ],
            "both prepended directories and inherited PATH survive"
        );

        let single = prepend_to_path("/opt/toolchain/bin", inherited);
        let dirs: Vec<_> = std::env::split_paths(&single).collect();
        assert_eq!(
            dirs,
            vec![
                PathBuf::from("/opt/toolchain/bin"),
                PathBuf::from("/usr/bin"),
                PathBuf::from("/bin"),
            ]
        );

        for empty in ["", "   ", ":"] {
            assert_eq!(prepend_to_path(empty, inherited), "/usr/bin:/bin");
        }

        let with_empty_segment = prepend_to_path("/opt/a::/opt/b", inherited);
        let dirs: Vec<_> = std::env::split_paths(&with_empty_segment).collect();
        assert_eq!(
            dirs,
            vec![
                PathBuf::from("/opt/a"),
                PathBuf::from("/opt/b"),
                PathBuf::from("/usr/bin"),
                PathBuf::from("/bin"),
            ],
            "empty components never prepend a working-directory entry"
        );

        let pairs = gate_environment(&[("FOO".to_owned(), "bar".to_owned())]);
        assert_eq!(pairs, vec![("FOO".to_owned(), "bar".to_owned())]);
    }
}
