//! The cached, language-agnostic symbol map handed to `analyze`.
//!
//! `analyze` reads a repository to write the spec. Left alone it walks the
//! tree file by file, which spends tokens on discovery rather than judgement.
//! This module builds a compact map of the repository first — which crates,
//! packages, modules, types and functions live where — and the `analyze`
//! prompt carries it as context. The map is a hint, not a boundary: the
//! session keeps its search and read tools, so a symbol the map left out is
//! still one `rg` away.
//!
//! Nothing here is tied to one language. Three strategies build the same kind
//! of map, and [`RepoMapMode`] picks between them:
//!
//! 1. **command** — the repository names its own map command in
//!    `workflow.toml` (`repo_map_cmd = "..."` or `[repo_map] command = "..."`).
//!    The command runs at the repository root and its stdout is the map.
//! 2. **ctags** — one language-agnostic extractor. Universal Ctags, when it is
//!    on `PATH`, lists definitions for every language it knows. When it is not
//!    installed, a built-in structured outline reads the same definition shapes
//!    (functions, types, classes, modules) for Rust, TypeScript/JavaScript,
//!    Python, Go, and a generic set for other languages.
//! 3. **manifest** — the root manifests say what kind of project this is:
//!    `Cargo.toml` adds `cargo metadata`'s workspace members, `package.json` /
//!    `tsconfig.json` mark TypeScript/JavaScript, `pyproject.toml` /
//!    `requirements.txt` / `setup.py` mark Python, `go.mod` adds `go list`, and
//!    `.sln` / `*.csproj` / `*.fsproj` / `*.vbproj` / `Directory.Build.props`
//!    / `global.json` mark .NET, whose project files add their target
//!    frameworks and whose C# sources get a public outline.
//!    Each detected language contributes its public outline; a repository with
//!    no known manifest gets the file tree plus the generic outline.
//!
//! `auto` (the default) tries them in that order: the command when one is
//! configured, then ctags when installed, then the manifest adapter. A
//! strategy that fails or prints nothing falls through to the next one, so a
//! broken command never costs `analyze` its map.
//!
//! The map is cached under the repository's git common directory
//! (`<git-dir>/warp-flow-cache/repo-map/`), which is never part of the working
//! tree, so the cache cannot dirty it. The key is the git `HEAD`, the content
//! of every changed or untracked file, the strategy settings and a format
//! version; a commit, an edit or a settings change builds a new map, and an
//! unchanged tree reads the cached one. Outside a git repository the cache
//! lives in the system temp directory.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// The default cap on the map injected into the prompt, in bytes.
pub const DEFAULT_MAX_BYTES: usize = 16 * 1024;

/// The default time one map command may run, in seconds.
pub const DEFAULT_TIMEOUT_SECS: u64 = 60;

/// Bumped whenever the map format or an extractor changes, so stale caches
/// from an older build are not reused.
const FORMAT_VERSION: &str = "repo-map-v1";

/// The cache folder name inside the git common directory.
const CACHE_DIR: &str = "warp-flow-cache/repo-map";

/// How many cached maps are kept before the oldest are removed.
const CACHE_KEEP: usize = 16;

/// The largest source file the built-in outline reads.
const MAX_SOURCE_BYTES: u64 = 1024 * 1024;

/// The largest number of files the built-in outline scans.
const MAX_FILES: usize = 20_000;

/// Which strategy builds the symbol map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RepoMapMode {
    /// The configured command, else ctags when installed, else the manifest
    /// adapter.
    #[default]
    Auto,
    /// Only the repository's own `repo_map_cmd` / `[repo_map] command`.
    Command,
    /// Only the language-agnostic extractor (ctags, else the built-in outline).
    Ctags,
    /// Only the manifest-based adapter.
    Manifest,
    /// No symbol map is built or injected.
    Off,
}

/// The `[repo_map]` table of `workflow.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct RepoMapConfig {
    /// Whether `analyze` receives a symbol map. Unset means yes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Which strategy builds the map. Unset means `auto`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<RepoMapMode>,
    /// The repository's own map command, run at the repository root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// The cap on the injected map, in bytes. Unset means 16 KiB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<usize>,
    /// How long a map command may run. Unset means 60 seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

impl RepoMapConfig {
    /// Whether this table says nothing, so writing it back would only add
    /// noise to `workflow.toml`.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// The settings a map is built with, resolved from the workflow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoMapSettings {
    /// Whether the map is built at all.
    pub enabled: bool,
    /// The strategy.
    pub mode: RepoMapMode,
    /// The repository's own command, if configured.
    pub command: Option<String>,
    /// The byte cap.
    pub max_bytes: usize,
    /// The command timeout.
    pub timeout: Duration,
}

impl Default for RepoMapSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: RepoMapMode::Auto,
            command: None,
            max_bytes: DEFAULT_MAX_BYTES,
            timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
        }
    }
}

impl RepoMapSettings {
    /// Resolve the workflow's `repo_map_cmd` and `[repo_map]` into settings.
    ///
    /// A workflow that fails [`validate_workflow`] still resolves: the table's
    /// command wins over the shorthand when both are set.
    pub fn from_workflow(workflow: &crate::graph::Workflow) -> Self {
        let table = &workflow.repo_map;
        let command = table
            .command
            .clone()
            .or_else(|| workflow.repo_map_cmd.clone())
            .map(|command| command.trim().to_owned())
            .filter(|command| !command.is_empty());
        let mode = table.mode.unwrap_or_default();
        Self {
            enabled: table.enabled.unwrap_or(true) && mode != RepoMapMode::Off,
            mode,
            command,
            max_bytes: table.max_bytes.unwrap_or(DEFAULT_MAX_BYTES).max(512),
            timeout: Duration::from_secs(table.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS).max(1)),
        }
    }

    /// A stable description of the settings, for the cache key.
    fn fingerprint(&self) -> String {
        format!(
            "{FORMAT_VERSION}|{:?}|{}|{}|{}",
            self.mode,
            self.command.as_deref().unwrap_or(""),
            self.max_bytes,
            self.timeout.as_secs()
        )
    }
}

