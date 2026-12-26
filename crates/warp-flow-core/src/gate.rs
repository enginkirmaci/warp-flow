//! Gates: a shell check a step's result must pass.
//!
//! A gate is nothing language-specific: a command, a working directory, a
//! timeout and an exit code. On Unix the command runs through `sh -c`; on
//! Windows through `cmd /C` with `CREATE_NO_WINDOW`, and a timeout reaches the
//! children `cmd` started with `taskkill /T`. The dispatched gate and the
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

/// How many bytes of a gate's captured output are read back.
///
/// Only the last [`TAIL_LINES`] lines are ever kept, so reading the whole
/// capture would load a command's entire output — a build log, a test run —
/// into memory to throw all but its end away. 64 KiB is far more than 20 lines
/// of anything a person can read (a 3 KiB single line still leaves room for
/// nineteen more), and it bounds the read whatever the command printed.
const TAIL_BYTES: u64 = 64 * 1024;

/// The shell a gate's command runs through, named for error messages.
#[cfg(unix)]
const SHELL_NAME: &str = "sh -c";

/// The shell a one-shot gate's command runs through, named for error messages.
#[cfg(windows)]
const SHELL_NAME: &str = "cmd /C";

/// On Windows no console may flash for a command the app runs.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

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
    },
    /// The command exited non-zero.
    Failed {
        /// The exit code, or `-1` when a signal ended the command.
        code: i32,
        /// How long the command took.
        took: Duration,
        /// The last 20 lines of combined stdout and stderr.
        tail: String,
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
    /// together, polls for exit every 50 ms, and kills the whole process group
    /// on timeout so a shell's children cannot outlive it. On Windows it
    /// spawns `cmd /C` without a console window and kills the process tree
    /// with `taskkill /T` on timeout.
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
        let executed = execute(self, &self.cwd)?;
        let tail = tail_lines(&executed.output, TAIL_LINES);
        Ok(match executed.status {
            None => GateOutcome::TimedOut {
                took: executed.took,
            },
            Some(status) if status.success() => GateOutcome::Passed {
                took: executed.took,
                tail,
            },
            Some(status) => GateOutcome::Failed {
                code: status.code().unwrap_or(-1),
                took: executed.took,
                tail,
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
    let executed = execute(gate, &cwd)?;
    Ok(GateReport {
        exit: executed.status.and_then(|status| status.code()),
        timed_out: executed.status.is_none(),
        took: executed.took,
        tail: tail_lines(&executed.output, TAIL_LINES),
    })
}

/// One spawned command, before it is shaped into a public outcome.
struct Executed {
    /// The exit status, or `None` when the timeout killed the command.
    status: Option<ExitStatus>,
    /// How long the command ran.
    took: Duration,
    /// The command's stdout and stderr, together.
    output: String,
}

/// Run a gate's shell command in `cwd`, capturing both output streams.
#[cfg(any(unix, windows))]
fn execute(gate: &Gate, cwd: &Path) -> Result<Executed> {
    use std::fs;
    use std::process::Stdio;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let capture = std::env::temp_dir().join(format!(
        "warp-flow-gate-{}-{}-{nanos}.log",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));

    // Create a new, private capture file: a predictable existing path could
    // be a pre-created symlink, and a world-readable capture leaks a command's
    // output to other local users.
    let stdout = match create_private_capture(&capture) {
        Ok(file) => file,
        Err(error) => return Err(Error::io(&capture, error)),
    };
    let stderr = match stdout.try_clone() {
        Ok(file) => file,
        Err(error) => {
            let _ = fs::remove_file(&capture);
            return Err(Error::io(&capture, error));
        }
    };

    let started = Instant::now();
    let mut command = shell(&gate.command);
    let environment = gate_environment(&gate.env);
    command.envs(
        environment
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str())),
    );
    let mut child = match command
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr))
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            let _ = fs::remove_file(&capture);
            return Err(Error::Gate {
                gate: gate.name.clone(),
                reason: format!("could not start `{SHELL_NAME}`: {error}"),
            });
        }
    };

    // A workflow may name any `u64` as `timeout_secs`; `Instant + Duration`
    // panics when that lands past the clock's representable range. A timeout
    // with no reachable deadline just means the command may run to completion.
    let deadline = started.checked_add(gate.timeout);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(error) => {
                kill_tree(&mut child);
                let _ = fs::remove_file(&capture);
                return Err(Error::Gate {
                    gate: gate.name.clone(),
                    reason: format!("could not wait for the command: {error}"),
                });
            }
        }
        let now = Instant::now();
        if let Some(deadline) = deadline {
            if now >= deadline {
                kill_tree(&mut child);
                break None;
            }
            thread::sleep(deadline.saturating_duration_since(now).min(POLL_INTERVAL));
        } else {
            thread::sleep(POLL_INTERVAL);
        }
    };
    let took = started.elapsed();

    // The capture is already a file, so the tail is a seek and a bounded read:
    // a command that printed a hundred megabytes costs one 64 KiB read, and a
    // read that fails is reported instead of reading as "the command said
    // nothing". The file stays until the tail has been read; a failed cleanup
    // is not worth failing the gate over.
    let output = read_tail(&capture, TAIL_BYTES);
    let _ = fs::remove_file(&capture);

    Ok(Executed {
        status,
        took,
        output,
    })
}

