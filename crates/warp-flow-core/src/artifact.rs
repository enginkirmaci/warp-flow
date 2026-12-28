//! The issue folder protocol: markdown is the durable state between steps.
//!
//! The tracker folder is the only durable interface between steps (ADR-0009).
//! This module reads and writes the shapes the engine needs:
//!
//! - [`FrontMatter`], the ordered `key: value` block between `---` fences at
//!   the top of a document;
//! - [`Document`], front matter plus an untouched body;
//! - [`Issue`], the folder of numbered task files under `issues/`;
//! - [`Task`], one task file with its title, status, category and blockers.
//!
//! Task files use the tracker's bold lines (`**Status:** ready-for-agent`)
//! rather than front matter, so they are parsed as markdown. Front matter is
//! reserved for `run.md`, `questions/<NN>.md` and `repairs/<NN>.md`.

use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

use crate::{Error, Result};

/// The field a task's worktree branch is recorded on.
const BRANCH_KEY: &str = "Branch";

/// The field a task's worktree base commit is recorded on.
const BASE_KEY: &str = "Base";

/// The field the merge commit that landed a task is recorded on.
const MERGED_KEY: &str = "Merged";

/// The field a PR-mode task's pull request is recorded on (ADR-0035).
const PR_KEY: &str = "PR";

/// The field the engine's skip disposition is recorded on.
const SKIPPED_KEY: &str = "Skipped";

/// The longest skip reason kept in a task file or record, in characters.
pub const MAX_SKIP_REASON_CHARS: usize = 280;

/// Sanitize a person's skip reason for the task file and the run record.
///
/// Control characters and line breaks become spaces, whitespace runs collapse
/// to one space, table pipes become slashes so the reason cannot break a
/// markdown table, and the result is bounded to [`MAX_SKIP_REASON_CHARS`]
/// characters. A blank reason is `None`.
pub fn sanitize_skip_reason(raw: &str) -> Option<String> {
    let mut cleaned = String::new();
    let mut last_space = true;
    for character in raw.chars() {
        let character = if character.is_control() || character.is_whitespace() {
            ' '
        } else if character == '|' {
            '/'
        } else {
            character
        };
        if character == ' ' {
            if last_space {
                continue;
            }
            last_space = true;
        } else {
            last_space = false;
        }
        cleaned.push(character);
    }
    let mut cleaned = cleaned.trim().to_owned();
    if cleaned.chars().count() > MAX_SKIP_REASON_CHARS {
        let mut bounded: String = cleaned.chars().take(MAX_SKIP_REASON_CHARS - 1).collect();
        bounded.push('…');
        cleaned = bounded;
    }
    (!cleaned.is_empty()).then_some(cleaned)
}

/// The names a `Status:` line may carry, for error messages.
const STATUS_NAMES: &str =
    "needs-triage, needs-info, ready-for-agent, ready-for-human, wontfix, resolved";

/// The state of a task, exactly as the tracker writes it on its `Status:` line.
///
/// `Resolved` is the only closed state: a `wontfix` task is still open, and a
/// run never starts tasks that depend on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    /// Waiting for triage by a person.
    NeedsTriage,
    /// Waiting on more information from a person.
    NeedsInfo,
    /// Ready for an agent to pick up.
    ReadyForAgent,
    /// Ready for a person to pick up.
    ReadyForHuman,
    /// Deliberately not going to be done.
    Wontfix,
    /// Closed: the task's work has landed.
    Resolved,
}

impl Status {
    /// The exact string the task file records.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NeedsTriage => "needs-triage",
            Self::NeedsInfo => "needs-info",
            Self::ReadyForAgent => "ready-for-agent",
            Self::ReadyForHuman => "ready-for-human",
            Self::Wontfix => "wontfix",
            Self::Resolved => "resolved",
        }
    }

    /// Whether the task is closed, which is the only state that unblocks work.
    pub fn is_resolved(self) -> bool {
        self == Self::Resolved
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Status {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        match text {
            "needs-triage" => Ok(Self::NeedsTriage),
            "needs-info" => Ok(Self::NeedsInfo),
            "ready-for-agent" => Ok(Self::ReadyForAgent),
            "ready-for-human" => Ok(Self::ReadyForHuman),
            "wontfix" => Ok(Self::Wontfix),
            "resolved" => Ok(Self::Resolved),
            other => Err(Error::malformed(
                "task status",
                format!("unknown status `{other}`; expected one of {STATUS_NAMES}"),
            )),
        }
    }
}

/// The pull request a PR-mode merge opened for a task (ADR-0035).
///
/// The line is `**PR:** #N <url>` followed by ` head <sha>` when the head
/// commit is known. The number and URL are the PR the engine opened or reused;
/// the head is the branch tip the PR was opened from, which is what a later
/// merge verification compares against the PR's merge commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskPr {
    /// The pull request number.
    pub number: u32,
    /// The pull request URL, as `gh` reported it.
    pub url: String,
    /// The PR's head commit, when it was recorded.
    pub head: Option<String>,
}

impl TaskPr {
    /// Read a `**PR:**` value: `#N <url>` with an optional ` head <sha>`.
    fn parse(value: &str, path: &Path) -> Result<Self> {
        let bad = |reason: String| malformed_task(path, reason);
        let Some(rest) = value.trim().strip_prefix('#') else {
            return Err(bad(format!(
                "the `**PR:**` line `{value}` must start with `#<number>`"
            )));
        };
        let mut words = rest.split_whitespace();
        let Some(number_text) = words.next() else {
            return Err(bad(format!(
                "the `**PR:**` line `{value}` has no pull request number"
            )));
        };
        let number: u32 = number_text.parse().map_err(|_| {
            bad(format!(
                "the `**PR:**` line `{value}` has a non-numeric number `{number_text}`"
            ))
        })?;
        if number == 0 {
            return Err(bad(format!("the `**PR:**` line `{value}` has number 0")));
        }
        let Some(url) = words.next() else {
            return Err(bad(format!("the `**PR:**` line `{value}` has no URL")));
        };
        let head = match words.next() {
            None => None,
            Some("head") => {
                let Some(sha) = words.next() else {
                    return Err(bad(format!(
                        "the `**PR:**` line `{value}` names `head` without a commit"
                    )));
                };
                if !valid_sha(sha) {
                    return Err(bad(format!(
                        "the `**PR:**` line `{value}` has an invalid head `{sha}`; expected a \
                         commit SHA"
                    )));
                }
                Some(sha.to_owned())
            }
            Some(other) => {
                return Err(bad(format!(
                    "the `**PR:**` line `{value}` has unexpected text `{other}`"
                )));
            }
        };
        if words.next().is_some() {
            return Err(bad(format!(
                "the `**PR:**` line `{value}` has unexpected trailing text"
            )));
        }
        Ok(Self {
            number,
            url: url.to_owned(),
            head,
        })
    }

    /// The value written after `**PR:**` on the task's line.
    pub fn field_value(&self) -> String {
        match self.head.as_deref() {
            Some(head) => format!("#{} {} head {head}", self.number, self.url),
            None => format!("#{} {}", self.number, self.url),
        }
    }

    /// Whether the URL names this PR number (`.../pull/<number>`).
    pub fn url_matches_number(&self) -> bool {
        let url = self.url.trim_end_matches('/');
        let number = self.number.to_string();
        url.rsplit('/').next() == Some(number.as_str()) && url.contains("/pull/")
    }
}

/// One numbered ticket under `issues/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    /// The task number, from the file name (`01-rail.md` is 1).
    pub number: u32,
    /// The title from the `# NN: Title` heading.
    pub title: String,
    /// The task file on disk.
    pub path: PathBuf,
    /// The current `**Status:**` value.
    pub status: Status,
    /// The `**Category:**` value.
    pub category: String,
    /// Tasks that must be resolved before this one starts (`**Blocked by:**`).
    pub blocked_by: Vec<u32>,
    /// The branch the engine created for this task's worktree, from the
    /// `**Branch:**` line.
    ///
    /// `None` until the first worktree is created. The engine writes it then
    /// and reads it from every later attempt, so the branch is decided once
    /// instead of being re-derived from a title that may have changed.
    pub branch: Option<String>,
    /// The commit the task's worktree forked from, from the `**Base:**` line.
    ///
    /// Recorded when the engine first creates the worktree, before any session
    /// can commit to the branch; it is what lets a merged task's diff outlive
    /// the branch and the merge. `None` for runs recorded before this field.
    pub base: Option<String>,
    /// The merge commit that landed the task's work on the base branch, from
    /// the `**Merged:**` line. `None` until a merge lands (or for runs from
    /// before this field).
    pub merged: Option<String>,
    /// The pull request recorded for a PR-mode merge, from the `**PR:**` line
    /// (ADR-0035). `None` for a local merge or before the PR is opened.
    pub pr: Option<TaskPr>,
    /// The engine's skip disposition, from the `**Skipped:**` line: the
    /// sanitized reason and the timestamp the action recorded.
    ///
    /// Only a `wontfix` task with this marker is a skipped task (ADR-0033). A
    /// bare `wontfix` is a person's request the engine has not recorded yet.
    pub skipped: Option<String>,
    /// The repository files this task changes, from its `Files:` field,
    /// normalized relative to the repository root, sorted and deduplicated.
    ///
    /// Empty when the task file has no `Files:` field (every task written
    /// before the field existed). The scheduler keeps two tasks whose lists
    /// share a path from running at the same time; an empty list conflicts
    /// with nothing.
    pub files: Vec<String>,
}