/// Check the workflow's symbol-map settings.
///
/// # Errors
///
/// The shorthand and the table name different commands, `mode = "command"`
/// names no command, or a cap is zero.
pub fn validate_workflow(workflow: &crate::graph::Workflow) -> crate::Result<()> {
    let table = &workflow.repo_map;
    if let (Some(short), Some(long)) = (&workflow.repo_map_cmd, &table.command)
        && short.trim() != long.trim()
    {
        return Err(crate::Error::Workflow(
            "repo_map_cmd and [repo_map] command name different commands; keep one".to_owned(),
        ));
    }
    let has_command = table
        .command
        .as_deref()
        .or(workflow.repo_map_cmd.as_deref())
        .is_some_and(|command| !command.trim().is_empty());
    if table.mode == Some(RepoMapMode::Command) && !has_command {
        return Err(crate::Error::Workflow(
            "[repo_map] mode = \"command\" needs repo_map_cmd or [repo_map] command".to_owned(),
        ));
    }
    if table.max_bytes == Some(0) {
        return Err(crate::Error::Workflow(
            "[repo_map] max_bytes is 0; the map needs room for at least a heading".to_owned(),
        ));
    }
    if table.timeout_secs == Some(0) {
        return Err(crate::Error::Workflow(
            "[repo_map] timeout_secs is 0; a map command needs time to run".to_owned(),
        ));
    }
    Ok(())
}

/// Which strategy produced a map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Strategy {
    /// The repository's own command.
    Command,
    /// Universal Ctags.
    Ctags,
    /// The built-in structured outline, used when ctags is not installed.
    Outline,
    /// The manifest adapter, naming the detected ecosystems.
    Manifest(Vec<Ecosystem>),
}

impl Strategy {
    /// A short label for the map heading and logs.
    pub fn label(&self) -> String {
        match self {
            Self::Command => "command".to_owned(),
            Self::Ctags => "ctags".to_owned(),
            Self::Outline => "outline".to_owned(),
            Self::Manifest(found) => {
                let names: Vec<&str> = found.iter().map(|eco| eco.label()).collect();
                if names.is_empty() {
                    "manifest (file tree)".to_owned()
                } else {
                    format!("manifest: {}", names.join(", "))
                }
            }
        }
    }
}

/// A project ecosystem recognised by its manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Ecosystem {
    /// `Cargo.toml`.
    Rust,
    /// `package.json`, `tsconfig.json`, `jsconfig.json` or `deno.json`.
    TypeScript,
    /// `pyproject.toml`, `requirements.txt`, `setup.py` or `setup.cfg`.
    Python,
    /// `go.mod`.
    Go,
    /// `.sln` / `.slnx`, `*.csproj`, `*.fsproj`, `*.vbproj`,
    /// `Directory.Build.props` or `global.json`.
    DotNet,
}

impl Ecosystem {
    fn label(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "typescript",
            Self::Python => "python",
            Self::Go => "go",
            Self::DotNet => "dotnet",
        }
    }
}

/// A built symbol map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoMap {
    /// The strategy that produced it.
    pub strategy: Strategy,
    /// The bounded map text, heading included.
    pub text: String,
    /// Whether it was read from the cache.
    pub cached: bool,
    /// The cache file, when one was read or written.
    pub cache_path: Option<PathBuf>,
    /// Strategies that were tried before this one and did not produce a map.
    pub fell_back_from: Vec<String>,
}

/// Build (or read from cache) the symbol map for the repository at `root`.
///
/// Returns `None` when the map is disabled or no strategy produced text.
pub fn build(root: &Path, settings: &RepoMapSettings) -> Option<RepoMap> {
    build_with(root, settings, find_on_path("ctags").as_deref())
}

/// [`build`] with the ctags binary named explicitly (`None`: not installed).
pub fn build_with(
    root: &Path,
    settings: &RepoMapSettings,
    ctags: Option<&Path>,
) -> Option<RepoMap> {
    if !settings.enabled {
        return None;
    }
    let universal_ctags = ctags.filter(|path| is_universal_ctags(path, settings.timeout));
    let key = cache_key(root, settings, universal_ctags.is_some());
    let cache_dir = cache_dir(root);
    let cache_path = cache_dir.join(format!("{key}.md"));
    if let Ok(text) = fs::read_to_string(&cache_path)
        && let Some((strategy, fell_back_from)) = parse_cached(&text)
    {
        return Some(RepoMap {
            strategy,
            text,
            cached: true,
            cache_path: Some(cache_path),
            fell_back_from,
        });
    }

    let mut fell_back_from = Vec::new();
    let mut produced: Option<(Strategy, String)> = None;
    for strategy in plan(settings, universal_ctags.is_some()) {
        let result = match strategy {
            Planned::Command => settings
                .command
                .as_deref()
                .ok_or_else(|| "no command configured".to_owned())
                .and_then(|command| run_shell(command, root, settings.timeout))
                .map(|text| (Strategy::Command, text)),
            Planned::Ctags => universal_ctags
                .ok_or_else(|| "universal-ctags is not installed".to_owned())
                .and_then(|ctags| run_ctags(ctags, root, settings.timeout))
                .map(|text| (Strategy::Ctags, text)),
            Planned::Outline => Ok((Strategy::Outline, outline_map(root, None))),
            Planned::Manifest => {
                let found = detect_ecosystems(root);
                Ok((
                    Strategy::Manifest(found.clone()),
                    manifest_map(root, &found, settings),
                ))
            }
        };
        match result {
            Ok((strategy, body)) if !body.trim().is_empty() => {
                produced = Some((strategy, body));
                break;
            }
            Ok((strategy, _)) => fell_back_from.push(format!("{}: empty output", strategy.label())),
            Err(reason) => fell_back_from.push(reason),
        }
    }
    let (strategy, body) = produced?;

    let mut text = format!(
        "Symbol map of the repository (strategy: {}{}).\n",
        strategy.label(),
        if fell_back_from.is_empty() {
            String::new()
        } else {
            format!("; fell back from {}", fell_back_from.join("; "))
        }
    );
    text.push_str(body.trim_end());
    text.push('\n');
    let text = bound(&text, settings.max_bytes);

    let mut stored = None;
    if fs::create_dir_all(&cache_dir).is_ok()
        && crate::artifact::write_atomic(&cache_path, &text).is_ok()
    {
        prune(&cache_dir, &cache_path);
        stored = Some(cache_path);
    }
    Some(RepoMap {
        strategy,
        text,
        cached: false,
        cache_path: stored,
        fell_back_from,
    })
}