/// Create a freshly named capture file only this user may read.
#[cfg(unix)]
fn create_private_capture(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;

    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

/// Create a freshly named capture file with exclusive creation.
#[cfg(not(unix))]
fn create_private_capture(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

/// The last `limit` bytes of `path`, as text.
///
/// Reading starts at `len - limit` and runs to the end, so the cost is the cap
/// and never the file's size. A seek can land in the middle of a character
/// (`from_utf8_lossy` replaces the split bytes) and on a line boundary it may
/// land mid-line; the caller keeps the last [`TAIL_LINES`] lines either way, and
/// a partial first line changes nothing it would have shown.
///
/// A read failure is text, not silence: it reaches the gate's own report as a
/// sentence naming the file, because an empty tail would read like a command
/// that printed nothing.
fn read_tail(path: &Path, limit: u64) -> String {
    use std::io::{Read, Seek, SeekFrom};

    let read = (|| -> std::io::Result<String> {
        let mut file = std::fs::File::open(path)?;
        let len = file.metadata()?.len();
        let start = len.saturating_sub(limit);
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::with_capacity((len - start) as usize);
        file.read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    })();
    match read {
        Ok(text) => text,
        Err(error) => format!(
            "[gate output could not be read back from {}: {error}]",
            path.display()
        ),
    }
}

/// Run a gate's shell command in `cwd`, capturing both output streams.
#[cfg(not(any(unix, windows)))]
fn execute(_gate: &Gate, _cwd: &Path) -> Result<Executed> {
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
    use std::ffi::OsString;
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    env.iter()
        .map(|(key, value)| {
            if key == "PATH" {
                let mut paths = vec![std::path::PathBuf::from(value)];
                paths.extend(std::env::split_paths(&inherited));
                let joined =
                    std::env::join_paths(paths).unwrap_or_else(|_| OsString::from(value.clone()));
                (key.clone(), joined.to_string_lossy().into_owned())
            } else {
                (key.clone(), value.clone())
            }
        })
        .collect()
}

/// The shell command for `line`, ready for `spawn`.
#[cfg(unix)]
fn shell(line: &str) -> std::process::Command {
    use std::os::unix::process::CommandExt as _;

    let mut command = std::process::Command::new("sh");
    command.arg("-c").arg(line);
    // The child leads its own process group so a timeout reaches every
    // grandchild a compound command left behind.
    command.process_group(0);
    command
}

/// The shell command for `line`, ready for `spawn`, without a console window.
#[cfg(windows)]
fn shell(line: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt as _;

    let mut command = std::process::Command::new("cmd");
    command.arg("/C").arg(line);
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

/// Kill the child and every process in its group, then reap it.
#[cfg(unix)]
fn kill_tree(child: &mut std::process::Child) {
    use std::process::{Command, Stdio};

    let pid = child.id();
    // `process_group(0)` made the child its own group leader, so a negative pid
    // reaches the grandchildren a compound `sh -c` command may have left.
    let _ = Command::new("sh")
        .arg("-c")
        .arg(format!("kill -s KILL -- -{pid}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = child.kill();
    let _ = child.wait();
}

/// Kill the child and its whole process tree, then reap it.
#[cfg(windows)]
fn kill_tree(child: &mut std::process::Child) {
    use std::os::windows::process::CommandExt as _;
    use std::process::{Command, Stdio};

    // `taskkill /T` is how a Windows timeout reaches the children `cmd /C`
    // started; the flag keeps its own console from flashing.
    let _ = Command::new("taskkill")
        .arg("/T")
        .arg("/F")
        .arg("/PID")
        .arg(child.id().to_string())
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = child.kill();
    let _ = child.wait();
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

    /// A gate that prints far more than [`TAIL_BYTES`] still reports the right
    /// end of it, and the read back is bounded by the cap rather than the
    /// file's size.
    ///
    /// The check is structural, not timed: a capture written by hand is read
    /// through [`read_tail`] with the production cap, and the answer is the
    /// last 20 lines of a file the cap could not have held whole. The proof
    /// that nothing larger is read is the cap itself — `read_tail` seeks to
    /// `len - limit` — so the assertion is that the head of the output is
    /// absent from the tail while the end is exact.
    #[test]
    fn a_tail_read_is_bounded_by_the_cap_and_still_right() {
        let dir = TempDir::new();
        let capture = dir.path().join("capture.log");
        // ~1 MiB of numbered lines, sixteen times the read cap: line 1 is far
        // outside any 64 KiB tail, line 20000 is the last one.
        let mut text = String::with_capacity(1_100_000);
        for number in 1..=20_000 {
            text.push_str(&format!("line {number} padding padding padding\n"));
        }
        std::fs::write(&capture, &text).expect("capture");
        assert!(
            text.len() as u64 > TAIL_BYTES * 8,
            "the fixture must dwarf the cap to prove the read is bounded: {}",
            text.len()
        );

        let tail = read_tail(&capture, TAIL_BYTES);
        assert!(
            tail.len() as u64 <= TAIL_BYTES,
            "the read is capped at {TAIL_BYTES} bytes, got {}",
            tail.len()
        );
        let lines: Vec<&str> = tail.lines().collect();
        assert!(
            lines.len() > TAIL_LINES,
            "the cap leaves room for far more than {TAIL_LINES} lines, got {}",
            lines.len()
        );
        assert_eq!(tail_lines(&tail, TAIL_LINES), tail_lines(&text, TAIL_LINES));
        assert!(
            tail.trim_end()
                .ends_with("line 20000 padding padding padding"),
            "the end of the output survives: {:?}",
            &tail[tail.len().saturating_sub(60)..]
        );
        assert!(
            !tail.contains("line 1 padding"),
            "the head of a 1 MiB capture is not read back"
        );
    }

    /// A capture that cannot be opened is a sentence in the report, never an
    /// empty tail that reads like a silent command.
    #[test]
    fn an_unreadable_capture_is_a_message_not_silence() {
        let dir = TempDir::new();
        let missing = dir.path().join("gone.log");
        let tail = read_tail(&missing, TAIL_BYTES);
        assert!(
            tail.contains("could not be read back") && tail.contains("gone.log"),
            "the failure names itself and the file: {tail}"
        );
        assert!(!tail.is_empty());
    }

    #[test]
    fn one_shot_refuses_a_missing_working_directory() {
        let dir = TempDir::new();
        let mut gate = gate("true", dir.path(), 5_000);
        gate.cwd = PathBuf::from("missing");
        let error = run_once(&gate, dir.path()).expect_err("missing cwd");
        assert!(error.to_string().contains("working directory"), "{error}");
    }
}