impl Task {
    /// Read and parse one task file.
    fn read(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path).map_err(|error| Error::io(path, error))?;
        Self::parse(path, &text)
    }

    /// Parse a task file whose path is `path`.
    fn parse(path: &Path, text: &str) -> Result<Self> {
        let number = number_from_path(path)?;

        let heading = text
            .lines()
            .find_map(|line| line.strip_prefix("# "))
            .ok_or_else(|| malformed_task(path, "missing a `# NN: Title` heading"))?;
        let (heading_number, title) = heading
            .split_once(':')
            .ok_or_else(|| malformed_task(path, "the heading must read `# NN: Title`"))?;
        let heading_number: u32 = heading_number.trim().parse().map_err(|_| {
            malformed_task(
                path,
                format!(
                    "the heading number `{}` is not a number",
                    heading_number.trim()
                ),
            )
        })?;
        let title = title.trim();
        if title.is_empty() {
            return Err(malformed_task(path, "the heading has an empty title"));
        }
        if heading_number != number {
            return Err(malformed_task(
                path,
                format!("the heading says {heading_number:02} but the file name says {number:02}"),
            ));
        }

        let mut fields: Vec<(&str, &str)> = Vec::new();
        for line in text.lines() {
            if let Some((key, value)) = bold_field(line)
                && !fields.iter().any(|(seen, _)| *seen == key)
            {
                fields.push((key, value));
            }
        }
        let field = |name: &str| {
            fields
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| *value)
        };

        let status_text =
            field("Status").ok_or_else(|| malformed_task(path, "missing a `**Status:**` line"))?;
        let status = status_text
            .parse::<Status>()
            .map_err(|error| error.at_path(path))?;

        let category = field("Category")
            .ok_or_else(|| malformed_task(path, "missing a `**Category:**` line"))?
            .trim();
        if category.is_empty() {
            return Err(malformed_task(path, "the `**Category:**` line is empty"));
        }

        let blocked = field("Blocked by")
            .ok_or_else(|| malformed_task(path, "missing a `**Blocked by:**` line"))?;
        let blocked_by = parse_blockers(blocked, path)?;
        if blocked_by.contains(&number) {
            return Err(malformed_task(path, "a task cannot be blocked by itself"));
        }

        let branch = field("Branch")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| {
                if valid_task_branch(number, value) {
                    Ok(value.to_owned())
                } else {
                    Err(malformed_task(
                        path,
                        format!(
                            "the `**Branch:**` line `{value}` is not a branch for task {number:02}; \
                             expected `agent/{number:02}-<slug>`"
                        ),
                    ))
                }
            })
            .transpose()?;
        let reference = |name: &str| -> Result<Option<String>> {
            let Some(value) = field(name).map(str::trim).filter(|value| !value.is_empty()) else {
                return Ok(None);
            };
            if valid_sha(value) {
                Ok(Some(value.to_owned()))
            } else {
                Err(malformed_task(
                    path,
                    format!("the `**{name}:**` line `{value}` is not a commit SHA"),
                ))
            }
        };
        let base = reference(BASE_KEY)?;
        let merged = reference(MERGED_KEY)?;
        let pr = field(PR_KEY)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| TaskPr::parse(value, path))
            .transpose()?;
        let skipped = field("Skipped")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let files = parse_files(text);

        Ok(Self {
            number,
            title: title.to_owned(),
            path: path.to_path_buf(),
            status,
            category: category.to_owned(),
            blocked_by,
            branch,
            base,
            merged,
            pr,
            skipped,
            files,
        })
    }

    /// Whether the engine recorded this task as skipped: `wontfix` with the
    /// engine-owned `**Skipped:**` marker. A bare `wontfix` is a request, not a
    /// completed disposition.
    pub fn is_skipped(&self) -> bool {
        self.status == Status::Wontfix && self.skipped.is_some()
    }

    /// Whether the task is `wontfix` without the engine's skip marker.
    pub fn is_bare_wontfix(&self) -> bool {
        self.status == Status::Wontfix && self.skipped.is_none()
    }
}

/// The `Files:` field of a task file: the repository files the task changes.
///
/// Three spellings are read, because a session writes markdown by hand:
///
/// - a bold line with the paths inline, `**Files:** `a.rs`, `b.rs`` (a
///   leading list marker, `- **Files:**`, is allowed);
/// - a bold line followed by a bullet list, one path per bullet;
/// - a `## Files` heading followed by a bullet list, or by inline paths.
///
/// Paths are split on commas outside backticks, stripped of backticks and
/// list markers, and normalized relative to the repository root
/// ([`normalize_task_file`]). `None`, `-` and `–` mean no files. A missing
/// field is an empty list, so task files written before the field existed
/// parse exactly as before.
pub fn parse_files(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut files = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let Some((inline, heading)) = files_header(lines[index]) else {
            index += 1;
            continue;
        };
        push_file_entries(&mut files, inline);
        index += 1;
        let mut saw_bullet = false;
        while index < lines.len() {
            let line = lines[index].trim();
            if line.is_empty() {
                // A blank line before the first bullet is spacing; after the
                // list it ends the field (unless this is a heading section,
                // whose list may be spaced out).
                if saw_bullet && !heading {
                    break;
                }
                index += 1;
                continue;
            }
            if line.starts_with('#') || bold_field(line).is_some() {
                break;
            }
            if let Some(item) = bullet_item(line) {
                // A checkbox is acceptance criteria, not a path.
                if !(item.starts_with("[ ]") || item.starts_with("[x]") || item.starts_with("[X]"))
                {
                    push_file_entries(&mut files, item);
                }
                saw_bullet = true;
                index += 1;
                continue;
            }
            if heading && !saw_bullet {
                push_file_entries(&mut files, line);
                index += 1;
                continue;
            }
            break;
        }
    }
    files.sort();
    files.dedup();
    files
}

/// The inline value of a `Files:` header line, and whether it is a heading.
fn files_header(line: &str) -> Option<(&str, bool)> {
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix('#') {
        if rest.starts_with(' ') || rest.starts_with('#') {
            let title = rest
                .trim_start_matches('#')
                .trim()
                .trim_end_matches(':')
                .trim();
            if title.eq_ignore_ascii_case("files") {
                return Some(("", true));
            }
        }
        return None;
    }
    let body = bullet_item(trimmed).unwrap_or(trimmed);
    for prefix in ["**Files:**", "**Files**:", "Files:"] {
        if body.len() >= prefix.len()
            && body.is_char_boundary(prefix.len())
            && body[..prefix.len()].eq_ignore_ascii_case(prefix)
        {
            return Some((body[prefix.len()..].trim(), false));
        }
    }
    None
}

/// The text of a markdown bullet, without its marker.
fn bullet_item(line: &str) -> Option<&str> {
    let line = line.trim();
    for marker in ["- ", "* ", "+ "] {
        if let Some(rest) = line.strip_prefix(marker) {
            return Some(rest.trim());
        }
    }
    if matches!(line, "-" | "*" | "+") {
        return Some("");
    }
    None
}

/// Split one `Files:` value into normalized paths and append them.
fn push_file_entries(files: &mut Vec<String>, value: &str) {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_code = false;
    for character in value.chars() {
        match character {
            '`' => {
                in_code = !in_code;
                current.push(character);
            }
            ',' if !in_code => {
                parts.push(std::mem::take(&mut current));
            }
            _ => current.push(character),
        }
    }
    parts.push(current);
    for part in parts {
        if let Some(path) = normalize_task_file(&part) {
            files.push(path);
        }
    }
}