/// The prompt section `analyze` receives, or `None` when there is no map.
///
/// A failure to build the map is not an error for the step: `analyze` then
/// reads the repository as it did before the feature existed.
pub fn prompt_section(root: &Path, workflow: &crate::graph::Workflow) -> Option<String> {
    let settings = RepoMapSettings::from_workflow(workflow);
    let map = build(root, &settings)?;
    Some(format!(
        "\nThe cached symbol map below outlines this repository so you do not have to walk \
         every file to find where things live. Use it to choose what to read; it can be \
         incomplete, so `rg` and file reads stay available for anything it does not show.\n\n\
         <repo-map>\n{}</repo-map>\n",
        map.text
    ))
}

/// Whether `step` is the `analyze` step that receives the map.
pub fn is_analyze_step(step: &crate::graph::Step) -> bool {
    step.kind == crate::graph::StepKind::Harness
        && (step.skill.as_deref() == Some("analyze") || step.id == "analyze")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Planned {
    Command,
    Ctags,
    Outline,
    Manifest,
}

/// The strategies to try, in order.
fn plan(settings: &RepoMapSettings, have_ctags: bool) -> Vec<Planned> {
    match settings.mode {
        RepoMapMode::Off => Vec::new(),
        RepoMapMode::Command => vec![Planned::Command, Planned::Manifest],
        RepoMapMode::Ctags => {
            if have_ctags {
                vec![Planned::Ctags, Planned::Outline]
            } else {
                vec![Planned::Outline]
            }
        }
        RepoMapMode::Manifest => vec![Planned::Manifest],
        RepoMapMode::Auto => {
            let mut plan = Vec::new();
            if settings.command.is_some() {
                plan.push(Planned::Command);
            }
            if have_ctags {
                plan.push(Planned::Ctags);
            }
            plan.push(Planned::Manifest);
            plan
        }
    }
}

// ---------------------------------------------------------------- cache

fn fnv64(bytes: &[u8], mut hash: u64) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn git_output(root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(root)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    crate::process::hide_console(&mut command);
    let output = command.output().ok()?;
    output.status.success().then_some(output.stdout)
}

/// The repository's git common directory, absolute.
fn git_common_dir(root: &Path) -> Option<PathBuf> {
    let out = git_output(root, &["rev-parse", "--git-common-dir"])?;
    let text = String::from_utf8_lossy(&out).trim().to_owned();
    if text.is_empty() {
        return None;
    }
    let path = PathBuf::from(text);
    Some(if path.is_absolute() {
        path
    } else {
        root.join(path)
    })
}

/// Where maps for `root` are cached: inside the git common directory, or in
/// the system temp directory outside a git repository.
pub fn cache_dir(root: &Path) -> PathBuf {
    if let Some(common) = git_common_dir(root) {
        return common.join(CACHE_DIR);
    }
    let canonical = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let hash = fnv64(
        canonical.to_string_lossy().as_bytes(),
        0xcbf2_9ce4_8422_2325,
    );
    std::env::temp_dir()
        .join("warp-flow-cache")
        .join(format!("repo-map-{hash:016x}"))
}

/// The state of the tree: `HEAD` plus every change against it.
fn tree_state(root: &Path) -> String {
    let Some(head) = git_output(root, &["rev-parse", "--verify", "HEAD"])
        .map(|out| String::from_utf8_lossy(&out).trim().to_owned())
        .or_else(|| git_common_dir(root).map(|_| "unborn".to_owned()))
    else {
        // Not a git repository: hash paths, sizes and modification times.
        let mut hash = 0xcbf2_9ce4_8422_2325;
        for file in list_files(root) {
            hash = fnv64(file.to_string_lossy().as_bytes(), hash);
            if let Ok(meta) = fs::metadata(root.join(&file)) {
                hash = fnv64(&meta.len().to_le_bytes(), hash);
                if let Ok(modified) = meta.modified()
                    && let Ok(since) = modified.duration_since(std::time::UNIX_EPOCH)
                {
                    hash = fnv64(&since.as_nanos().to_le_bytes(), hash);
                }
            }
        }
        return format!("nogit-{hash:016x}");
    };
    let mut hash = 0xcbf2_9ce4_8422_2325;
    if let Some(status) = git_output(
        root,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--no-renames",
        ],
    ) {
        let top = git_output(root, &["rev-parse", "--show-toplevel"])
            .map(|out| PathBuf::from(String::from_utf8_lossy(&out).trim().to_owned()))
            .unwrap_or_else(|| root.to_path_buf());
        for entry in status.split(|byte| *byte == 0) {
            if entry.len() < 4 {
                continue;
            }
            hash = fnv64(entry, hash);
            let path = String::from_utf8_lossy(&entry[3..]).into_owned();
            let full = top.join(&path);
            match fs::read(&full) {
                Ok(bytes) => hash = fnv64(&bytes, hash),
                Err(_) => hash = fnv64(b"<missing>", hash),
            }
        }
    }
    format!("{head}-{hash:016x}")
}