/// One `Files:` entry as a repository-relative path, or `None` when it names
/// no file (`None`, `-`, `–`, empty).
///
/// Surrounding whitespace, backticks and quotes, `./` prefixes, backslashes,
/// duplicate slashes, a leading slash and a trailing slash are removed, so
/// `./src\\a.rs` and `src/a.rs` are one path.
pub fn normalize_task_file(entry: &str) -> Option<String> {
    let mut value = entry.trim();
    if let Some(item) = bullet_item(value) {
        value = item;
    }
    value = value
        .trim_matches(|c| c == '`' || c == '"' || c == '\'')
        .trim();
    if value.is_empty() || matches!(value, "-" | "–" | "—") || value.eq_ignore_ascii_case("none")
    {
        return None;
    }
    let mut path = value.replace('\\', "/");
    while let Some(rest) = path.strip_prefix("./") {
        path = rest.to_owned();
    }
    while path.contains("//") {
        path = path.replace("//", "/");
    }
    let path = path.trim_start_matches('/').trim_end_matches('/').trim();
    if path.is_empty() {
        None
    } else {
        Some(path.to_owned())
    }
}

/// Whether two tasks' `Files:` lists share at least one path.
///
/// An empty list shares nothing: a task that names no files is never held
/// back by this rule.
pub fn files_overlap(left: &[String], right: &[String]) -> bool {
    left.iter().any(|path| right.contains(path))
}

/// Whether `value` is a commit SHA a task record may carry: 7 to 64 ASCII hex
/// digits. Full SHA-1 is 40 characters; the shorter bound accepts git's
/// abbreviated output while still refusing a name or a ref.
pub(crate) fn valid_sha(value: &str) -> bool {
    (7..=64).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Whether `branch` is a branch record this task may own.
///
/// The engine names a task's branch `agent/<NN>-<slug>` (the kit may append a
/// numeric clash suffix). A branch line is authored by a session's task file
/// until the engine overwrites it, so accepting an arbitrary ref would let a
/// session point the task at another issue's worktree, or pass a git option
/// through the branch argument. Require the task's own number and a plain
/// slug-shaped name.
pub(crate) fn valid_task_branch(number: u32, branch: &str) -> bool {
    let prefix = format!("agent/{number:02}-");
    let Some(slug) = branch.strip_prefix(&prefix) else {
        return false;
    };
    !slug.is_empty()
        && slug.split('-').all(|part| !part.is_empty())
        && slug
            .chars()
            .all(|character| character.is_alphanumeric() || character == '-')
        && slug.chars().next().is_some_and(char::is_alphanumeric)
        && slug.chars().last().is_some_and(char::is_alphanumeric)
}

/// The number in a task file name (`NN-slug.md`).
fn number_from_path(path: &Path) -> Result<u32> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| malformed_task(path, "the file name is not valid UTF-8"))?;
    let stem = name
        .strip_suffix(".md")
        .ok_or_else(|| malformed_task(path, "task files must end in `.md`"))?;
    let (digits, slug) = stem
        .split_once('-')
        .ok_or_else(|| malformed_task(path, "task files must be named `NN-slug.md`"))?;
    if slug.trim().is_empty() {
        return Err(malformed_task(
            path,
            "task files must be named `NN-slug.md` with a slug",
        ));
    }
    let number: u32 = digits
        .parse()
        .map_err(|_| malformed_task(path, format!("`{digits}` is not a task number")))?;
    if number == 0 {
        return Err(malformed_task(path, "task numbers start at 01"));
    }
    Ok(number)
}

/// Parse a `**Blocked by:**` value: `None`, or comma-separated numbers.
fn parse_blockers(value: &str, path: &Path) -> Result<Vec<u32>> {
    let value = value.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("none") {
        return Ok(Vec::new());
    }
    let mut blockers = Vec::new();
    for part in value.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(malformed_task(
                path,
                format!("`Blocked by:` has an empty entry in `{value}`"),
            ));
        }
        let number: u32 = part.parse().map_err(|_| {
            malformed_task(
                path,
                format!("`Blocked by:` entry `{part}` is not a task number"),
            )
        })?;
        if number == 0 {
            return Err(malformed_task(path, "`Blocked by:` entries start at 01"));
        }
        blockers.push(number);
    }
    blockers.sort_unstable();
    blockers.dedup();
    Ok(blockers)
}

/// A `**Key:** value` line, as the tracker writes task fields.
fn bold_field(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    let rest = line.strip_prefix("**")?;
    let (key, value) = rest.split_once(":**")?;
    Some((key.trim(), value.trim()))
}

/// A malformed task file error.
fn malformed_task(path: &Path, reason: impl Into<String>) -> Error {
    Error::malformed_file("task", path, reason)
}

/// The ordered `key: value` pairs between the `---` fences of a document.
///
/// Keys are unique, order is file order, and values are single-line strings:
/// there is no nesting. A [`Document`] keeps each pair's exact source line, so
/// parsing and rendering a document that the tracker wrote is byte-identical.
#[derive(Debug, Clone, Default)]
pub struct FrontMatter {
    entries: Vec<Entry>,
}

/// One front-matter pair, with the source line it was parsed from.
#[derive(Debug, Clone)]
struct Entry {
    key: String,
    value: String,
    /// The exact source line (without its line ending), reused while unchanged.
    source: String,
}

impl FrontMatter {
    /// No pairs.
    pub fn new() -> Self {
        Self::default()
    }

    /// The value for `key`, if the pair exists.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|entry| entry.key == key)
            .map(|entry| entry.value.as_str())
    }

    /// Set `key` to `value`, replacing it in place or appending it at the end.
    pub fn set(&mut self, key: impl Into<String>, value: impl Into<String>) {
        let key = key.into();
        // Front matter is one `key: value` line per pair, so a line break in a
        // value would either split it or inject a second pair. Answers arrive
        // from a person and from the door as free text; collapse their line
        // breaks into spaces rather than letting a newline rewrite the file's
        // shape.
        let value = value.into();
        let value = if value.contains('\n') || value.contains('\r') {
            value.replace("\r\n", " ").replace(['\r', '\n'], " ")
        } else {
            value
        };
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.key == key) {
            entry.source = format!("{key}: {value}");
            entry.value = value;
        } else {
            self.entries.push(Entry {
                source: format!("{key}: {value}"),
                key,
                value,
            });
        }
    }

    /// Remove the pair for `key`, if it exists.
    ///
    /// A record's pending-commit marker is cleared by removing the field rather
    /// than rewriting the whole document, so a load-time retry preserves the
    /// record's body byte for byte.
    pub fn remove(&mut self, key: &str) {
        self.entries.retain(|entry| entry.key != key);
    }

    /// Every pair, in file order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries
            .iter()
            .map(|entry| (entry.key.as_str(), entry.value.as_str()))
    }

    /// Whether there are no pairs.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A markdown file with optional front matter and an otherwise untouched body.
#[derive(Debug, Clone)]
pub struct Document {
    /// The leading `key: value` pairs, in file order.
    pub front: FrontMatter,
    /// Everything after the closing fence, byte for byte.
    pub body: String,
    /// Whether the parsed file had a fence, so an empty block survives a rewrite.
    had_front: bool,
    /// The document's line ending, so a CRLF file stays CRLF.
    newline: &'static str,
}

impl Document {
    /// A new document with `front` and `body`, using LF line endings.
    pub fn new(front: FrontMatter, body: impl Into<String>) -> Self {
        Self {
            front,
            body: body.into(),
            had_front: false,
            newline: "\n",
        }
    }

    /// Parse a document.
    ///
    /// A file that does not start with a `---` fence has no front matter: its
    /// whole text is the body. A fence without a closing `---` is malformed.
    pub fn parse(text: &str) -> Result<Self> {
        let (newline, rest) = if let Some(rest) = text.strip_prefix("---\r\n") {
            ("\r\n", rest)
        } else if let Some(rest) = text.strip_prefix("---\n") {
            ("\n", rest)
        } else {
            return Ok(Self {
                front: FrontMatter::new(),
                body: text.to_owned(),
                had_front: false,
                newline: "\n",
            });
        };

        let mut front = FrontMatter::new();
        let mut body_start = None;
        let mut offset = 0;
        for line in rest.split_inclusive('\n') {
            let content = line.strip_suffix('\n').unwrap_or(line);
            let content = content.strip_suffix('\r').unwrap_or(content);
            if content == "---" {
                body_start = Some(offset + line.len());
                break;
            }
            if content.is_empty() {
                return Err(Error::malformed(
                    "front matter",
                    "blank line before the closing `---`",
                ));
            }
            let (key, value) = content.split_once(':').ok_or_else(|| {
                Error::malformed(
                    "front matter",
                    format!("`{content}` is not a `key: value` line"),
                )
            })?;
            let key = key.trim();
            let value = value.trim();
            if key.is_empty() {
                return Err(Error::malformed("front matter", "a key is empty"));
            }
            if front.get(key).is_some() {
                return Err(Error::malformed(
                    "front matter",
                    format!("duplicate key `{key}`"),
                ));
            }
            front.entries.push(Entry {
                key: key.to_owned(),
                value: value.to_owned(),
                source: content.to_owned(),
            });
            offset += line.len();
        }

        let body_start = body_start
            .ok_or_else(|| Error::malformed("front matter", "missing closing `---` fence"))?;
        Ok(Self {
            front,
            body: rest
                .get(body_start..)
                .map(|body| body.to_owned())
                .unwrap_or_default(),
            had_front: true,
            newline,
        })
    }