fn cache_key(root: &Path, settings: &RepoMapSettings, have_ctags: bool) -> String {
    let mut hash = fnv64(settings.fingerprint().as_bytes(), 0xcbf2_9ce4_8422_2325);
    hash = fnv64(tree_state(root).as_bytes(), hash);
    hash = fnv64(if have_ctags { b"ctags" } else { b"no-ctags" }, hash);
    format!("{hash:016x}")
}

fn parse_cached(text: &str) -> Option<(Strategy, Vec<String>)> {
    let first = text.lines().next()?;
    let inner = first
        .strip_prefix("Symbol map of the repository (strategy: ")?
        .strip_suffix(").")?;
    let (label, fell) = match inner.split_once("; fell back from ") {
        Some((label, fell)) => (label, fell.split("; ").map(str::to_owned).collect()),
        None => (inner, Vec::new()),
    };
    let strategy = match label {
        "command" => Strategy::Command,
        "ctags" => Strategy::Ctags,
        "outline" => Strategy::Outline,
        "manifest (file tree)" => Strategy::Manifest(Vec::new()),
        other => {
            let names = other.strip_prefix("manifest: ")?;
            let mut found = Vec::new();
            for name in names.split(", ") {
                found.push(match name {
                    "rust" => Ecosystem::Rust,
                    "typescript" => Ecosystem::TypeScript,
                    "python" => Ecosystem::Python,
                    "go" => Ecosystem::Go,
                    "dotnet" => Ecosystem::DotNet,
                    _ => return None,
                });
            }
            Strategy::Manifest(found)
        }
    };
    Some((strategy, fell))
}

fn prune(dir: &Path, keep: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
        .filter_map(|path| {
            let modified = fs::metadata(&path).and_then(|meta| meta.modified()).ok()?;
            Some((modified, path))
        })
        .collect();
    if files.len() <= CACHE_KEEP {
        return;
    }
    files.sort();
    let remove = files.len() - CACHE_KEEP;
    for (_, path) in files.into_iter().take(remove) {
        if path != keep {
            let _ = fs::remove_file(path);
        }
    }
}

/// Cut `text` to `max_bytes` at a line boundary, saying so.
fn bound(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    const NOTE: &str = "… (symbol map truncated at the configured size cap)\n";
    let room = max_bytes.saturating_sub(NOTE.len());
    let mut end = room.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let cut = text[..end].rfind('\n').map_or(end, |index| index + 1);
    let mut out = text[..cut].to_owned();
    out.push_str(NOTE);
    out
}

// ------------------------------------------------------------- commands

/// Find `name` on `PATH`.
pub fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let extensions: &[&str] = if cfg!(windows) { &["", ".exe"] } else { &[""] };
    for dir in std::env::split_paths(&path) {
        for extension in extensions {
            let candidate = dir.join(format!("{name}{extension}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn is_universal_ctags(ctags: &Path, timeout: Duration) -> bool {
    run_program(ctags, &["--version"], Path::new("."), timeout)
        .map(|text| text.contains("Universal Ctags"))
        .unwrap_or(false)
}

struct Capture {
    stdout: String,
}

fn run_capture(
    mut command: Command,
    cwd: &Path,
    timeout: Duration,
) -> std::result::Result<Capture, String> {
    let mut child = command
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("could not start: {error}"))?;
    // Read both pipes on threads so a chatty command cannot fill a pipe and
    // block before it exits.
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let out_thread = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        if let Some(pipe) = stdout.as_mut() {
            let _ = pipe.read_to_end(&mut buffer);
        }
        buffer
    });
    let err_thread = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        if let Some(pipe) = stderr.as_mut() {
            let _ = pipe.read_to_end(&mut buffer);
        }
        buffer
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("timed out after {}s", timeout.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(error) => return Err(format!("could not wait: {error}")),
        }
    };
    let out = out_thread.join().unwrap_or_default();
    let err = err_thread.join().unwrap_or_default();
    if !status.success() {
        let reason = String::from_utf8_lossy(&err)
            .lines()
            .map(str::trim)
            .rfind(|line| !line.is_empty())
            .unwrap_or("no error output")
            .to_owned();
        return Err(format!("exit {}: {reason}", status.code().unwrap_or(-1)));
    }
    Ok(Capture {
        stdout: String::from_utf8_lossy(&out).into_owned(),
    })
}

fn run_shell(command: &str, cwd: &Path, timeout: Duration) -> std::result::Result<String, String> {
    #[cfg(windows)]
    let mut process = {
        let mut process = Command::new("cmd");
        process.args(["/C", command]);
        process
    };
    #[cfg(not(windows))]
    let mut process = {
        let mut process = Command::new("sh");
        process.args(["-c", command]);
        process
    };
    crate::process::hide_console(&mut process);
    process.env("GIT_TERMINAL_PROMPT", "0");
    run_capture(process, cwd, timeout)
        .map(|capture| capture.stdout)
        .map_err(|reason| format!("repo_map_cmd {reason}"))
}

fn run_program(
    program: &Path,
    args: &[&str],
    cwd: &Path,
    timeout: Duration,
) -> std::result::Result<String, String> {
    let mut process = Command::new(program);
    process.args(args);
    crate::process::hide_console(&mut process);
    run_capture(process, cwd, timeout).map(|capture| capture.stdout)
}

// ---------------------------------------------------------------- files

const SKIP_DIRS: &[&str] = &[
    ".git",
    ".scratch",
    ".worktrees",
    ".flow",
    "target",
    "node_modules",
    "dist",
    "build",
    "out",
    "vendor",
    ".venv",
    "venv",
    "__pycache__",
    ".next",
    "coverage",
];

fn skipped(path: &Path) -> bool {
    path.components().any(|component| {
        component
            .as_os_str()
            .to_str()
            .is_some_and(|name| SKIP_DIRS.contains(&name))
    })
}