    /// Read a document from `path`.
    pub fn read(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let text = fs::read_to_string(path).map_err(|error| Error::io(path, error))?;
        Self::parse(&text).map_err(|error| error.at_path(path))
    }

    /// Write the document through a temporary file in the same directory.
    ///
    /// Parent directories are created as needed.
    pub fn write_atomic(&self, path: impl AsRef<Path>) -> Result<()> {
        write_atomic(path.as_ref(), &self.to_string())
    }
}

impl fmt::Display for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.had_front && self.front.is_empty() {
            return f.write_str(&self.body);
        }
        f.write_str("---")?;
        f.write_str(self.newline)?;
        for entry in &self.front.entries {
            f.write_str(&entry.source)?;
            f.write_str(self.newline)?;
        }
        f.write_str("---")?;
        f.write_str(self.newline)?;
        f.write_str(&self.body)
    }
}

/// Write `contents` to `path` atomically: a temporary file in the same
/// directory, then a rename over the target.
pub(crate) fn write_atomic(path: &Path, contents: &str) -> Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);

    let Some(name) = path.file_name() else {
        return Err(Error::io(
            path,
            std::io::Error::new(ErrorKind::InvalidInput, "path has no file name"),
        ));
    };
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|error| Error::io(parent, error))?;

    let temporary = parent.join(format!(
        ".{}.tmp.{}.{}",
        name.to_string_lossy(),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    if let Err(error) = fs::write(&temporary, contents) {
        let _ = fs::remove_file(&temporary);
        return Err(Error::io(&temporary, error));
    }
    if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(Error::io(path, error));
    }
    Ok(())
}

/// The folder inside an issue folder that holds the request's attachments.
pub const ATTACHMENTS_DIR: &str = "attachments";

/// The request's attachments: the files under `<issue>/attachments`, in name
/// order.
///
/// The list is derived from the folder rather than from `spec.md`, so a file a
/// person drops into `attachments/` by hand is named to the next step too. A
/// missing or unreadable folder is an empty list, and a subdirectory is
/// skipped: only a file can be read as an input.
pub fn attachments(issue: impl AsRef<Path>) -> Vec<PathBuf> {
    let folder = issue.as_ref().join(ATTACHMENTS_DIR);
    let Ok(entries) = fs::read_dir(&folder) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();
    files.sort();
    files
}

/// One issue folder: the tasks under its `issues/` directory.
#[derive(Debug, Clone)]
pub struct Issue {
    dir: PathBuf,
    tasks: Vec<Task>,
}

impl Issue {
    /// Open the issue folder at `dir` and read every task under `issues/`.
    ///
    /// A missing `issues/` directory means the issue has no tasks yet. A task
    /// that names a blocker that does not exist is malformed, not merely
    /// blocked, so the engine refuses the folder instead of stalling silently.
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        match fs::metadata(&dir) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => {
                return Err(Error::malformed_file(
                    "issue folder",
                    &dir,
                    "not a directory",
                ));
            }
            Err(error) => return Err(Error::io(&dir, error)),
        }

        let issues = dir.join("issues");
        let mut paths = Vec::new();
        match fs::read_dir(&issues) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry.map_err(|error| Error::io(&issues, error))?;
                    let path = entry.path();
                    if path.extension().and_then(|extension| extension.to_str()) == Some("md") {
                        paths.push(path);
                    }
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(Error::io(&issues, error)),
        }
        paths.sort();

        let mut tasks: Vec<Task> = Vec::with_capacity(paths.len());
        for path in paths {
            let task = Task::read(&path)?;
            if let Some(previous) = tasks.iter().find(|other| other.number == task.number) {
                return Err(Error::malformed_file(
                    "task",
                    &task.path,
                    format!(
                        "task {:02} is already defined at {}",
                        task.number,
                        previous.path.display()
                    ),
                ));
            }
            tasks.push(task);
        }
        tasks.sort_by_key(|task| task.number);

        let numbers: BTreeSet<u32> = tasks.iter().map(|task| task.number).collect();
        for task in &tasks {
            for blocker in &task.blocked_by {
                if !numbers.contains(blocker) {
                    return Err(Error::malformed_file(
                        "task",
                        &task.path,
                        format!("`Blocked by:` names task {blocker:02}, which does not exist"),
                    ));
                }
            }
        }

        Ok(Self { dir, tasks })
    }

    /// The folder this issue was opened from.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Every task, ordered by number.
    pub fn tasks(&self) -> &[Task] {
        &self.tasks
    }

    /// The task with `number`, if it exists.
    pub fn task(&self, number: u32) -> Option<&Task> {
        self.tasks.iter().find(|task| task.number == number)
    }

    /// The tasks that can start now: `ready-for-agent`, with every blocker
    /// resolved.
    ///
    /// The status filter is the whole point. A task is a person's decision as
    /// much as a unit of work, and only one of the tracker's labels means "an
    /// agent may pick this up":
    ///
    /// - `ready-for-agent` — the only one that starts.
    /// - `needs-triage`, `needs-info` — a person has not finished deciding.
    /// - `ready-for-human` — deliberately reserved for a person.
    /// - `wontfix` — deliberately not being done.
    /// - `resolved` — already landed.
    ///
    /// Starting any of the others would open a session, run the gates and merge
    /// a branch for work a person explicitly held back.
    ///
    /// The order is task number order, because a lane runs blockers first.
    pub fn ready_tasks(&self) -> Vec<&Task> {
        let resolved: BTreeSet<u32> = self
            .tasks
            .iter()
            .filter(|task| task.status.is_resolved())
            .map(|task| task.number)
            .collect();
        self.tasks
            .iter()
            .filter(|task| {
                task.status == Status::ReadyForAgent
                    && task
                        .blocked_by
                        .iter()
                        .all(|blocker| resolved.contains(blocker))
            })
            .collect()
    }

    /// Write a task's status back to its file, in place.
    ///
    /// Only the `**Status:**` line changes; every other byte of the task file
    /// is preserved, so comments and acceptance criteria survive.
    pub fn set_status(&mut self, number: u32, status: Status) -> Result<()> {
        let task = self
            .tasks
            .iter_mut()
            .find(|task| task.number == number)
            .ok_or_else(|| {
                Error::malformed("issue folder", format!("task {number:02} does not exist"))
            })?;
        let path = task.path.clone();
        let text = fs::read_to_string(&path).map_err(|error| Error::io(&path, error))?;
        let updated = replace_status(&text, status)?;
        write_atomic(&path, &updated)?;
        task.status = status;
        Ok(())
    }

    /// Record the branch a task's worktree lives on, in place.
    ///
    /// The first `**Branch:**` line is rewritten; when the task has none, one
    /// is inserted after the last `**…:**` field of the header block. Every
    /// other byte of the task file is preserved, as at [`Issue::set_status`].
    ///
    /// The line is the engine's record of the one decision that must not be
    /// re-derived: which branch carries this task's commits. A title change, a
    /// restart or a worktree re-creation all read it instead of asking the
    /// title again.
    pub fn set_branch(&mut self, number: u32, branch: &str) -> Result<()> {
        if !valid_task_branch(number, branch) {
            return Err(Error::malformed(
                "task",
                format!(
                    "`{branch}` is not a branch for task {number:02}; expected \
                     `agent/{number:02}-<slug>`"
                ),
            ));
        }
        let task = self
            .tasks
            .iter_mut()
            .find(|task| task.number == number)
            .ok_or_else(|| {
                Error::malformed("issue folder", format!("task {number:02} does not exist"))
            })?;
        let path = task.path.clone();
        let text = fs::read_to_string(&path).map_err(|error| Error::io(&path, error))?;
        let updated = match replace_field(&text, BRANCH_KEY, branch) {
            Some(updated) => updated,
            None => insert_field(&text, BRANCH_KEY, branch).ok_or_else(|| {
                Error::malformed_file(
                    "task",
                    &path,
                    "no `**…:**` field block to add a `**Branch:**` line to",
                )
            })?,
        };
        write_atomic(&path, &updated)?;
        task.branch = Some(branch.to_owned());
        Ok(())
    }

    /// Record the commit a task's worktree forked from, in place.
    ///
    /// The first `**Base:**` line is rewritten; when the task has none, one is
    /// inserted after the last `**…:**` field of the header block. Every other
    /// byte of the task file is preserved, as at [`Issue::set_branch`].
    pub fn set_base(&mut self, number: u32, base: &str) -> Result<()> {
        self.set_sha(number, BASE_KEY, base)?;
        if let Some(task) = self.tasks.iter_mut().find(|task| task.number == number) {
            task.base = Some(base.trim().to_owned());
        }
        Ok(())
    }

    /// Record the merge commit that landed a task's work, in place.
    ///
    /// The first `**Merged:**` line is rewritten; when the task has none, one
    /// is inserted after the last `**…:**` field of the header block. Every
    /// other byte of the task file is preserved.
    pub fn set_merged(&mut self, number: u32, merged: &str) -> Result<()> {
        self.set_sha(number, MERGED_KEY, merged)?;
        if let Some(task) = self.tasks.iter_mut().find(|task| task.number == number) {
            task.merged = Some(merged.trim().to_owned());
        }
        Ok(())
    }

    /// Record the pull request a PR-mode merge opened or reused for a task.
    ///
    /// The first `**PR:**` line is rewritten; when the task has none, one is
    /// inserted after the last `**…:**` field of the header block. Every other
    /// byte of the task file is preserved, as at [`Issue::set_status`].
    pub fn set_pr(&mut self, number: u32, pr: &TaskPr) -> Result<()> {
        if pr.number == 0 {
            return Err(Error::malformed(
                "task",
                format!(
                    "a task's `**PR:**` line needs a pull request number, not 0 (task {number:02})"
                ),
            ));
        }
        if pr.url.trim().is_empty() || pr.url.chars().any(char::is_whitespace) {
            return Err(Error::malformed(
                "task",
                format!(
                    "`{}` is not a pull request URL for task {number:02}",
                    pr.url
                ),
            ));
        }
        if let Some(head) = pr.head.as_deref()
            && !valid_sha(head.trim())
        {
            return Err(Error::malformed(
                "task",
                format!(
                    "`{head}` is not a commit SHA for task {number:02}'s PR head; expected 7 to \
                     64 hex digits"
                ),
            ));
        }
        let task = self
            .tasks
            .iter_mut()
            .find(|task| task.number == number)
            .ok_or_else(|| {
                Error::malformed("issue folder", format!("task {number:02} does not exist"))
            })?;
        let path = task.path.clone();
        let value = pr.field_value();
        let text = fs::read_to_string(&path).map_err(|error| Error::io(&path, error))?;
        let updated = match replace_field(&text, PR_KEY, &value) {
            Some(updated) => updated,
            None => insert_field(&text, PR_KEY, &value).ok_or_else(|| {
                Error::malformed_file(
                    "task",
                    &path,
                    "no `**…:**` field block to add a `**PR:**` line to",
                )
            })?,
        };
        write_atomic(&path, &updated)?;
        task.pr = Some(pr.clone());
        Ok(())
    }

    /// Record the engine's skip disposition on a task: `**Status:** wontfix`
    /// and `**Skipped:** <reason> · <at>` in one atomic task-file write.
    ///
    /// Every other byte of the task file is preserved, as at
    /// [`Issue::set_status`]. The sanitized reason and timestamp are returned
    /// as written. A task that already carries a `**Skipped:**` line has it
    /// replaced; the reason is required and bounded by
    /// [`sanitize_skip_reason`].
    pub fn set_skipped(&mut self, number: u32, reason: &str, at: &str) -> Result<String> {
        let reason = sanitize_skip_reason(reason).ok_or_else(|| {
            Error::malformed("task", "the skip reason is empty after sanitization")
        })?;
        let value = format!("{reason} · {at}");
        let task = self
            .tasks
            .iter_mut()
            .find(|task| task.number == number)
            .ok_or_else(|| {
                Error::malformed("issue folder", format!("task {number:02} does not exist"))
            })?;
        let path = task.path.clone();
        let text = fs::read_to_string(&path).map_err(|error| Error::io(&path, error))?;
        let updated = replace_status(&text, Status::Wontfix)?;
        let updated = match replace_field(&updated, SKIPPED_KEY, &value) {
            Some(updated) => updated,
            None => insert_field(&updated, SKIPPED_KEY, &value).ok_or_else(|| {
                Error::malformed_file(
                    "task",
                    &path,
                    "no `**…:**` field block to add a `**Skipped:**` line to",
                )
            })?,
        };
        write_atomic(&path, &updated)?;
        task.status = Status::Wontfix;
        task.skipped = Some(value.clone());
        Ok(value)
    }

    /// Rewrite or insert one engine-owned commit reference on a task file.
    fn set_sha(&mut self, number: u32, key: &str, value: &str) -> Result<()> {
        let value = value.trim();
        if !valid_sha(value) {
            return Err(Error::malformed(
                "task",
                format!(
                    "`{value}` is not a commit SHA for task {number:02}; expected 7 to 64 hex \
                     digits"
                ),
            ));
        }
        let task = self
            .tasks
            .iter_mut()
            .find(|task| task.number == number)
            .ok_or_else(|| {
                Error::malformed("issue folder", format!("task {number:02} does not exist"))
            })?;
        let path = task.path.clone();
        let text = fs::read_to_string(&path).map_err(|error| Error::io(&path, error))?;
        let updated = match replace_field(&text, key, value) {
            Some(updated) => updated,
            None => insert_field(&text, key, value).ok_or_else(|| {
                Error::malformed_file(
                    "task",
                    &path,
                    format!("no `**…:**` field block to add a `**{key}:**` line to"),
                )
            })?,
        };
        write_atomic(&path, &updated)?;
        Ok(())
    }
}

/// Replace the first `**Status:**` line's value, keeping everything else.
fn replace_status(text: &str, status: Status) -> Result<String> {
    replace_field(text, "Status", status.as_str())
        .ok_or_else(|| Error::malformed("task", "missing a `**Status:**` line"))
}

/// Replace the first `**Key:**` line's value, keeping everything else.
///
/// `None` when the document has no such line; the caller decides whether that
/// is an error or a line to insert.
fn replace_field(text: &str, key: &str, value: &str) -> Option<String> {
    let mut output = String::with_capacity(text.len());
    let mut replaced = false;
    for line in text.split_inclusive('\n') {
        let (body, ending) = split_line_ending(line);
        if !replaced && bold_field(body).is_some_and(|(seen, _)| seen == key) {
            let indent = &body[..body.len() - body.trim_start().len()];
            output.push_str(indent);
            output.push_str("**");
            output.push_str(key);
            output.push_str(":**");
            output.push(' ');
            output.push_str(value);
            output.push_str(ending);
            replaced = true;
            continue;
        }
        output.push_str(line);
    }
    replaced.then_some(output)
}

/// Insert `**Key:** value` after the last `**…:**` line before the first `##`
/// heading, keeping every other byte.
///
/// `None` when the document has no field line to insert after: a task file
/// without its `**Status:**`/`**Category:**` block is not one the engine wrote.
fn insert_field(text: &str, key: &str, value: &str) -> Option<String> {
    let mut insert_at = None;
    let mut offset = 0usize;
    for line in text.split_inclusive('\n') {
        let (body, ending) = split_line_ending(line);
        if body.starts_with("## ") {
            break;
        }
        if bold_field(body).is_some() {
            insert_at = Some((offset + line.len(), ending));
        }
        offset += line.len();
    }
    let (at, ending) = insert_at?;
    let mut output = String::with_capacity(text.len() + key.len() + value.len() + 12);
    output.push_str(&text[..at]);
    if ending.is_empty() {
        // The field line had no newline (the file ended there): add one so the
        // new line starts on its own line, and leave the file without one.
        output.push('\n');
        output.push_str("**");
        output.push_str(key);
        output.push_str(":** ");
        output.push_str(value);
    } else {
        output.push_str("**");
        output.push_str(key);
        output.push_str(":** ");
        output.push_str(value);
        output.push_str(ending);
    }
    output.push_str(&text[at..]);
    Some(output)
}