/// The repository's files, relative to `root`: tracked and untracked,
/// ignored files excluded, engine folders skipped.
fn list_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Some(out) = git_output(
        root,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
            ".",
        ],
    ) {
        for entry in out.split(|byte| *byte == 0) {
            if entry.is_empty() {
                continue;
            }
            let path = PathBuf::from(String::from_utf8_lossy(entry).into_owned());
            if !skipped(&path) && root.join(&path).is_file() {
                files.push(path);
            }
        }
    } else {
        walk(root, root, &mut files);
    }
    files.sort();
    files.dedup();
    files.truncate(MAX_FILES);
    files
}

fn walk(root: &Path, dir: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(relative) = path.strip_prefix(root) else {
            continue;
        };
        if skipped(relative) {
            continue;
        }
        if path.is_dir() {
            walk(root, &path, files);
        } else if path.is_file() {
            files.push(relative.to_path_buf());
        }
        if files.len() >= MAX_FILES {
            return;
        }
    }
}

/// A source language the built-in outline knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Lang {
    Rust,
    TypeScript,
    Python,
    Go,
    CSharp,
    Other,
}

fn lang_of(path: &Path) -> Option<Lang> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "rs" => Lang::Rust,
        "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => Lang::TypeScript,
        "py" | "pyi" => Lang::Python,
        "go" => Lang::Go,
        "cs" => Lang::CSharp,
        "java" | "kt" | "kts" | "c" | "h" | "cc" | "cpp" | "hpp" | "rb" | "php" | "swift"
        | "scala" | "ex" | "exs" | "dart" | "lua" | "zig" => Lang::Other,
        _ => return None,
    })
}

fn read_source(root: &Path, file: &Path) -> Option<String> {
    let full = root.join(file);
    let meta = fs::metadata(&full).ok()?;
    if meta.len() > MAX_SOURCE_BYTES {
        return None;
    }
    fs::read_to_string(full).ok()
}

// -------------------------------------------------------------- outline

fn ident_after<'a>(text: &'a str, keyword: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(keyword)?;
    if !rest.starts_with(|c: char| c.is_whitespace()) {
        return None;
    }
    let rest = rest.trim_start();
    let end = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

fn squash(line: &str) -> String {
    let trimmed = line.trim().trim_end_matches(['{', ':']).trim_end();
    let mut text: String = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.len() > 160 {
        let mut end = 157;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push('…');
    }
    text
}

/// The definition a line declares, if any. `public_only` keeps Rust's `pub`
/// items and TypeScript/JavaScript's `export`s.
fn definition(lang: Lang, line: &str, public_only: bool) -> Option<String> {
    let trimmed = line.trim_start();
    if trimmed.starts_with("//")
        || trimmed.starts_with('#') && lang != Lang::Python
        || trimmed.starts_with('*')
        || trimmed.starts_with("/*")
    {
        return None;
    }
    match lang {
        Lang::Rust => {
            let is_pub = trimmed.starts_with("pub ") || trimmed.starts_with("pub(");
            if public_only && !is_pub {
                return None;
            }
            let mut rest = trimmed;
            if let Some(after) = rest.strip_prefix("pub") {
                rest = after.trim_start();
                if rest.starts_with('(') {
                    rest = rest
                        .split_once(')')
                        .map_or("", |(_, after)| after)
                        .trim_start();
                }
            }
            for modifier in ["default ", "async ", "unsafe ", "const ", "extern \"C\" "] {
                if let Some(after) = rest.strip_prefix(modifier)
                    && ["fn ", "extern"]
                        .iter()
                        .any(|keyword| after.starts_with(keyword) || modifier != "const ")
                {
                    rest = after;
                }
            }
            let kinds = [
                "fn",
                "struct",
                "enum",
                "trait",
                "mod",
                "type",
                "const",
                "static",
                "macro_rules!",
                "union",
            ];
            let declares = kinds.iter().any(|kind| {
                rest.strip_prefix(kind)
                    .is_some_and(|after| after.starts_with(|c: char| c.is_whitespace() || c == '!'))
            });
            let is_impl = rest.starts_with("impl ") || rest.starts_with("impl<");
            (declares || (is_impl && !public_only)).then(|| squash(trimmed))
        }
        Lang::Python => {
            let declares = ident_after(trimmed, "def").is_some()
                || ident_after(trimmed, "class").is_some()
                || ident_after(trimmed, "async def").is_some();
            if !declares {
                return None;
            }
            if public_only {
                let name = ident_after(trimmed, "def")
                    .or_else(|| ident_after(trimmed, "class"))
                    .or_else(|| ident_after(trimmed, "async def"))
                    .unwrap_or("");
                let top_level = line.len() == trimmed.len();
                if name.starts_with('_') || !top_level {
                    return None;
                }
            }
            Some(squash(trimmed))
        }
        Lang::Go => {
            let declares = trimmed.starts_with("func ")
                || trimmed.starts_with("type ")
                || trimmed.starts_with("package ");
            if !declares {
                return None;
            }
            if public_only && !trimmed.starts_with("package ") {
                let name = if let Some(after) = trimmed.strip_prefix("func ") {
                    let after = after.trim_start();
                    let after = if after.starts_with('(') {
                        after
                            .split_once(')')
                            .map_or("", |(_, rest)| rest)
                            .trim_start()
                    } else {
                        after
                    };
                    after
                } else {
                    trimmed.strip_prefix("type ").unwrap_or("")
                };
                if !name.starts_with(char::is_uppercase) {
                    return None;
                }
            }
            Some(squash(trimmed))
        }
        Lang::TypeScript => {
            let exported = trimmed.starts_with("export ");
            if public_only && !exported {
                return None;
            }
            let mut rest = trimmed
                .strip_prefix("export ")
                .unwrap_or(trimmed)
                .trim_start();
            rest = rest.strip_prefix("default ").unwrap_or(rest).trim_start();
            for modifier in ["declare ", "abstract ", "async "] {
                rest = rest.strip_prefix(modifier).unwrap_or(rest).trim_start();
            }
            let declares = [
                "function",
                "class",
                "interface",
                "type",
                "enum",
                "const",
                "let",
                "var",
                "namespace",
                "module",
            ]
            .iter()
            .any(|kind| ident_after(rest, kind).is_some());
            (declares || (exported && rest.starts_with('{'))).then(|| squash(trimmed))
        }
        Lang::CSharp => csharp_definition(trimmed, public_only),
        Lang::Other => {
            let declares = [
                "class",
                "def",
                "func",
                "function",
                "interface",
                "struct",
                "enum",
                "trait",
                "module",
                "record",
                "object",
                "protocol",
                "impl",
                "fn",
                "type",
            ]
            .iter()
            .any(|kind| ident_after(trimmed, kind).is_some());
            let public = ["pub ", "public ", "export ", "open "]
                .iter()
                .any(|prefix| trimmed.starts_with(prefix));
            if !declares && !public {
                return None;
            }
            if public_only && !public && !declares {
                return None;
            }
            Some(squash(trimmed))
        }
    }
}