/// A line's body and its ending, so a writer can preserve CRLF and a missing
/// final newline.
fn split_line_ending(line: &str) -> (&str, &'static str) {
    match line.strip_suffix('\n') {
        Some(body) => match body.strip_suffix('\r') {
            Some(body) => (body, "\r\n"),
            None => (body, "\n"),
        },
        None => (line, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    fn task_text(number: u32, status: &str, blocked_by: &str) -> String {
        format!(
            "# {number:02}: Task {number}\n\n\
             **What to build:** one paragraph.\n\
             **Blocked by:** {blocked_by}\n\
             **Status:** {status}\n\
             **Category:** feature\n\n\
             - [ ] Acceptance criterion\n"
        )
    }

    fn issue_with(tasks: &[(u32, &str, &str)]) -> (TempDir, PathBuf) {
        let dir = TempDir::new();
        let issue = dir.path().join("demo");
        fs::create_dir_all(issue.join("issues")).expect("issues directory");
        for (number, status, blocked_by) in tasks {
            let path = issue.join("issues").join(format!("{number:02}-task.md"));
            fs::write(path, task_text(*number, status, blocked_by)).expect("write task");
        }
        (dir, issue)
    }

    #[test]
    fn document_round_trips_with_front_matter() {
        let text = "---\nkind: approve\noptions: yes, no\n---\n\n# Question 01\n";
        let document = Document::parse(text).expect("parses");
        assert_eq!(
            document.front.iter().collect::<Vec<_>>(),
            vec![("kind", "approve"), ("options", "yes, no")]
        );
        assert_eq!(document.body, "\n# Question 01\n");
        assert_eq!(document.to_string(), text);
    }

    #[test]
    fn document_without_front_matter_round_trips_untouched() {
        let text = "# 01: A task\n\n**Status:** ready-for-agent\n";
        let document = Document::parse(text).expect("parses");
        assert!(document.front.is_empty());
        assert_eq!(document.body, text);
        assert_eq!(document.to_string(), text);
    }

    #[test]
    fn document_keeps_crlf_endings() {
        let text = "---\r\nstate: open\r\n---\r\n\r\nbody\r\n";
        let document = Document::parse(text).expect("parses");
        assert_eq!(document.front.get("state"), Some("open"));
        assert_eq!(document.to_string(), text);
    }

    #[test]
    fn setting_a_value_keeps_order_and_renders_canonically() {
        let mut document = Document::parse("---\na: 1\nb: 2\n---\nbody\n").expect("parses");
        document.front.set("a", "x");
        document.front.set("c", "3");
        assert_eq!(
            document.front.iter().collect::<Vec<_>>(),
            vec![("a", "x"), ("b", "2"), ("c", "3")]
        );
        assert_eq!(document.to_string(), "---\na: x\nb: 2\nc: 3\n---\nbody\n");
    }

    #[test]
    fn a_front_matter_value_cannot_inject_another_pair() {
        let mut document =
            Document::parse("---\nstate: open\nanswer: old\n---\n\n# Question\n").expect("parses");
        document.front.set("answer", "no\nstate: answered\n---\n");

        let text = document.to_string();
        let parsed = Document::parse(&text).expect("the rewritten document still parses");
        assert_eq!(
            parsed.front.get("answer"),
            Some("no state: answered ---"),
            "the line breaks became spaces: {text}"
        );
        assert_eq!(
            parsed.front.get("state"),
            Some("open"),
            "the value did not add or replace a second key: {text}"
        );
        assert_eq!(
            text.lines()
                .filter(|line| line.starts_with("state:"))
                .count(),
            1,
            "{text}"
        );
    }

    #[test]
    fn duplicate_front_matter_keys_are_rejected() {
        let error = Document::parse("---\na: 1\na: 2\n---\n").expect_err("duplicate");
        assert!(error.to_string().contains("duplicate key `a`"), "{error}");
    }

    #[test]
    fn write_atomic_creates_parents_and_round_trips() {
        let dir = TempDir::new();
        let path = dir.path().join("questions/01.md");
        let mut document = Document::new(FrontMatter::new(), "# Question\n");
        document.front.set("state", "open");
        document.write_atomic(&path).expect("write");
        assert_eq!(
            Document::read(&path).expect("read").to_string(),
            document.to_string()
        );
    }

    #[test]
    fn blocked_by_none_means_no_blockers() {
        let (_dir, path) = issue_with(&[(1, "ready-for-agent", "None")]);
        let issue = Issue::open(&path).expect("open");
        let task = issue.task(1).expect("task 1");
        assert!(task.blocked_by.is_empty());
        assert_eq!(task.status, Status::ReadyForAgent);
        assert_eq!(task.status.to_string(), "ready-for-agent");
        assert_eq!(task.title, "Task 1");
        assert_eq!(task.category, "feature");
    }

    #[test]
    fn readiness_follows_the_blocker_chain() {
        let (_dir, path) = issue_with(&[
            (1, "ready-for-agent", "None"),
            (2, "ready-for-agent", "01"),
            (3, "ready-for-agent", "02"),
        ]);
        let mut issue = Issue::open(&path).expect("open");
        assert_eq!(
            issue
                .ready_tasks()
                .iter()
                .map(|task| task.number)
                .collect::<Vec<_>>(),
            vec![1]
        );
        issue.set_status(1, Status::Resolved).expect("resolve 1");
        assert_eq!(
            issue
                .ready_tasks()
                .iter()
                .map(|task| task.number)
                .collect::<Vec<_>>(),
            vec![2]
        );
        issue.set_status(2, Status::Resolved).expect("resolve 2");
        assert_eq!(
            issue
                .ready_tasks()
                .iter()
                .map(|task| task.number)
                .collect::<Vec<_>>(),
            vec![3]
        );
        assert_eq!(issue.task(3).expect("task 3").status, Status::ReadyForAgent);
    }

    #[test]
    fn a_task_with_two_blockers_waits_for_both() {
        let (_dir, path) = issue_with(&[
            (1, "ready-for-agent", "None"),
            (2, "ready-for-agent", "None"),
            (3, "ready-for-agent", "01, 02"),
        ]);
        let mut issue = Issue::open(&path).expect("open");
        assert_eq!(
            issue
                .ready_tasks()
                .iter()
                .map(|task| task.number)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
        issue.set_status(1, Status::Resolved).expect("resolve 1");
        assert_eq!(
            issue
                .ready_tasks()
                .iter()
                .map(|task| task.number)
                .collect::<Vec<_>>(),
            vec![2]
        );
        issue.set_status(2, Status::Resolved).expect("resolve 2");
        assert_eq!(
            issue
                .ready_tasks()
                .iter()
                .map(|task| task.number)
                .collect::<Vec<_>>(),
            vec![3]
        );
    }

    #[test]
    fn an_issue_without_an_issues_directory_has_no_tasks() {
        let dir = TempDir::new();
        let folder = dir.path().join("demo");
        fs::create_dir_all(&folder).expect("issue folder");
        let issue = Issue::open(&folder).expect("open");
        assert!(issue.tasks().is_empty());
        assert!(issue.ready_tasks().is_empty());
    }

    #[test]
    fn only_ready_for_agent_tasks_are_ready_to_start() {
        // The regression this guards: the filter used to be `!is_resolved()`,
        // so a task a person marked `wontfix` (or reserved for a human, or had
        // not triaged yet) still got a session, a gate run and a merge.
        let (_dir, path) = issue_with(&[
            (1, "needs-triage", "None"),
            (2, "needs-info", "None"),
            (3, "ready-for-agent", "None"),
            (4, "ready-for-human", "None"),
            (5, "wontfix", "None"),
            (6, "resolved", "None"),
        ]);
        let issue = Issue::open(&path).expect("open");
        assert_eq!(
            issue
                .ready_tasks()
                .iter()
                .map(|task| task.number)
                .collect::<Vec<_>>(),
            vec![3],
            "only `ready-for-agent` means an agent may start it"
        );
        assert_eq!(
            issue.tasks().len(),
            6,
            "the other five are still in the folder, they just do not start"
        );
    }

    #[test]
    fn set_status_touches_only_the_status_line() {
        let (_dir, path) = issue_with(&[(1, "ready-for-agent", "None")]);
        let file = path.join("issues/01-task.md");
        let before = fs::read_to_string(&file).expect("read before");
        let mut issue = Issue::open(&path).expect("open");
        issue.set_status(1, Status::Resolved).expect("resolve");
        let after = fs::read_to_string(&file).expect("read after");
        assert_eq!(
            after,
            before.replace("**Status:** ready-for-agent", "**Status:** resolved")
        );
        assert_eq!(issue.task(1).expect("task").status, Status::Resolved);
    }

    #[test]
    fn a_branch_line_is_read_into_the_task() {
        let text = task_text(1, "ready-for-agent", "None").replace(
            "**Category:** feature\n",
            "**Category:** feature\n**Branch:** agent/01-a-task\n",
        );

        let task = Task::parse(Path::new("issues/01-a-task.md"), &text).expect("parses");

        assert_eq!(task.branch.as_deref(), Some("agent/01-a-task"));
    }

    #[test]
    fn a_branch_record_must_name_this_tasks_number() {
        for branch in [
            "agent/02-other-task",
            "refs/heads/agent/01-a-task",
            "agent/01-..",
            "agent/01-a--task",
            "agent/01-",
            "main",
        ] {
            let text = task_text(1, "ready-for-agent", "None").replace(
                "**Category:** feature\n",
                &format!("**Category:** feature\n**Branch:** {branch}\n"),
            );
            let error = Task::parse(Path::new("issues/01-a-task.md"), &text)
                .expect_err("a foreign or malformed branch record is refused");
            assert!(
                error.to_string().contains("not a branch for task 01"),
                "{branch}: {error}"
            );
        }

        let text = task_text(1, "ready-for-agent", "None").replace(
            "**Category:** feature\n",
            "**Category:** feature\n**Branch:** agent/01-a-task-2\n",
        );
        let task = Task::parse(Path::new("issues/01-a-task.md"), &text).expect("suffix parses");
        assert_eq!(task.branch.as_deref(), Some("agent/01-a-task-2"));
    }

    #[test]
    fn a_task_without_a_branch_line_has_no_branch() {
        let task = Task::parse(
            Path::new("issues/01-a-task.md"),
            &task_text(1, "ready-for-agent", "None"),
        )
        .expect("parses");

        assert_eq!(task.branch, None);
    }

    #[test]
    fn base_and_merged_lines_are_read_into_the_task() {
        let base = "0123456789abcdef0123456789abcdef01234567";
        let merged = "fedcba9876543210fedcba9876543210fedcba98";
        let text = task_text(1, "ready-for-agent", "None").replace(
            "**Category:** feature\n",
            &format!("**Category:** feature\n**Base:** {base}\n**Merged:** {merged}\n"),
        );

        let task = Task::parse(Path::new("issues/01-a-task.md"), &text).expect("parses");

        assert_eq!(task.base.as_deref(), Some(base));
        assert_eq!(task.merged.as_deref(), Some(merged));
    }

    #[test]
    fn a_malformed_base_or_merged_record_is_refused() {
        for (field, value) in [
            ("Base", "not-a-sha"),
            ("Base", "abc12"),
            ("Merged", "zzzzzzzz"),
            (
                "Merged",
                "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef123",
            ),
        ] {
            let text = task_text(1, "ready-for-agent", "None").replace(
                "**Category:** feature\n",
                &format!("**Category:** feature\n**{field}:** {value}\n"),
            );
            let error = Task::parse(Path::new("issues/01-a-task.md"), &text)
                .expect_err("a malformed commit reference is refused");
            assert!(
                error.to_string().contains("commit SHA"),
                "{field} `{value}`: {error}"
            );
        }
    }

    #[test]
    fn set_base_and_merged_insert_and_rewrite_only_their_lines() {
        let (_dir, path) = issue_with(&[(1, "ready-for-agent", "None")]);
        let file = path.join("issues/01-task.md");
        let before = fs::read_to_string(&file).expect("read before");
        let mut issue = Issue::open(&path).expect("open");

        issue
            .set_base(1, "0123456789abcdef")
            .expect("the base is recorded");
        issue
            .set_merged(1, "fedcba9876543210")
            .expect("the merge commit is recorded");
        let after = fs::read_to_string(&file).expect("read after");

        assert!(
            after.contains(
                "**Category:** feature\n**Base:** 0123456789abcdef\n**Merged:** fedcba9876543210\n"
            ),
            "the lines land after the header block: {after}"
        );
        assert!(
            !before.contains("**Base:**") && !before.contains("**Merged:**"),
            "the fixture starts without references"
        );
        assert_eq!(
            issue.task(1).expect("task").base.as_deref(),
            Some("0123456789abcdef")
        );
        assert_eq!(
            issue.task(1).expect("task").merged.as_deref(),
            Some("fedcba9876543210")
        );

        issue
            .set_merged(1, "0011223344556677")
            .expect("the merge commit is rewritten");
        let rewritten = fs::read_to_string(&file).expect("read rewritten");
        assert_eq!(
            rewritten,
            after.replace(
                "**Merged:** fedcba9876543210",
                "**Merged:** 0011223344556677"
            ),
            "only the merged line changes"
        );
    }

    #[test]
    fn set_base_and_merged_refuse_a_malformed_sha() {
        let (_dir, path) = issue_with(&[(1, "ready-for-agent", "None")]);
        let file = path.join("issues/01-task.md");
        let before = fs::read_to_string(&file).expect("read before");
        let mut issue = Issue::open(&path).expect("open");

        assert!(
            issue
                .set_base(1, "not-a-sha")
                .expect_err("a malformed base is refused")
                .to_string()
                .contains("commit SHA")
        );
        assert!(
            issue
                .set_merged(1, "")
                .expect_err("an empty merge commit is refused")
                .to_string()
                .contains("commit SHA")
        );
        assert_eq!(fs::read_to_string(&file).expect("read after"), before);
    }

    #[test]
    fn set_branch_inserts_the_line_after_the_last_field() {
        let (_dir, path) = issue_with(&[(1, "ready-for-agent", "None")]);
        let file = path.join("issues/01-task.md");
        let mut issue = Issue::open(&path).expect("open");

        issue
            .set_branch(1, "agent/01-a-task")
            .expect("the branch is recorded");
        let after = fs::read_to_string(&file).expect("read after");

        assert!(
            after.contains("**Category:** feature\n**Branch:** agent/01-a-task\n"),
            "the line lands after the header block: {after}"
        );
        assert_eq!(
            issue.task(1).expect("task").branch.as_deref(),
            Some("agent/01-a-task")
        );
    }

    #[test]
    fn set_branch_rewrites_the_line_it_already_wrote() {
        let (_dir, path) = issue_with(&[(1, "ready-for-agent", "None")]);
        let file = path.join("issues/01-task.md");
        let mut issue = Issue::open(&path).expect("open");
        issue.set_branch(1, "agent/01-first").expect("first");
        let first = fs::read_to_string(&file).expect("read first");

        issue.set_branch(1, "agent/01-second").expect("second");
        let second = fs::read_to_string(&file).expect("read second");

        assert_eq!(
            second,
            first.replace("**Branch:** agent/01-first", "**Branch:** agent/01-second"),
            "only the recorded branch changes"
        );
    }

    #[test]
    fn set_branch_refuses_a_branch_for_another_task() {
        let (_dir, path) = issue_with(&[(1, "ready-for-agent", "None")]);
        let file = path.join("issues/01-task.md");
        let before = fs::read_to_string(&file).expect("read before");
        let mut issue = Issue::open(&path).expect("open");
        let error = issue
            .set_branch(1, "agent/02-someone-else")
            .expect_err("a foreign branch is refused");
        assert!(
            error.to_string().contains("not a branch for task 01"),
            "{error}"
        );
        assert_eq!(fs::read_to_string(&file).expect("read after"), before);
        assert_eq!(issue.task(1).expect("task").branch, None);
    }

    #[test]
    fn the_analyze_skill_teaches_a_task_the_parser_accepts() {
        let document = crate::skill::document("analyze").expect("this build ships analyze");
        let example = indented_block(document, "Each file:")
            .replace("<title>", "A task")
            .replace("<category>", "feature");
        let task =
            Task::parse(Path::new("issues/01-a-task.md"), &example).unwrap_or_else(|error| {
                panic!("the analyze skill's example is refused: {error}\n{example}")
            });
        assert_eq!(task.number, 1);
        assert_eq!(task.title, "A task");
        assert_eq!(task.status, Status::ReadyForAgent);
        assert_eq!(task.category, "feature");
        assert!(task.blocked_by.is_empty());
    }

    /// The four-space block under `marker`, dedented: a skill document's example.
    ///
    /// The example is what an agent copies into every file, so it has to be a
    /// shape this module accepts — a doc that teaches `open` makes a run stop at
    /// the next step boundary, after `analyze`.
    fn indented_block(document: &str, marker: &str) -> String {
        let mut block = String::new();
        let mut started = false;
        for line in document.lines().skip_while(|line| !line.contains(marker)) {
            if let Some(body) = line.strip_prefix("    ") {
                started = true;
                block.push_str(body);
                block.push('\n');
            } else if started && !line.trim().is_empty() {
                break;
            }
        }
        assert!(started, "no indented example under `{marker}`");
        block
    }

    #[test]
    fn malformed_task_reports_a_clear_error() {
        let (_dir, path) = issue_with(&[(1, "finished", "None")]);
        let error = Issue::open(&path).expect_err("bad status");
        let message = error.to_string();
        assert!(message.contains("unknown status `finished`"), "{message}");
        assert!(message.contains("01-task.md"), "{message}");
    }

    #[test]
    fn a_missing_blocker_is_rejected() {
        let (_dir, path) = issue_with(&[(1, "ready-for-agent", "09")]);
        let error = Issue::open(&path).expect_err("dangling blocker");
        assert!(
            error.to_string().contains("task 09, which does not exist"),
            "{error}"
        );
    }

    #[test]
    fn attachments_are_the_folders_files_in_name_order() {
        let dir = TempDir::new();
        let issue = dir.path().join("demo");
        let folder = issue.join(ATTACHMENTS_DIR);
        fs::create_dir_all(folder.join("zz-subdirectory")).expect("attachments");
        fs::write(folder.join("shot.png"), b"png").expect("png");
        fs::write(folder.join("notes.txt"), b"notes").expect("notes");

        assert_eq!(
            attachments(&issue),
            vec![folder.join("notes.txt"), folder.join("shot.png")]
        );
    }

    #[test]
    fn an_issue_without_attachments_has_none() {
        let dir = TempDir::new();
        let issue = dir.path().join("demo");
        fs::create_dir_all(&issue).expect("issue folder");
        assert!(attachments(&issue).is_empty());
        assert!(attachments(dir.path().join("absent")).is_empty());
    }

    #[test]
    fn files_field_missing_is_an_empty_list() {
        let (_dir, issue) = issue_with(&[(1, "ready-for-agent", "None")]);
        let issue = Issue::open(&issue).expect("opens");
        assert!(issue.tasks()[0].files.is_empty());
        assert!(parse_files("# 01: x\n\n## Where it lives\n\n- `src/a.rs`\n").is_empty());
    }

    #[test]
    fn files_field_reads_a_bullet_list_under_the_bold_line() {
        let text = "# 01: x\n\n**Status:** ready-for-agent\n- **Files:**\n  - `src/b.rs`\n  - src/a.rs\n\n## Scope\n- `src/not-a-file.rs`\n";
        assert_eq!(parse_files(text), vec!["src/a.rs", "src/b.rs"]);
    }

    #[test]
    fn files_field_reads_inline_backticked_and_comma_separated_paths() {
        assert_eq!(
            parse_files("**Files:** `src/a.rs`, `src/b.rs`\n"),
            vec!["src/a.rs", "src/b.rs"]
        );
        assert_eq!(
            parse_files("**Files:** src/a.rs, src/b.rs\n"),
            vec!["src/a.rs", "src/b.rs"]
        );
        assert!(parse_files("**Files:** None\n").is_empty());
    }

    #[test]
    fn files_field_reads_a_files_heading() {
        let text =
            "# 01: x\n\n## Files\n\n- `src/a.rs`\n\n- `src/b.rs`\n\n## Done when\n- [ ] ok\n";
        assert_eq!(parse_files(text), vec!["src/a.rs", "src/b.rs"]);
    }

    #[test]
    fn files_paths_are_normalized_relative_to_the_repository_root() {
        assert_eq!(
            normalize_task_file("`./src/a.rs`").as_deref(),
            Some("src/a.rs")
        );
        assert_eq!(
            normalize_task_file("src\\a.rs").as_deref(),
            Some("src/a.rs")
        );
        assert_eq!(
            normalize_task_file("/src//a.rs").as_deref(),
            Some("src/a.rs")
        );
        assert_eq!(
            normalize_task_file("crates/x/").as_deref(),
            Some("crates/x")
        );
        assert_eq!(normalize_task_file("None"), None);
        let left = parse_files("**Files:**\n- ./src/a.rs\n- src/b.rs\n");
        let right = parse_files("**Files:** `src/a.rs`\n");
        let apart = parse_files("**Files:** `src/c.rs`\n");
        assert!(files_overlap(&left, &right));
        assert!(!files_overlap(&left, &apart));
        assert!(
            !files_overlap(&left, &[]),
            "an empty list conflicts with nothing"
        );
    }

    #[test]
    fn a_parsed_task_carries_its_files() {
        let dir = TempDir::new();
        let issue = dir.path().join("demo");
        fs::create_dir_all(issue.join("issues")).expect("issues");
        let mut text = task_text(1, "ready-for-agent", "None");
        text.push_str("\n**Files:**\n- `src/a.rs`\n");
        fs::write(issue.join("issues/01-task.md"), text).expect("write");
        let issue = Issue::open(&issue).expect("opens");
        assert_eq!(issue.tasks()[0].files, vec!["src/a.rs"]);
    }

    #[test]
    fn the_pr_field_round_trips_and_refuses_malformed_shapes() {
        let dir = TempDir::new();
        let issue_dir = dir.path().join("demo");
        fs::create_dir_all(issue_dir.join("issues")).expect("issues");
        fs::write(
            issue_dir.join("issues/01-task.md"),
            task_text(1, "ready-for-agent", "None"),
        )
        .expect("write");
        let mut issue = Issue::open(&issue_dir).expect("opens");
        let url = "https://github.com/example/repo/pull/17";
        issue
            .set_pr(
                1,
                &TaskPr {
                    number: 17,
                    url: url.to_owned(),
                    head: Some("deadbeef".to_owned()),
                },
            )
            .expect("pr recorded");
        let text = fs::read_to_string(issue_dir.join("issues/01-task.md")).expect("task");
        assert!(
            text.contains(&format!("**PR:** #17 {url} head deadbeef")),
            "{text}"
        );
        let reopened = Issue::open(&issue_dir).expect("reopens");
        assert_eq!(
            reopened.task(1).expect("task").pr,
            issue.task(1).expect("task").pr
        );
        let pr = reopened.task(1).expect("task").pr.clone().expect("pr");
        assert_eq!(pr.number, 17);
        assert_eq!(pr.head.as_deref(), Some("deadbeef"));
        assert!(pr.url_matches_number());

        // Rewriting replaces the line; the head is optional.
        let mut issue = Issue::open(&issue_dir).expect("opens");
        issue
            .set_pr(
                1,
                &TaskPr {
                    number: 21,
                    url: "https://github.com/example/repo/pull/21".to_owned(),
                    head: None,
                },
            )
            .expect("pr replaced");
        let text = fs::read_to_string(issue_dir.join("issues/01-task.md")).expect("task");
        assert!(
            text.contains("**PR:** #21 https://github.com/example/repo/pull/21\n"),
            "{text}"
        );
        assert!(!text.contains("deadbeef"), "{text}");

        // A malformed PR line is refused on load.
        let broken = text.replace(
            "**PR:** #21 https://github.com/example/repo/pull/21",
            "**PR:** 21 https://github.com/example/repo/pull/21",
        );
        fs::write(issue_dir.join("issues/01-task.md"), broken).expect("broken task");
        assert!(
            Issue::open(&issue_dir).is_err(),
            "malformed PR line is refused"
        );
        let wrong_url_number = text.replace(
            "#21 https://github.com/example/repo/pull/21",
            "#21 https://github.com/example/repo/pull/99",
        );
        fs::write(issue_dir.join("issues/01-task.md"), wrong_url_number).expect("task");
        let wrong = Issue::open(&issue_dir)
            .expect("parses")
            .task(1)
            .unwrap()
            .pr
            .clone()
            .unwrap();
        assert!(!wrong.url_matches_number());
        let bad_head = text.replace(
            "**PR:** #21 https://github.com/example/repo/pull/21",
            "**PR:** #21 https://github.com/example/repo/pull/21 head zzz",
        );
        fs::write(issue_dir.join("issues/01-task.md"), bad_head).expect("task");
        assert!(Issue::open(&issue_dir).is_err(), "bad PR head is refused");
    }
}