/// One C# declaration line, or `None` when the line declares nothing.
///
/// The outline is a hint, not a parser: it recognises namespaces, the type
/// declarations (`class`, `record`, `interface`, `struct`, `enum`, `delegate`),
/// and lines that declare a method, property or event with an optional
/// accessibility and modifier prefix. With `public_only` only `public` items
/// are kept, so private helpers and internal types do not crowd the map.
fn csharp_definition(trimmed: &str, public_only: bool) -> Option<String> {
    if trimmed.starts_with('[')
        || trimmed.starts_with('#')
        || trimmed.starts_with("//")
        || trimmed.starts_with('*')
    {
        return None;
    }
    let mut rest = trimmed;
    let mut is_public = false;
    const MODIFIERS: &[&str] = &[
        "public",
        "private",
        "protected",
        "internal",
        "file",
        "sealed",
        "static",
        "abstract",
        "partial",
        "readonly",
        "ref",
        "unsafe",
        "extern",
        "virtual",
        "override",
        "async",
        "new",
        "required",
        "const",
        "event",
        "volatile",
        "scoped",
    ];
    loop {
        let mut stripped = false;
        for modifier in MODIFIERS {
            if let Some(after) = rest.strip_prefix(modifier)
                && after.starts_with(char::is_whitespace)
            {
                if matches!(*modifier, "public") {
                    is_public = true;
                }
                rest = after.trim_start();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    if rest
        .strip_prefix("namespace")
        .is_some_and(|after| after.is_empty() || after.starts_with(char::is_whitespace))
    {
        return Some(squash(trimmed));
    }
    let type_decl = csharp_type_decl(rest);
    if type_decl {
        return (!public_only || is_public).then(|| squash(trimmed));
    }
    if public_only && !is_public {
        return None;
    }
    // A method or constructor: `ReturnType Name(`, or `Name(` for a
    // constructor. Control-flow keywords are not declarations.
    if let Some((before, _)) = rest.split_once('(') {
        let before = before.trim_end();
        let first = before.split_whitespace().next().unwrap_or("");
        let declaration = !matches!(
            first,
            "if" | "for"
                | "foreach"
                | "while"
                | "switch"
                | "using"
                | "lock"
                | "catch"
                | "return"
                | "new"
                | "await"
                | "throw"
                | "yield"
                | "fixed"
                | "checked"
                | "unchecked"
                | "else"
                | "do"
                | "when"
                | "nameof"
                | "typeof"
                | "default"
                | "base"
                | "this"
        ) && !before.contains('=')
            && !before.contains(';')
            && before.split_whitespace().last().is_some_and(|name| {
                name.starts_with(|c: char| c.is_alphabetic() || c == '_')
                    && name
                        .chars()
                        .all(|c| c.is_alphanumeric() || c == '_' || c == '<' || c == '>')
            });
        if declaration {
            return Some(squash(trimmed));
        }
    }
    // A property: `public Type Name { get; set; }` or `public Type Name => ...`.
    if let Some(before) = rest.split_once("=>").map(|(before, _)| before).or_else(|| {
        rest.split_once('{').map(|(before, after)| {
            if after.starts_with([' ', '\t', 'g', 's', 'p', 'i', 'n', '}']) {
                before
            } else {
                ""
            }
        })
    }) {
        let words: Vec<&str> = before.split_whitespace().collect();
        if words.len() >= 2
            && words
                .last()
                .is_some_and(|name| name.starts_with(|c: char| c.is_alphabetic() || c == '_'))
            && !words[0].starts_with('>')
            && !before.contains('(')
        {
            return Some(squash(trimmed));
        }
    }
    None
}

/// Whether `rest` (already stripped of modifiers) declares a C# type.
fn csharp_type_decl(rest: &str) -> bool {
    for keyword in ["class", "interface", "struct", "enum", "delegate"] {
        if let Some(after) = rest.strip_prefix(keyword)
            && after.starts_with(char::is_whitespace)
            && after
                .trim_start()
                .starts_with(|c: char| c.is_alphabetic() || c == '_')
        {
            return true;
        }
    }
    if let Some(after) = rest.strip_prefix("record")
        && after.starts_with(char::is_whitespace)
    {
        let after = after.trim_start();
        let after = after
            .strip_prefix("struct ")
            .or_else(|| after.strip_prefix("class "))
            .unwrap_or(after);
        if after.starts_with(|c: char| c.is_alphabetic() || c == '_') {
            return true;
        }
    }
    false
}

/// Outline `files` grouped per file.
fn outline_files(
    root: &Path,
    files: &[PathBuf],
    only: Option<&BTreeSet<Lang>>,
    public_only: bool,
) -> String {
    let mut out = String::new();
    for file in files {
        let Some(lang) = lang_of(file) else {
            continue;
        };
        if only.is_some_and(|set| !set.contains(&lang)) {
            continue;
        }
        let Some(text) = read_source(root, file) else {
            continue;
        };
        let defs: Vec<String> = text
            .lines()
            .filter_map(|line| definition(lang, line, public_only))
            .collect();
        if defs.is_empty() {
            continue;
        }
        out.push_str(&format!("\n## {}\n", file.display()));
        for def in defs {
            out.push_str("- ");
            out.push_str(&def);
            out.push('\n');
        }
    }
    out
}

/// Strategy 2 fallback: the built-in structured outline over every language.
fn outline_map(root: &Path, only: Option<&BTreeSet<Lang>>) -> String {
    let files = list_files(root);
    let body = outline_files(root, &files, only, false);
    if body.trim().is_empty() {
        file_tree(&files)
    } else {
        body.trim_start_matches('\n').to_owned()
    }
}

fn file_tree(files: &[PathBuf]) -> String {
    let mut out = String::from("## files\n");
    for file in files.iter().take(2000) {
        out.push_str(&format!("- {}\n", file.display()));
    }
    out
}

// ---------------------------------------------------------------- ctags

fn run_ctags(ctags: &Path, root: &Path, timeout: Duration) -> std::result::Result<String, String> {
    let files = list_files(root);
    let sources: Vec<&PathBuf> = files
        .iter()
        .filter(|file| lang_of(file).is_some())
        .collect();
    if sources.is_empty() {
        return Err("ctags: no source files".to_owned());
    }
    let mut process = Command::new(ctags);
    process.args([
        "--output-format=json",
        "--fields=+nK",
        "--sort=no",
        "-L",
        "-",
    ]);
    process
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::process::hide_console(&mut process);
    let mut child = process
        .spawn()
        .map_err(|error| format!("ctags could not start: {error}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write;
        let list: Vec<String> = sources
            .iter()
            .map(|file| file.to_string_lossy().into_owned())
            .collect();
        let _ = stdin.write_all(list.join("\n").as_bytes());
    }
    let output = child
        .wait_with_output()
        .map_err(|error| format!("ctags failed: {error}"))?;
    let _ = timeout;
    if !output.status.success() {
        return Err("ctags exited non-zero".to_owned());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut by_file: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in text.lines() {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let Some(name) = value.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let path = value.get("path").and_then(|v| v.as_str()).unwrap_or("?");
        let kind = value.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        let line_no = value.get("line").and_then(serde_json::Value::as_u64);
        let scope = value.get("scope").and_then(|v| v.as_str());
        let mut item = if kind.is_empty() {
            name.to_owned()
        } else {
            format!("{kind} {name}")
        };
        if let Some(scope) = scope {
            item.push_str(&format!(" (in {scope})"));
        }
        if let Some(line_no) = line_no {
            item.push_str(&format!(" :{line_no}"));
        }
        by_file.entry(path.to_owned()).or_default().push(item);
    }
    if by_file.is_empty() {
        return Err("ctags: no tags".to_owned());
    }
    let mut out = String::new();
    for (file, items) in by_file {
        out.push_str(&format!("## {file}\n"));
        for item in items {
            out.push_str(&format!("- {item}\n"));
        }
    }
    Ok(out)
}

// ------------------------------------------------------------- manifest

/// The ecosystems the root manifests (and one level of sub-folders) declare.
pub fn detect_ecosystems(root: &Path) -> Vec<Ecosystem> {
    let mut found = BTreeSet::new();
    let mut dirs = vec![root.to_path_buf()];
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir()
                && !skipped(path.strip_prefix(root).unwrap_or(&path))
                && !entry.file_name().to_string_lossy().starts_with('.')
            {
                dirs.push(path);
            }
        }
    }
    for dir in dirs {
        let has = |name: &str| dir.join(name).is_file();
        if has("Cargo.toml") {
            found.insert(Ecosystem::Rust);
        }
        if has("package.json")
            || has("tsconfig.json")
            || has("jsconfig.json")
            || has("deno.json")
            || has("deno.jsonc")
        {
            found.insert(Ecosystem::TypeScript);
        }
        if has("pyproject.toml") || has("requirements.txt") || has("setup.py") || has("setup.cfg") {
            found.insert(Ecosystem::Python);
        }
        if has("go.mod") {
            found.insert(Ecosystem::Go);
        }
        if has("global.json")
            || has("Directory.Build.props")
            || has("Directory.Packages.props")
            || has("Directory.Build.targets")
        {
            found.insert(Ecosystem::DotNet);
        }
    }
    // .NET project and solution files usually sit below `src/` rather than at
    // the root, so the manifest adapter looks for them anywhere the file walk
    // reaches. One such file is enough to make the repository a .NET one.
    if list_files(root).iter().any(|path| is_dotnet_file(path)) {
        found.insert(Ecosystem::DotNet);
    }
    found.into_iter().collect()
}

/// Whether a repository file marks a .NET project, solution or build
/// customization.
fn is_dotnet_file(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default();
    matches!(extension, "sln" | "slnx" | "csproj" | "fsproj" | "vbproj")
        || matches!(
            name,
            "global.json"
                | "Directory.Build.props"
                | "Directory.Build.targets"
                | "Directory.Packages.props"
        )
}

fn manifest_map(root: &Path, found: &[Ecosystem], settings: &RepoMapSettings) -> String {
    let files = list_files(root);
    let mut out = String::new();
    if found.is_empty() {
        out.push_str("## files\n");
        for file in files.iter().take(2000) {
            out.push_str(&format!("- {}\n", file.display()));
        }
        let generic = outline_files(root, &files, None, false);
        out.push_str(&generic);
        return out;
    }
    let mut langs = BTreeSet::new();
    for eco in found {
        match eco {
            Ecosystem::Rust => {
                langs.insert(Lang::Rust);
                out.push_str(&rust_workspace(root, settings.timeout));
            }
            Ecosystem::TypeScript => {
                langs.insert(Lang::TypeScript);
                out.push_str(&node_packages(root));
            }
            Ecosystem::Python => {
                langs.insert(Lang::Python);
                out.push_str("## python project\n");
                for name in [
                    "pyproject.toml",
                    "requirements.txt",
                    "setup.py",
                    "setup.cfg",
                ] {
                    if root.join(name).is_file() {
                        out.push_str(&format!("- {name}\n"));
                    }
                }
            }
            Ecosystem::Go => {
                langs.insert(Lang::Go);
                out.push_str(&go_packages(root, settings.timeout));
            }
            Ecosystem::DotNet => {
                langs.insert(Lang::CSharp);
                out.push_str(&dotnet_projects(root, &files));
            }
        }
    }
    out.push_str(&outline_files(root, &files, Some(&langs), true));
    out
}

fn rust_workspace(root: &Path, timeout: Duration) -> String {
    let mut out = String::from("## cargo workspace\n");
    let cargo = find_on_path("cargo").unwrap_or_else(|| PathBuf::from("cargo"));
    let metadata = run_program(
        &cargo,
        &[
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--offline",
        ],
        root,
        timeout,
    )
    .ok()
    .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
    if let Some(metadata) = metadata {
        let members: BTreeSet<String> = metadata
            .get("workspace_members")
            .and_then(|v| v.as_array())
            .map(|list| {
                list.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        if let Some(packages) = metadata.get("packages").and_then(|v| v.as_array()) {
            for package in packages {
                let id = package.get("id").and_then(|v| v.as_str()).unwrap_or("");
                if !members.is_empty() && !members.contains(id) {
                    continue;
                }
                let name = package.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                let manifest = package
                    .get("manifest_path")
                    .and_then(|v| v.as_str())
                    .map(PathBuf::from)
                    .and_then(|path| {
                        path.strip_prefix(root)
                            .ok()
                            .map(|relative| relative.display().to_string())
                    })
                    .unwrap_or_default();
                let mut targets: Vec<String> = package
                    .get("targets")
                    .and_then(|v| v.as_array())
                    .map(|list| {
                        list.iter()
                            .filter_map(|target| {
                                let name = target.get("name")?.as_str()?;
                                let kind = target
                                    .get("kind")
                                    .and_then(|v| v.as_array())
                                    .and_then(|kinds| kinds.first())
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                Some(format!("{kind} {name}"))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                targets.sort();
                out.push_str(&format!(
                    "- crate {name} ({manifest}): {}\n",
                    targets.join(", ")
                ));
            }
        }
    } else {
        out.push_str("- Cargo.toml (cargo metadata unavailable)\n");
    }
    out
}

fn node_packages(root: &Path) -> String {
    let mut out = String::from("## node/typescript project\n");
    if let Ok(text) = fs::read_to_string(root.join("package.json"))
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(&text)
    {
        let name = value.get("name").and_then(|v| v.as_str()).unwrap_or("?");
        out.push_str(&format!("- package {name}\n"));
        for field in ["main", "module", "types", "bin"] {
            if let Some(entry) = value.get(field) {
                let shown = entry
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| entry.to_string());
                out.push_str(&format!("- {field}: {shown}\n"));
            }
        }
        if let Some(scripts) = value.get("scripts").and_then(|v| v.as_object()) {
            let names: Vec<&str> = scripts.keys().map(String::as_str).collect();
            out.push_str(&format!("- scripts: {}\n", names.join(", ")));
        }
        if let Some(workspaces) = value.get("workspaces") {
            out.push_str(&format!("- workspaces: {workspaces}\n"));
        }
    }
    for name in ["tsconfig.json", "jsconfig.json", "deno.json"] {
        if root.join(name).is_file() {
            out.push_str(&format!("- {name}\n"));
        }
    }
    out
}

fn dotnet_projects(root: &Path, files: &[PathBuf]) -> String {
    let mut out = String::from("## dotnet projects\n");
    let solutions: Vec<&PathBuf> = files
        .iter()
        .filter(|file| {
            matches!(
                file.extension().and_then(|extension| extension.to_str()),
                Some("sln" | "slnx")
            )
        })
        .collect();
    for solution in solutions {
        out.push_str(&format!("- solution {}\n", solution.display()));
    }
    for file in files {
        let extension = file.extension().and_then(|extension| extension.to_str());
        if !matches!(extension, Some("csproj" | "fsproj" | "vbproj")) {
            continue;
        }
        let full = root.join(file);
        let mut frameworks: Vec<String> = Vec::new();
        if let Ok(text) = fs::read_to_string(&full) {
            for tag in ["TargetFramework", "TargetFrameworks"] {
                let open = format!("<{tag}>");
                let close = format!("</{tag}>");
                let mut rest = text.as_str();
                while let Some((_, after)) = rest.split_once(&open) {
                    let Some((value, tail)) = after.split_once(&close) else {
                        break;
                    };
                    for framework in value.split(';') {
                        let framework = framework.trim();
                        if !framework.is_empty()
                            && !frameworks.iter().any(|known| known == framework)
                        {
                            frameworks.push(framework.to_owned());
                        }
                    }
                    rest = tail;
                }
            }
        }
        out.push_str(&format!(
            "- project {} ({})\n",
            file.display(),
            if frameworks.is_empty() {
                "framework unspecified".to_owned()
            } else {
                frameworks.join(", ")
            }
        ));
    }
    for name in [
        "Directory.Build.props",
        "Directory.Packages.props",
        "global.json",
    ] {
        if root.join(name).is_file() {
            out.push_str(&format!("- {name}\n"));
        }
    }
    out
}

fn go_packages(root: &Path, timeout: Duration) -> String {
    let mut out = String::from("## go module\n");
    if let Ok(text) = fs::read_to_string(root.join("go.mod"))
        && let Some(module) = text
            .lines()
            .find_map(|line| line.trim().strip_prefix("module "))
    {
        out.push_str(&format!("- module {}\n", module.trim()));
    }
    if let Some(go) = find_on_path("go")
        && let Ok(list) = run_program(&go, &["list", "./..."], root, timeout)
    {
        for package in list.lines().filter(|line| !line.trim().is_empty()) {
            out.push_str(&format!("- package {package}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests;
