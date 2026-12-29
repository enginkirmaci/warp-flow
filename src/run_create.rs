//! The pure creation layer of a New run: readiness, sources, the folder name,
//! the attachment bytes and the issue folder's `spec.md`.
//!
//! The issue folder is the protocol (ADR-0009), so creating a run means writing
//! `.scratch/<slug>/spec.md` (and every source under `attachments/`) atomically.
//! The view decides what to show; this module decides what a valid run is and
//! writes nothing for an invalid form. No view state or GPUI window is needed
//! to exercise it.
//!
//! A source is either a local file or a repository Markdown document. Sources
//! are identified by kind and path so selecting the same one twice is a
//! no-op, while two files that happen to share a basename still become distinct
//! `attachments/` copies (`README.md`, `README-2.md`, …). A non-empty request
//! alone, or one or more sources alone, is a valid run; the first source names
//! a source-only run, and its `spec.md` still carries a real heading and brief.

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use warp_flow_core::flows::FlowSet;
use warp_flow_core::graph::Workflow;

use crate::run_effort;
use crate::store::{self, FlowSource, FlowView, RunKey};

/// A request's file, already read: the bytes Create writes into the issue
/// folder and the image a chip draws, decoded once at attach time.
#[derive(Clone)]
pub struct Attachment {
    /// The file's base name, made unique against the files already attached.
    pub name: String,
    /// The mime its extension names, for `spec.md` and the chip's glyph.
    pub mime: &'static str,
    /// The bytes exactly as they were read, shared with the write and the chip.
    pub bytes: Arc<Vec<u8>>,
    /// The decoded image when the bytes are a PNG, never decoded per frame.
    pub image: Option<Arc<gpui::RenderImage>>,
}

impl Attachment {
    /// The file's path relative to the issue folder, `/`-separated.
    pub fn relative_path(&self) -> String {
        format!(
            "{}/{}",
            warp_flow_core::artifact::ATTACHMENTS_DIR,
            self.name
        )
    }

    /// The Markdown reference a document in the issue folder uses: an image is
    /// embedded, every other file is an ordinary link, and the destination is
    /// percent-escaped so a name with spaces or punctuation still resolves.
    ///
    /// The link is relative to the issue folder, where `attachments/` lives,
    /// so it keeps pointing at the copied file when the same markdown is shown
    /// from another issue document.
    pub fn markdown_reference(&self) -> String {
        let path = self.relative_path();
        let href = markdown_href(&path);
        // Escape label brackets so a name containing `](` cannot close the
        // label early and inject its own link destination.
        let label = path.replace('[', "\\[").replace(']', "\\]");
        if self.mime.starts_with("image/") {
            format!("![]({href})")
        } else {
            format!("[{label}]({href})")
        }
    }
}

/// Percent-escape a relative Markdown link destination, leaving only URL
/// unreserved bytes and the `/` separators readable. Plain attachment names
/// pass through unchanged; spaces, parentheses and other punctuation become
/// escapes so the link still ends where the image or file name ends.
fn markdown_href(path: &str) -> String {
    let mut href = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            href.push(byte as char);
        } else {
            href.push_str(&format!("%{byte:02X}"));
        }
    }
    href
}

/// The most one request file may weigh: its bytes are committed inside the
/// issue folder, so the cap keeps one screenshot from growing a run's history
/// with every attempt. It is far larger than warp-agent's 512 KB because there
/// the bytes travel base64 through the door, while here they are written to
/// disk once.
pub const MAX_ATTACHMENT_BYTES: u64 = 10 * 1024 * 1024;

/// The longest a title the form derives from a request's first line or a
/// source's title may be.
pub const TITLE_LIMIT: usize = 72;

/// Where a source comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    /// A file the person attached from the filesystem, dragged in or pasted.
    LocalFile,
    /// A Markdown document discovered under the repository root.
    RepositoryDocument,
}

/// One source selected for a run.
///
/// Discovery creates repository-document sources without reading their bytes;
/// [`Source::read`] is what turns a source into the [`Attachment`] copied into
/// the issue folder. A local source titles from its file name; a repository
/// document titles from its first H1 or, failing that, its file stem.
#[derive(Debug, Clone)]
pub struct Source {
    kind: SourceKind,
    path: PathBuf,
    label: String,
    title: String,
}

impl Source {
    /// A local file as a source, not yet read.
    ///
    /// The path must end in a file name: a folder or `..` has no name to copy
    /// the file under, so it is refused the same way [`read_attachment`] does.
    pub fn local(path: impl AsRef<Path>) -> Result<Self, String> {
        let path = path.as_ref().to_path_buf();
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .ok_or_else(|| {
                format!(
                    "{} has no file name, so it was not attached.",
                    store::display_path(&path)
                )
            })?;
        Ok(Self {
            kind: SourceKind::LocalFile,
            path,
            label: name.clone(),
            title: name,
        })
    }

    fn repository_document(root: &Path, relative: PathBuf, title: String) -> Self {
        let label = relative.to_string_lossy().replace('\\', "/");
        Self {
            kind: SourceKind::RepositoryDocument,
            path: root.join(&relative),
            label,
            title,
        }
    }

    /// What kind of source this is.
    pub fn kind(&self) -> SourceKind {
        self.kind
    }

    /// The real file on disk the source reads.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// What a person sees in a picker or tab: the relative path for a
    /// repository document, the file name for a local file.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// The title a source-only run derives from: the first H1 or file stem for
    /// a repository document, the file name for a local file.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Source identity: kind plus path. Two selections of the same file are
    /// the same source; a repository document and a local file at the same
    /// path are two different sources.
    pub fn same_as(&self, other: &Source) -> bool {
        self.kind == other.kind && self.path == other.path
    }

    /// Read the source into an [`Attachment`], named uniquely against `taken`.
    pub fn read(&self, taken: &[String]) -> Result<Attachment, String> {
        read_attachment(&self.path, taken)
    }
}

/// Append `source` unless its identity is already selected; true when added.
pub fn add_source(sources: &mut Vec<Source>, source: Source) -> bool {
    if sources.iter().any(|existing| existing.same_as(&source)) {
        return false;
    }
    sources.push(source);
    true
}

/// The Markdown documents a repository offers as sources: the root
/// `README.md` and every `.md` under `docs/`, sorted by relative path.
///
/// Hidden folders and files (a leading `.`) are not walked, and folders ignored
/// by git are excluded through `git check-ignore`; a repository whose git cannot
/// answer still discovers the files, minus the ignore rules. Titles come from
/// the document's first H1 (skipping fenced code blocks) or its file stem.
pub fn repository_documents(root: &Path) -> Vec<Source> {
    let mut relative = walk_document_paths(root);
    if !relative.is_empty() {
        let ignored = git_ignored_paths(root, &relative);
        relative.retain(|path| !ignored.contains(&path.to_string_lossy().into_owned()));
    }
    relative.sort();
    relative.dedup();
    relative
        .into_iter()
        .filter_map(|relative| {
            let path = root.join(&relative);
            if !regular_file(&path) {
                return None;
            }
            let title = document_title(&path);
            Some(Source::repository_document(root, relative, title))
        })
        .collect()
}

/// The candidate document paths under `root`, before git ignore filtering.
fn walk_document_paths(root: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let readme = PathBuf::from("README.md");
    if regular_file(&root.join(&readme)) {
        paths.push(readme);
    }
    collect_markdown(root, Path::new("docs"), &mut paths);
    paths
}

/// A file in the repository itself: symlinks are not followed out of the
/// checkout, and a folder or device is not a document.
fn regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|metadata| metadata.file_type().is_file())
        .unwrap_or(false)
}

fn collect_markdown(root: &Path, relative: &Path, paths: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(root.join(relative)) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let child = relative.join(&name);
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            collect_markdown(root, &child, paths);
        } else if file_type.is_file()
            && child
                .extension()
                .is_some_and(|extension| extension.to_str() == Some("md"))
        {
            paths.push(child);
        }
    }
}

/// Relative paths under `root` that git ignores, via one batched
/// `git check-ignore --no-index`. A failed git call returns no ignored paths,
/// so discovery still works in a plain checkout.
fn git_ignored_paths(root: &Path, candidates: &[PathBuf]) -> HashSet<String> {
    if candidates.is_empty() {
        return HashSet::new();
    }
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(root)
        .args(["check-ignore", "--no-index", "--stdin", "-z"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    warpui_kit_platform::process::hide_console(&mut command);
    let Ok(mut child) = command.spawn() else {
        return HashSet::new();
    };
    // Feed stdin on a scoped thread while this thread drains stdout via
    // `wait_with_output`: if many candidates are ignored, git's stdout would
    // fill the pipe buffer and deadlock a parent still writing stdin. A write
    // error (including BrokenPipe from an early-exiting child) simply stops the
    // feeder and lets `wait_with_output` collect the real exit status.
    let output = std::thread::scope(|scope| {
        if let Some(mut stdin) = child.stdin.take() {
            scope.spawn(move || {
                for candidate in candidates {
                    let written = stdin
                        .write_all(candidate.to_string_lossy().as_bytes())
                        .and_then(|()| stdin.write_all(b"\0"));
                    if written.is_err() {
                        break;
                    }
                }
            });
        }
        child.wait_with_output()
    });
    let Ok(output) = output else {
        return HashSet::new();
    };
    if !output.status.success() && output.status.code() != Some(1) {
        return HashSet::new();
    }
    output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
        .map(|entry| String::from_utf8_lossy(entry).into_owned())
        .collect()
}

/// A document's title: its first H1, else its file stem.
fn document_title(path: &Path) -> String {
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    fs::read_to_string(path)
        .ok()
        .and_then(|text| first_h1(&text))
        .unwrap_or(stem)
}

/// The first non-empty H1 outside a fenced code block.
fn first_h1(text: &str) -> Option<String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut fence: Option<(char, usize)> = None;
    for line in text.lines() {
        let trimmed = line.trim_start_matches([' ', '\t']);
        if let Some((marker, length)) = fence {
            let run = trimmed
                .chars()
                .take_while(|character| *character == marker)
                .count();
            if run >= length && trimmed[run..].trim().is_empty() {
                fence = None;
            }
            continue;
        }
        if let Some(opening) = fence_open(trimmed) {
            fence = Some(opening);
            continue;
        }
        if let Some(title) = h1_text(line) {
            return Some(title);
        }
    }
    None
}

fn fence_open(line: &str) -> Option<(char, usize)> {
    let marker = line.chars().next()?;
    if marker != '`' && marker != '~' {
        return None;
    }
    let length = line
        .chars()
        .take_while(|character| *character == marker)
        .count();
    (length >= 3).then_some((marker, length))
}

/// An ATX H1 on one line: up to three leading spaces, one `#`, and whitespace
/// (or nothing) after it. A `#hashtag` or `##` heading is not a title.
fn h1_text(line: &str) -> Option<String> {
    let spaces = line.len() - line.trim_start_matches(' ').len();
    if spaces > 3 {
        return None;
    }
    let rest = line[spaces..].strip_prefix('#')?;
    if rest.starts_with('#') || !(rest.starts_with(' ') || rest.starts_with('\t')) {
        return None;
    }
    let stripped = rest.trim();
    let without_closing = stripped.trim_end_matches('#');
    let title = if without_closing.len() != stripped.len()
        && (without_closing.is_empty()
            || without_closing.ends_with(' ')
            || without_closing.ends_with('\t'))
    {
        without_closing.trim_end()
    } else {
        stripped
    };
    if title.is_empty() {
        None
    } else {
        Some(title.to_owned())
    }
}

/// Whether a request alone, or any source alone, is enough to create a run.
pub fn ready(request: &str, sources: &[Source]) -> bool {
    !request.trim().is_empty() || !sources.is_empty()
}

/// The words a title contributes to a folder name, or `None` when it has no
/// ASCII alphanumeric character left.
///
/// The two dozen letters Turkish adds are folded first, so a title someone
/// typed in their own language still produces a folder they recognize. Every
/// other non-ASCII character is a word break.
fn slug_words(title: &str) -> Option<String> {
    let mut slug = String::new();
    let mut gap = false;
    for character in title.trim().chars() {
        let character = match character {
            'ç' | 'Ç' => 'c',
            'ğ' | 'Ğ' => 'g',
            'ı' | 'İ' => 'i',
            'ö' | 'Ö' => 'o',
            'ş' | 'Ş' => 's',
            'ü' | 'Ü' => 'u',
            other => other,
        };
        for lower in character.to_lowercase() {
            if lower.is_ascii_alphanumeric() {
                if gap && !slug.is_empty() {
                    slug.push('-');
                }
                gap = false;
                slug.push(lower);
            } else {
                gap = true;
            }
        }
    }
    // A folder name is a handle people type in a terminal, not a title.
    let slug: String = slug.chars().take(48).collect();
    let slug = slug.trim_end_matches('-');
    (!slug.is_empty()).then(|| slug.to_owned())
}

/// The folder name a title becomes: lowercase ASCII words joined by `-`.
///
/// The two dozen letters Turkish adds are folded first, so a title someone
/// typed in their own language still produces a folder they recognize. Every
/// other non-ASCII character is a word break; an all-punctuation title falls
/// back to `run`.
pub fn slugify(title: &str) -> String {
    slug_words(title).unwrap_or_else(|| "run".to_owned())
}

/// `base`, or the first free `base-2`, `base-3`, … in `scratch`.
pub fn unique_slug(scratch: &Path, base: &str) -> String {
    let taken = |slug: &str| fs::symlink_metadata(scratch.join(slug)).is_ok();
    if !taken(base) {
        return base.to_owned();
    }
    for number in 2..=999u32 {
        let candidate = format!("{base}-{number}");
        if !taken(&candidate) {
            return candidate;
        }
    }
    // A thousand runs of the same title is not a checkout this app meets in
    // practice; the fallback still keeps the name unique instead of refusing.
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    format!("{base}-{seconds}")
}

/// The run's title: the request's first non-empty line, cut to [`TITLE_LIMIT`].
///
/// A leading `#` is stripped, as [`heading`] does, so a request that already
/// opens with a markdown heading is not doubled. A line longer than the limit
/// is cut at its last whitespace inside the limit, or hard at the limit when it
/// has none. An empty request, or a first line that is only `#`s, becomes
/// `Run`.
pub fn title_for(request: &str) -> String {
    let first = request
        .trim()
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let title = cut_title(&heading(first));
    if title.is_empty() {
        "Run".to_owned()
    } else {
        title
    }
}

/// The run's title from a request, or from the first source when the request is
/// empty; a source title is cut to [`TITLE_LIMIT`] and falls back to `Run`.
pub fn title_for_request_or_sources(request: &str, sources: &[Source]) -> String {
    if request.trim().is_empty() {
        sources
            .first()
            .map(|source| {
                // A file stem or name can contain a line break; fold it onto
                // one line so `title:` and the `#` heading stay the same line.
                let folded = source
                    .title()
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                cut_title(&folded)
            })
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| "Run".to_owned())
    } else {
        title_for(request)
    }
}

/// Cut `title` to [`TITLE_LIMIT`] characters, at a word boundary when it has
/// one inside the limit and hard when it does not.
fn cut_title(title: &str) -> String {
    let mut chars = title.chars();
    let mut kept: String = chars.by_ref().take(TITLE_LIMIT).collect();
    if chars.next().is_none() {
        return kept;
    }
    let cut = kept
        .char_indices()
        .rev()
        .find(|(_, character)| character.is_whitespace())
        .map(|(at, _)| at);
    if let Some(cut) = cut {
        kept.truncate(cut);
    }
    kept.trim_end().to_owned()
}

/// The folder [`create_issue`] writes for `request`, unique in `scratch`: the
/// same value the form shows before the folder exists.
pub fn folder_for(scratch: &Path, request: &str) -> String {
    unique_slug(scratch, &slugify(&title_for(request)))
}

/// The folder a source-only (or mixed) request writes for, unique in `scratch`.
pub fn folder_for_request_or_sources(scratch: &Path, request: &str, sources: &[Source]) -> String {
    unique_slug(
        scratch,
        &slugify(&title_for_request_or_sources(request, sources)),
    )
}

/// The optional title and folder name a person typed on the New run page.
///
/// A blank field is the same as leaving it alone: the derived title (the
/// request's first line, else the first source's title) and a slug derived
/// from that title are used instead. An invalid title or slug falls back the
/// same way, so a blank, punctuation-only or path-like value can never become
/// an empty heading or a folder outside `.scratch/`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunNaming<'a> {
    /// The optional title typed on the form; `None` follows the derivation.
    pub title: Option<&'a str>,
    /// The optional slug typed on the form; `None` follows the title.
    pub slug: Option<&'a str>,
}

/// The title and unique folder a run will use for its issue folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunIdentity {
    /// The `title:` front-matter value and `#` heading written into `spec.md`.
    pub title: String,
    /// The unique folder name under `.scratch/`.
    pub slug: String,
}

/// Clean a title a person typed into one safe Markdown heading and front-matter
/// line, or `None` when nothing usable remains.
///
/// Several lines are joined with a space, leading `#` markers are stripped as
/// they are for a derived title, and the result is cut to [`TITLE_LIMIT`], so
/// the title can never add a second front-matter pair or heading of its own.
pub fn sanitize_title(title: &str) -> Option<String> {
    let joined = title
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let joined = joined.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned = cut_title(&heading(&joined));
    cleaned
        .chars()
        .any(char::is_alphanumeric)
        .then_some(cleaned)
}

/// Clean a folder name a person typed, or `None` when it is blank or unsafe.
///
/// Path separators, `.` and `..` are refused outright instead of being
/// reinterpreted, and a value with no ASCII word left is refused rather than
/// silently named `run`; both callers fall back to the derived slug. Valid
/// words are folded and joined exactly as [`slugify`] does.
pub fn sanitize_slug(slug: &str) -> Option<String> {
    let trimmed = slug.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
    {
        return None;
    }
    slug_words(trimmed)
}

/// The title a run uses: a usable typed title, else the derived title.
pub fn resolve_title(request: &str, sources: &[Source], title: Option<&str>) -> String {
    title
        .and_then(sanitize_title)
        .unwrap_or_else(|| title_for_request_or_sources(request, sources))
}

/// The title and unique folder a run uses: a usable typed title/slug, else the
/// derived request or first source. Uniqueness is resolved against `scratch`
/// at the moment this runs, just as the write does.
pub fn resolve_identity(
    scratch: &Path,
    request: &str,
    sources: &[Source],
    naming: RunNaming<'_>,
) -> RunIdentity {
    let title = resolve_title(request, sources, naming.title);
    let slug_base = naming
        .slug
        .and_then(sanitize_slug)
        .unwrap_or_else(|| slugify(&title));
    RunIdentity {
        title,
        slug: unique_slug(scratch, &slug_base),
    }
}

/// The `.scratch` folder a new run for `repo` writes.
///
/// A repository configured by a subfolder still lives at its git root: the
/// scanner reads `<root>/.scratch`, so the form's preview and the write must
/// agree on that folder. A folder that is not a checkout falls back to its own
/// `.scratch`; Create refuses it with the same words either way, and the form
/// can still show a folder name before it does.
pub fn scratch_folder(repo: &Path) -> PathBuf {
    warp_flow_core::worktree::Repo::open(repo)
        .map(|opened| opened.root.join(".scratch"))
        .unwrap_or_else(|_| repo.join(".scratch"))
}

/// One usable flow the New run page offers for the selected repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlowOption {
    /// The flow's identity: a named flow's id, or the legacy flow's embedded
    /// `Workflow.name`.
    pub id: String,
    /// Whether this flow lives in the legacy `.flow/workflow.toml` slot.
    pub legacy: bool,
    /// How many steps the validated graph declares.
    pub steps: usize,
    /// How many gate steps the validated graph declares.
    pub gates: usize,
}

/// The Flow choice a repository offers on the New run page, built from the
/// store's scanned flow summaries.
///
/// Only valid flows are offered. Broken flows are reported in [`Self::broken`]
/// and never presented as usable; a repository-level discovery problem is
/// carried in [`Self::problem`] instead of fabricating a flow. The default
/// mirrors the engine's unpinned default rule over the whole flow set: the
/// legacy flow when present, else a sole flow; a broken or ambiguous default
/// has no preselection, and a valid named flow remains selectable beside a
/// broken legacy default just as [`FlowSet::resolve_selected`] allows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FlowChoices {
    /// The valid flows, in store order: legacy first, then named ids in order.
    pub options: Vec<FlowOption>,
    /// The repository default flow's id when one can be preselected, else
    /// `None` (no flows, a broken default or multiple named flows without a
    /// legacy default).
    pub default: Option<String>,
    /// The flows that were excluded, as `(label, problem)`.
    pub broken: Vec<(String, String)>,
    /// Why the repository's flow set could not be discovered at all.
    pub problem: Option<String>,
    /// Whether the repository has any flow file, valid or broken.
    pub has_flows: bool,
}

impl FlowChoices {
    /// The message for a repository with flows that cannot offer a choice:
    /// discovery failed, or every flow file is broken.
    pub fn unavailable_message(&self) -> Option<String> {
        if let Some(problem) = &self.problem {
            return Some(format!(
                "The repository's flows could not be read: {problem}"
            ));
        }
        if self.has_flows && self.options.is_empty() {
            return Some(format!(
                "No usable flow in this repository. {}",
                broken_details(&self.broken)
            ));
        }
        None
    }

    /// The honest note shown beside the Flow choice.
    ///
    /// `explicit` is the flow id a person picked, when they picked one. A
    /// picked flow that is no longer offered is called out instead of being
    /// silently replaced by the default; broken flows beside a usable choice
    /// are named; and a repository without a default says so, because the
    /// New run page requires a resolved flow and never creates an unpinned run.
    pub fn note(&self, explicit: Option<&str>) -> Option<String> {
        if !self.has_flows || self.problem.is_some() || self.options.is_empty() {
            return None;
        }
        let mut parts = Vec::new();
        if let Some(id) = explicit
            && !self.options.iter().any(|option| option.id == id)
        {
            parts.push(match self.broken.iter().find(|(label, _)| label == id) {
                Some((_, problem)) => {
                    format!("The selected flow `{id}` is no longer usable: {problem}")
                }
                None => format!(
                    "The selected flow `{id}` is no longer available in this repository; choose \
                     another."
                ),
            });
        }
        if !self.broken.is_empty() {
            parts.push(format!("Not offered: {}.", broken_details(&self.broken)));
        }
        if self.default.is_none() && explicit.is_none() {
            parts.push("No default flow here; choose one to pin it.".to_owned());
        }
        (!parts.is_empty()).then(|| parts.join(" "))
    }
}

/// `(label, problem)` pairs in one readable sentence.
fn broken_details(broken: &[(String, String)]) -> String {
    if broken.is_empty() {
        return "no flow file could be validated".to_owned();
    }
    broken
        .iter()
        .map(|(label, problem)| format!("`{label}` ({problem})"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Build the Flow choice for one repository from the store's flow summaries.
///
/// The engine owns discovery, validation and default resolution; this only
/// partitions the summaries the store already produced into usable options
/// and honest problems. A legacy flow's embedded name is its identity, so it
/// is compared as the engine compares it.
pub fn flow_choices(flows: &[FlowView], flows_problem: Option<&str>) -> FlowChoices {
    let mut choices = FlowChoices {
        problem: flows_problem.map(str::to_owned),
        has_flows: !flows.is_empty(),
        ..FlowChoices::default()
    };
    if choices.problem.is_some() {
        // The store refused the flow set (for example a duplicate identity);
        // there is no summary to choose from and none is invented here.
        return choices;
    }
    for flow in flows {
        match (&flow.id, flow.is_valid()) {
            (Some(id), true) => choices.options.push(FlowOption {
                id: id.clone(),
                legacy: flow.source == FlowSource::Legacy,
                steps: flow.steps,
                gates: flow.gates,
            }),
            (None, true) => choices
                .broken
                .push((flow.label(), "the flow has no identity".to_owned())),
            _ => choices.broken.push((
                flow.label(),
                flow.problem
                    .clone()
                    .unwrap_or_else(|| "the flow has no validated graph".to_owned()),
            )),
        }
    }
    choices.default = default_flow_id(flows);
    choices
}

/// The flow the engine's unpinned default rule would pick, if it can be
/// preselected: the legacy flow when present, else a sole flow. A broken
/// default yields `None` (never another flow), and multiple named flows
/// without a legacy default are ambiguous, so nothing is preselected.
fn default_flow_id(flows: &[FlowView]) -> Option<String> {
    if let Some(legacy) = flows.iter().find(|flow| flow.source == FlowSource::Legacy) {
        return legacy.is_valid().then(|| legacy.id.clone()).flatten();
    }
    match flows {
        [only] => only.is_valid().then(|| only.id.clone()).flatten(),
        _ => None,
    }
}

/// `name`, or `name-2`, `name-3`, … when `taken` already holds it.
///
/// The number goes before the extension (`shot.png` → `shot-2.png`), so the
/// mime still follows the name a person sees. A name with no extension — a
/// dotfile included — gets the number appended.
pub fn unique_attachment_name(taken: &[String], name: &str) -> String {
    if !taken.iter().any(|seen| seen == name) {
        return name.to_owned();
    }
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() && !extension.is_empty() => {
            (stem, Some(extension))
        }
        _ => (name, None),
    };
    let mut number = 2u32;
    loop {
        let candidate = match extension {
            Some(extension) => format!("{stem}-{number}.{extension}"),
            None => format!("{stem}-{number}"),
        };
        if !taken.iter().any(|seen| seen == &candidate) {
            return candidate;
        }
        number += 1;
    }
}

/// Read `path` into an [`Attachment`], named uniquely against `taken`.
///
/// The file is a copy's source, not a reference: a folder, a path that cannot
/// be read and a file over [`MAX_ATTACHMENT_BYTES`] are refused with a
/// sentence naming the file, and the size is checked from the metadata before
/// anything is allocated. Anything that is neither a folder nor a regular file
/// — a socket, a FIFO, a device node — is refused too: `fs::read` on one blocks
/// instead of failing, so the picker must not be allowed to hand it on.
pub fn read_attachment(path: &Path, taken: &[String]) -> Result<Attachment, String> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| {
            format!(
                "{} has no file name, so it was not attached.",
                store::display_path(path)
            )
        })?;
    let metadata =
        fs::metadata(path).map_err(|error| format!("`{name}` could not be read: {error}."))?;
    if metadata.is_dir() {
        return Err(format!("`{name}` is a folder, so it was not attached."));
    }
    if !metadata.is_file() {
        return Err(format!(
            "`{name}` is not a regular file, so it was not attached."
        ));
    }
    if metadata.len() > MAX_ATTACHMENT_BYTES {
        return Err(format!("`{name}` is over 10 MB, so it was not attached."));
    }
    let bytes = fs::read(path).map_err(|error| format!("`{name}` could not be read: {error}."))?;
    let name = unique_attachment_name(taken, &name);
    let mime = warpui_kit_core::mime_for_path(&name);
    let image = if mime.starts_with("image/") {
        warpui_kit_core::decode_png_render(&bytes)
    } else {
        None
    };
    Ok(Attachment {
        name,
        mime,
        bytes: Arc::new(bytes),
        image,
    })
}

/// Write a new issue folder for `request` and return the run key.
///
/// The folder is `<git-root>/.scratch/<slug>`: `spec.md` and, when the request
/// carries files, `attachments/` beside it. The configured spelling stays the
/// returned run key's repository, so a repository added by a subfolder still
/// matches the board's scan at its git root. Every file is written through a
/// temporary file and a rename — the scan reads the folder twice a second and
/// must never see half a document — and `spec.md` is written before the
/// workflow pin, so a pin on disk always has its `spec.md` beside it. The
/// request's first line becomes
/// the document's heading, and the rest of the request its body.
///
/// # Errors
///
/// The request is empty, an attachment's name is not a plain file name, two
/// attachments share a name, the repository is not a folder, the folder cannot
/// be created, or a file cannot be written. A failed write removes the folder
/// it just made, so the next attempt starts clean.
pub fn create_issue(
    repo: &Path,
    request: &str,
    attachments: &[Attachment],
) -> Result<RunKey, String> {
    create_issue_with_sources(repo, request, attachments, &[])
}

/// Write a new issue folder for a request, attachments and sources.
///
/// Readiness is [`ready`]: a non-empty request or at least one source. A
/// source-only run takes its title, slug and folder from the first source and
/// writes a brief naming the selected sources. Every source is read before the
/// issue folder exists, copied into `attachments/` under a unique name, and
/// listed under `## Attachments` with its mime. Duplicate source identities are
/// copied once; a failed read or write leaves no issue folder behind.
///
/// This keeps the unpinned creation path: no `<issue>/workflow.toml` is
/// written and Start resolves the repository's default flow. Use
/// [`create_issue_with_sources_and_flow`] to pin a selected flow at creation.
///
/// # Errors
///
/// Neither a request nor a source was given, an attachment's name is not a
/// plain file name, two attachments share a name, the repository is not a
/// folder, a source cannot be read, the folder cannot be created, or a file
/// cannot be written.
pub fn create_issue_with_sources(
    repo: &Path,
    request: &str,
    attachments: &[Attachment],
    sources: &[Source],
) -> Result<RunKey, String> {
    create_issue_with_sources_and_flow(repo, request, attachments, sources, None)
}

/// Write a new issue folder for a request, attachments and sources, pinning
/// `flow` into the new folder when one is selected.
///
/// `flow` names a repository flow identity (a named flow's id, or the legacy
/// flow's embedded `Workflow.name`). It is resolved and validated through the
/// engine's [`FlowSet::resolve`] before anything is written: an unknown,
/// broken or ambiguous selection returns an error and creates nothing. The
/// resolved graph is then written by the engine as `<issue>/workflow.toml`
/// before `spec.md` is written last, so the created run is pinned to the flow
/// it was created with and cannot drift when the repository flow changes.
/// With no selection the creation stays unpinned, exactly as
/// [`create_issue_with_sources`].
///
/// Every failure after the issue folder exists removes it, pin included, so a
/// failed creation leaves no partial issue folder behind.
///
/// # Errors
///
/// The same as [`create_issue_with_sources`], plus the engine's error when
/// `flow` cannot be resolved, validated or pinned.
pub fn create_issue_with_sources_and_flow(
    repo: &Path,
    request: &str,
    attachments: &[Attachment],
    sources: &[Source],
    flow: Option<&str>,
) -> Result<RunKey, String> {
    create_issue_with_sources_and_flow_and_effort(
        repo,
        request,
        attachments,
        sources,
        flow,
        RunEffort::default(),
    )
}

/// The per-run effort the New run page applies while it pins a flow.
#[derive(Clone, Copy, Debug, Default)]
pub struct RunEffort<'a> {
    /// The tier chosen in Run Setting; `None` leaves every step as declared.
    pub tier: Option<&'a str>,
    /// The cached catalog whose ladders the tier shifts on.
    pub catalog: &'a [store::CatalogEntry],
}

/// Write a new issue folder pinned to `flow` with `effort` applied to the
/// pinned graph.
///
/// The flow is resolved and validated exactly as
/// [`create_issue_with_sources_and_flow`] does. When `effort.tier` names a
/// tier on the resolved flow's merged ladder, every enabled harness step with
/// an explicit effort moves the same number of tiers in its own model's ladder
/// before the graph is pinned; the repository's `.flow/` files are never
/// written. When no shift can be built (no explicit effort, a missing model,
/// a tier the fresh ladder no longer has), the resolved flow is pinned as
/// declared rather than failing the run or substituting a value.
///
/// # Errors
///
/// The same as [`create_issue_with_sources_and_flow`].
pub fn create_issue_with_sources_and_flow_and_effort(
    repo: &Path,
    request: &str,
    attachments: &[Attachment],
    sources: &[Source],
    flow: Option<&str>,
    effort: RunEffort<'_>,
) -> Result<RunKey, String> {
    create_issue_with_naming(
        repo,
        request,
        attachments,
        sources,
        flow,
        effort,
        RunNaming::default(),
    )
}

/// Write a new issue folder pinned to `flow` with `effort` applied and the
/// optional `naming` title/slug honoured.
///
/// This is [`create_issue_with_sources_and_flow_and_effort`] plus the optional
/// fields from the New run form: a usable typed title becomes `spec.md`'s
/// `title:` and `#` heading, and a usable typed slug becomes the folder under
/// `.scratch/` (made unique when taken). A blank or unsafe title/slug falls
/// back to the derived request/first-source value exactly as though the field
/// had been left empty; a typed title with a blank slug seeds the slug from
/// that title. Every safety rule of the atomic write is unchanged.
///
/// # Errors
///
/// The same as [`create_issue_with_sources_and_flow_and_effort`].
pub fn create_issue_with_naming(
    repo: &Path,
    request: &str,
    attachments: &[Attachment],
    sources: &[Source],
    flow: Option<&str>,
    effort: RunEffort<'_>,
    naming: RunNaming<'_>,
) -> Result<RunKey, String> {
    let request = request.trim();
    if !ready(request, sources) {
        return Err("Describe what the run should do.".to_owned());
    }
    if !repo.is_dir() {
        return Err(format!(
            "{} is not a folder any more.",
            store::display_path(repo)
        ));
    }
    let root = warp_flow_core::worktree::Repo::open(repo)
        .map_err(|_| {
            format!(
                "{} is not a git repository, so a run there has no branch to merge.",
                store::display_path(repo)
            )
        })?
        .root;
    validate_attachment_names(attachments)?;
    // Resolve and validate the selected flow before the issue folder exists:
    // a broken or unknown selection must leave nothing behind.
    let pinned_flow = match flow {
        Some(selection) => {
            let resolved = resolve_pinned_flow(&root, selection)?;
            Some(apply_run_effort(resolved, effort))
        }
        None => None,
    };

    let mut unique_sources: Vec<&Source> = Vec::new();
    for source in sources {
        if !unique_sources.iter().any(|seen| seen.same_as(source)) {
            unique_sources.push(source);
        }
    }
    let mut taken: Vec<String> = attachments
        .iter()
        .map(|attachment| attachment.name.clone())
        .collect();
    let mut resolved = Vec::with_capacity(unique_sources.len());
    let mut labels = Vec::with_capacity(unique_sources.len());
    for source in &unique_sources {
        let attachment = source.read(&taken)?;
        taken.push(attachment.name.clone());
        resolved.push(attachment);
        labels.push(source.label().to_owned());
    }
    let mut all_attachments = attachments.to_vec();
    all_attachments.extend(resolved);
    // Source-derived attachments carry file names from disk, which can contain
    // control characters on Unix; validate the merged list before any folder
    // exists, not only the caller-supplied `attachments`.
    validate_attachment_names(&all_attachments)?;

    let scratch = root.join(".scratch");
    fs::create_dir_all(&scratch)
        .map_err(|error| format!("could not create {}: {error}", scratch.display()))?;
    // Match `resolve_identity`'s derivation, then claim the folder atomically
    // with `create_dir` rather than an `.exists()` check followed by a create:
    // two concurrent creators cannot both win `base`, and a taken name (file,
    // folder or dangling symlink — `create_dir` reports AlreadyExists for all)
    // falls through to the next `-N` suffix. Both derived and typed slugs are
    // made unique here, matching the preview's `resolve_identity` contract.
    let title = resolve_title(request, sources, naming.title);
    let base_slug = naming
        .slug
        .and_then(sanitize_slug)
        .unwrap_or_else(|| slugify(&title));
    let mut claimed = None;
    for attempt in 0..9_999u32 {
        let candidate_slug = if attempt == 0 {
            base_slug.clone()
        } else {
            format!("{base_slug}-{}", attempt + 1)
        };
        let candidate = scratch.join(&candidate_slug);
        match fs::create_dir(&candidate) {
            Ok(()) => {
                claimed = Some((candidate_slug, candidate));
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("could not create {}: {error}", candidate.display())),
        }
    }
    let Some((slug, issue)) = claimed else {
        return Err(format!(
            "could not find a free run folder for `{base_slug}` in {}",
            scratch.display()
        ));
    };

    let spec = spec_document_for(&title, request, &labels, &all_attachments);
    // `is_issue_folder` counts the pinned `workflow.toml` alone as an issue
    // folder, so write the pin last: a scanner that sees the pin also sees a
    // complete, already-renamed `spec.md` (and attachments are already done).
    let written = write_attachments(&issue, &all_attachments)
        .and_then(|()| write_atomic_bytes(&issue.join("spec.md"), spec.as_bytes()))
        .and_then(|()| write_pinned_flow(&issue, pinned_flow.as_ref()));
    if let Err(error) = written {
        // A folder that holds `attachments/` needs `remove_dir_all`; one file
        // of a run is not a run, so nothing of it is left behind.
        let _ = fs::remove_dir_all(&issue);
        return Err(error);
    }

    Ok(RunKey {
        repo: repo.to_path_buf(),
        id: slug,
    })
}

/// Apply `effort` to a resolved graph, or leave it as declared when the shift
/// cannot be built.
fn apply_run_effort(workflow: Workflow, effort: RunEffort<'_>) -> Workflow {
    let Some(tier) = effort.tier else {
        return workflow;
    };
    match run_effort::plan(&workflow, effort.catalog, Some(tier)) {
        Ok(plan) => plan.workflow,
        Err(_) => workflow,
    }
}

/// Resolve and validate `flow` in `root` through the engine.
fn resolve_pinned_flow(root: &Path, flow: &str) -> Result<Workflow, String> {
    let set = FlowSet::discover(root).map_err(|error| error.to_string())?;
    let resolved = set.resolve(Some(flow)).map_err(|error| error.to_string())?;
    resolved
        .workflow
        .validate()
        .map_err(|error| error.to_string())?;
    Ok(resolved.workflow)
}

/// Pin the resolved graph into the issue folder through the engine.
///
/// The engine owns both the pin's path
/// ([`warp_flow_core::layout::pinned_workflow`]) and its atomic write
/// ([`Workflow::write`]); the creation layer never builds or writes the pin
/// itself.
fn write_pinned_flow(issue: &Path, workflow: Option<&Workflow>) -> Result<(), String> {
    let Some(workflow) = workflow else {
        return Ok(());
    };
    workflow
        .write(warp_flow_core::layout::pinned_workflow(issue))
        .map_err(|error| error.to_string())
}

/// Every attachment name must be a plain, unique file name in the issue folder.
fn validate_attachment_names(attachments: &[Attachment]) -> Result<(), String> {
    for (index, attachment) in attachments.iter().enumerate() {
        let name = attachment.name.as_str();
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.contains('/')
            || name.contains('\\')
        {
            return Err(format!(
                "`{name}` is not a file name, so the run was not created."
            ));
        }
        if name.chars().any(char::is_control) {
            return Err(format!(
                "`{name}` contains a control or line-break character, so the run was not created."
            ));
        }
        if attachments[..index]
            .iter()
            .any(|earlier| earlier.name == attachment.name)
        {
            return Err(format!(
                "`{name}` is attached twice, so the run was not created."
            ));
        }
    }
    Ok(())
}

/// Write every attachment under `<issue>/attachments`, in attach order.
fn write_attachments(issue: &Path, attachments: &[Attachment]) -> Result<(), String> {
    if attachments.is_empty() {
        return Ok(());
    }
    let folder = issue.join(warp_flow_core::artifact::ATTACHMENTS_DIR);
    fs::create_dir(&folder)
        .map_err(|error| format!("could not create {}: {error}", folder.display()))?;
    for attachment in attachments {
        write_atomic_bytes(&folder.join(&attachment.name), attachment.bytes.as_slice())?;
    }
    Ok(())
}

/// The `spec.md` for `request`, whose first line is `title`, and the request's
/// files when it has any.
///
/// The document opens with a `title:` front-matter pair naming the run, then
/// the `# <title>` heading, so the brief still reads as one: the title is the
/// run's identity (the scan and the engine read that key first), and a
/// section heading further down cannot rename it.
///
/// When the first line's [`heading`] is the title (nothing was cut), the line
/// is not repeated: the body is the request after it. When the line was cut to
/// [`TITLE_LIMIT`], the whole request stays as the body so nothing typed is
/// lost. An empty body writes the heading alone. `attachments`, when not empty,
/// follows the body as an `## Attachments` section — one line per file in
/// attach order, an image embedded as `![](attachments/<name>)` and any other
/// file linked as `[attachments/<name>](attachments/<name>) — <mime>` — and
/// with none the document is the front matter and the brief, nothing else.
pub fn spec_document(title: &str, request: &str, attachments: &[Attachment]) -> String {
    spec_document_for(title, request, &[], attachments)
}

/// The `spec.md` for a request or source-only run: a source-only run has a
/// real brief naming its sources between the heading and `## Attachments`.
fn spec_document_for(
    title: &str,
    request: &str,
    source_labels: &[String],
    attachments: &[Attachment],
) -> String {
    let request = request.trim();
    let first = request.lines().next().unwrap_or_default();
    let body = if heading(first) == title {
        request
            .split_once('\n')
            .map_or("", |(_, rest)| rest)
            .trim_start()
    } else {
        request
    };
    let mut document = if let Some(front) = front_matter(title) {
        format!("{front}\n# {title}\n")
    } else {
        format!("# {title}\n")
    };
    if body.is_empty() {
        if !source_labels.is_empty() {
            document.push_str(&format!("\n{}\n", source_brief(source_labels)));
        }
    } else {
        document.push_str(&format!("\n{body}\n"));
    }
    if !attachments.is_empty() {
        document.push_str("\n## Attachments\n\n");
        for attachment in attachments {
            if attachment.mime.starts_with("image/") {
                document.push_str(&attachment.markdown_reference());
                document.push('\n');
            } else {
                document.push_str(&format!(
                    "- {} — {}\n",
                    attachment.markdown_reference(),
                    attachment.mime,
                ));
            }
        }
    }
    document
}

/// The one `title:` front-matter line naming the run, or nothing when `title`
/// is blank (a blank value would be written as no title at all, so the heading
/// is the one name the document has).
///
/// Front matter is one `key: value` line per pair, so a line break would split
/// it or inject a second pair; it is collapsed to a space. The title is stored
/// as a plain single-line scalar that can never reach the fence or a second
/// line: `---`, `:` and `#` cannot break the block, and the parser's own reader
/// takes the whole rest of the line, so the value reads back as typed.
fn front_matter(title: &str) -> Option<String> {
    let title: String = title
        .replace("\r\n", " ")
        .replace(['\r', '\n'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if title.is_empty() {
        return None;
    }
    // The engine's parser keeps everything after the colon, so `#`, `"` and a
    // trailing `# comment` all read back as written; the line is plain.
    Some(format!("---\ntitle: {title}\n---"))
}

/// The one-line brief a source-only `spec.md` carries: the selected sources,
/// named in their selection order.
fn source_brief(labels: &[String]) -> String {
    let named = labels
        .iter()
        .map(|label| format!("`{label}`"))
        .collect::<Vec<_>>()
        .join(", ");
    if labels.len() == 1 {
        format!("This run was created from the selected source: {named}.")
    } else {
        format!("This run was created from the selected sources: {named}.")
    }
}

/// Write `bytes` to `path` through a temporary file in the same folder and a
/// rename.
///
/// The pure creation layer's one writer: the scan reads the issue folder twice
/// a second, so no reader may see half a file. The parent folder is created
/// when it is missing and the rename is what makes the file appear whole.
fn write_atomic_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)
            .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "artifact".to_owned());
    // Unique per process and call: a fixed `.{name}.tmp-warp-flow` clobbers an
    // attachment literally named `.{name}.tmp-warp-flow` when `name` follows it.
    let (temp, mut file) = loop {
        let temp = path.with_file_name(format!(
            ".{name}.tmp.{}.{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
        {
            Ok(file) => break (temp, file),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("could not write {}: {error}", temp.display())),
        }
    };
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = written {
        let _ = fs::remove_file(&temp);
        return Err(format!("could not write {}: {error}", temp.display()));
    }
    fs::rename(&temp, path).map_err(|error| {
        let _ = fs::remove_file(&temp);
        format!("could not replace {}: {error}", path.display())
    })
}

/// The title as a single heading line: the first line, without the `#` a
/// person may have typed out of habit.
fn heading(title: &str) -> String {
    title
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .trim_start_matches('#')
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::{SystemTime, UNIX_EPOCH};

    /// A 1×1 RGBA PNG: small enough to inline, real enough for the decoder.
    const TINY_PNG: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0xfc,
        0xcf, 0xc0, 0x50, 0x0f, 0x00, 0x04, 0x85, 0x01, 0x80, 0x84, 0xa9, 0x8c, 0x21, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    /// An attachment named `name`: the create's guards run on names the reader
    /// itself never makes, so the test builds the value by hand.
    fn attachment(name: &str) -> Attachment {
        Attachment {
            name: name.to_owned(),
            mime: "text/plain",
            bytes: Arc::new(b"a file".to_vec()),
            image: None,
        }
    }

    /// A throwaway folder under the system temp dir.
    fn scratch(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "warpflow-new-run-test-{name}-{}-{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("test folder");
        path
    }

    fn git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .status()
            .expect("the test needs git");
        assert!(status.success(), "git {args:?} failed");
    }

    /// A repository with real-looking Markdown documents, plus hidden, ignored,
    /// non-Markdown and outside-`docs` files that discovery must not list.
    fn docs_repo() -> (PathBuf, PathBuf) {
        let dir = scratch("docs");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);
        fs::write(repo.join("README.md"), "# Warp Flow\n\nA run.\n").expect("readme");
        fs::write(repo.join("notes.md"), "# Root notes\n").expect("root notes");
        fs::create_dir_all(repo.join("docs/nested")).expect("docs folders");
        fs::create_dir_all(repo.join("docs/.hidden")).expect("hidden folder");
        fs::create_dir_all(repo.join("docs/ignored")).expect("ignored folder");
        fs::write(repo.join("docs/README.md"), "# Docs home\n").expect("docs readme");
        fs::write(
            repo.join("docs/guide.md"),
            "# User guide\n\nHow to use it.\n",
        )
        .expect("guide");
        fs::write(
            repo.join("docs/levels.md"),
            "## Section\n\n# Actual title\n",
        )
        .expect("levels");
        fs::write(
            repo.join("docs/fenced.md"),
            "```md\n# Not a heading\n```\n\n# Real heading\n",
        )
        .expect("fenced");
        fs::write(repo.join("docs/nested/notes.md"), "No heading here.\n").expect("nested notes");
        fs::write(repo.join("docs/.hidden/secret.md"), "# Hidden\n").expect("hidden");
        fs::write(repo.join("docs/nested/.hidden.md"), "# Hidden file\n").expect("hidden file");
        fs::write(repo.join("docs/ignored/secret.md"), "# Ignored\n").expect("ignored");
        fs::write(repo.join("docs/notes.txt"), "not markdown\n").expect("not markdown");
        fs::write(repo.join(".gitignore"), "docs/ignored/\n").expect("gitignore");
        (dir, repo)
    }

    fn labels(sources: &[Source]) -> Vec<String> {
        sources
            .iter()
            .map(|source| source.label().to_owned())
            .collect()
    }

    fn titles(sources: &[Source]) -> Vec<String> {
        sources
            .iter()
            .map(|source| source.title().to_owned())
            .collect()
    }

    #[test]
    fn a_title_becomes_ascii_words() {
        assert_eq!(slugify("Fixing the Login Retry!"), "fixing-the-login-retry");
        assert_eq!(slugify("  Two  spaces  "), "two-spaces");
    }

    #[test]
    fn a_turkish_title_keeps_its_words() {
        assert_eq!(slugify("Giriş ekranını düzelt"), "giris-ekranini-duzelt");
        assert_eq!(slugify("ÇĞİÖŞÜ"), "cgiosu");
    }

    #[test]
    fn an_empty_or_punctuation_title_is_run() {
        assert_eq!(slugify(""), "run");
        assert_eq!(slugify("!!!"), "run");
        assert_eq!(slugify("#"), "run");
    }

    #[test]
    fn a_taken_folder_gets_the_next_number() {
        let dir = scratch("unique");
        assert_eq!(unique_slug(&dir, "first-run"), "first-run");
        fs::create_dir(dir.join("first-run")).expect("first");
        assert_eq!(unique_slug(&dir, "first-run"), "first-run-2");
        fs::create_dir(dir.join("first-run-2")).expect("second");
        assert_eq!(unique_slug(&dir, "first-run"), "first-run-3");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_requests_first_line_names_the_run() {
        assert_eq!(
            title_for("# Fix the login\nBecause the retry loops."),
            "Fix the login"
        );
        assert_eq!(title_for("\n\n  Second line  \nthird line"), "Second line");
        assert_eq!(title_for(""), "Run");
        assert_eq!(title_for(" \n\t\n"), "Run");
        assert_eq!(title_for("#"), "Run");
        assert_eq!(title_for("#   \nbody"), "Run");
    }

    #[test]
    fn a_long_first_line_is_cut_at_a_word() {
        let request = "word ".repeat(20);
        let title = "word ".repeat(13) + "word";
        assert_eq!(title_for(&request), title);
        assert_eq!(
            spec_document(&title_for(&request), &request, &[]),
            format!(
                "---\ntitle: {title}\n---\n# {title}\n\n{}\n",
                request.trim()
            )
        );

        let request = "x".repeat(80);
        let title = "x".repeat(72);
        assert_eq!(title_for(&request), title);
        assert_eq!(
            spec_document(&title_for(&request), &request, &[]),
            format!("---\ntitle: {title}\n---\n# {title}\n\n{request}\n")
        );
    }

    #[test]
    fn a_turkish_request_keeps_its_words() {
        let dir = scratch("turkish-request");
        assert_eq!(title_for("Giriş ekranını düzelt"), "Giriş ekranını düzelt");
        assert_eq!(
            folder_for(&dir, "Giriş ekranını düzelt"),
            "giris-ekranini-duzelt"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_untransliterable_request_gets_a_unique_folder() {
        let dir = scratch("japanese-request");
        assert_eq!(title_for("日本語の依頼"), "日本語の依頼");
        assert_eq!(folder_for(&dir, "日本語の依頼"), "run");
        fs::create_dir(dir.join("run")).expect("the first run folder");
        assert_eq!(folder_for(&dir, "日本語の依頼"), "run-2");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_issue_folder_carries_the_request() {
        let dir = scratch("create");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);

        let key = create_issue(
            &repo,
            "Probe the new run form\nCreate a run from the screen.\n",
            &[],
        )
        .expect("issue created");
        assert_eq!(key.id, "probe-the-new-run-form");
        let spec = fs::read_to_string(repo.join(".scratch/probe-the-new-run-form/spec.md"))
            .expect("spec.md");
        assert_eq!(
            spec,
            "---\ntitle: Probe the new run form\n---\n# Probe the new run form\n\n\
             Create a run from the screen.\n"
        );

        // a first line that already is a heading is not doubled
        let key = create_issue(&repo, "# Fix the login\nBecause the retry loops.\n", &[])
            .expect("heading request");
        assert_eq!(key.id, "fix-the-login");
        assert_eq!(
            fs::read_to_string(repo.join(".scratch/fix-the-login/spec.md")).expect("spec.md"),
            "---\ntitle: Fix the login\n---\n# Fix the login\n\nBecause the retry loops.\n"
        );

        // the same title again lands beside the first, never over it
        let next = create_issue(&repo, "Probe the new run form\n", &[]).expect("second issue");
        assert_eq!(next.id, "probe-the-new-run-form-2");
        assert_eq!(
            fs::read_to_string(repo.join(".scratch/probe-the-new-run-form-2/spec.md"))
                .expect("spec.md"),
            "---\ntitle: Probe the new run form\n---\n# Probe the new run form\n"
        );

        let error = create_issue(&repo, "  ", &[]).expect_err("an empty request is refused");
        assert_eq!(error, "Describe what the run should do.");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_preview_and_the_write_share_the_folder() {
        let dir = scratch("share");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);
        let request = "Probe the new run form\nCreate a run from the screen.";
        let preview = folder_for(&repo.join(".scratch"), request);
        let key = create_issue(&repo, request, &[]).expect("issue created");
        assert_eq!(preview, key.id);
        assert!(
            repo.join(".scratch")
                .join(&key.id)
                .join("spec.md")
                .is_file()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_becomes_an_attachment() {
        let dir = scratch("attachment");
        let notes = dir.join("notes.txt");
        fs::write(&notes, "the failing log").expect("notes");
        let attachment = read_attachment(&notes, &[]).expect("text read");
        assert_eq!(attachment.name, "notes.txt");
        assert_eq!(attachment.mime, "text/plain");
        assert_eq!(attachment.bytes.as_slice(), b"the failing log");
        assert!(attachment.image.is_none());

        let shot = dir.join("shot.png");
        fs::write(&shot, TINY_PNG).expect("png");
        let attachment = read_attachment(&shot, &[]).expect("png read");
        assert_eq!(attachment.name, "shot.png");
        assert_eq!(attachment.mime, "image/png");
        assert_eq!(attachment.bytes.as_slice(), TINY_PNG);
        // decoded once here, so the chip draws a frame without decoding it
        assert!(attachment.image.is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_file_with_the_same_name_gets_a_number() {
        let mut taken = Vec::new();
        assert_eq!(unique_attachment_name(&taken, "shot.png"), "shot.png");
        taken.push("shot.png".to_owned());
        assert_eq!(unique_attachment_name(&taken, "shot.png"), "shot-2.png");
        taken.push("shot-2.png".to_owned());
        assert_eq!(unique_attachment_name(&taken, "shot.png"), "shot-3.png");

        // a name with no extension, a dotfile included, gets the number appended
        let no_extension = vec!["notes".to_owned(), "notes-2".to_owned()];
        assert_eq!(unique_attachment_name(&no_extension, "notes"), "notes-3");
        assert_eq!(
            unique_attachment_name(&[".env".to_owned()], ".env"),
            ".env-2"
        );
    }

    #[test]
    fn a_folder_and_an_oversized_file_are_refused() {
        let dir = scratch("refused");
        let folder = dir.join("folder");
        fs::create_dir(&folder).expect("folder");
        let error = read_attachment(&folder, &[])
            .err()
            .expect("a folder is refused");
        assert_eq!(error, "`folder` is a folder, so it was not attached.");

        let oversized = dir.join("big.bin");
        let file = fs::File::create(&oversized).expect("big file");
        file.set_len(MAX_ATTACHMENT_BYTES + 1).expect("extend");
        drop(file);
        // The cap is read from the metadata, so the bytes are never touched:
        // the refusal is the size sentence, not a read error, even though a
        // sparse file this size would read fine.
        let error = read_attachment(&oversized, &[])
            .err()
            .expect("an oversized file is refused");
        assert_eq!(error, "`big.bin` is over 10 MB, so it was not attached.");

        let error = read_attachment(&dir.join("absent.txt"), &[])
            .err()
            .expect("missing file");
        assert!(
            error.starts_with("`absent.txt` could not be read: "),
            "{error}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_path_without_a_file_name_is_refused() {
        // `..` names no file, so there is no name to land the copy under and
        // the refusal says what was passed rather than naming a made-up file.
        let error = read_attachment(Path::new(".."), &[])
            .err()
            .expect("a path with no file name is refused");
        assert_eq!(error, ".. has no file name, so it was not attached.");

        let error =
            Source::local(Path::new("..")).expect_err("a source path with no file name is refused");
        assert_eq!(error, ".. has no file name, so it was not attached.");
    }

    /// A socket is the non-regular file a test can make without an external
    /// command, and `fs::metadata` reports it without blocking — which is the
    /// point of the refusal: `fs::read` on one would hang the read.
    #[cfg(unix)]
    #[test]
    fn a_non_regular_file_is_refused() {
        let dir = scratch("non-regular");
        let socket = dir.join("agent.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).expect("socket");
        let error = read_attachment(&socket, &[])
            .err()
            .expect("a socket is refused");
        assert_eq!(
            error,
            "`agent.sock` is not a regular file, so it was not attached."
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// The written brief names the run in its front matter, so the scan and
    /// the engine read one schema instead of guessing from the first heading.
    #[test]
    fn a_new_brief_names_the_run_in_its_front_matter() {
        let spec = spec_document("Fix the login", "Fix the login", &[]);
        assert_eq!(spec, "---\ntitle: Fix the login\n---\n# Fix the login\n");
        let document = warp_flow_core::artifact::Document::parse(&spec).expect("parses");
        assert_eq!(document.front.get("title"), Some("Fix the login"));
        assert_eq!(
            document.front.iter().count(),
            1,
            "the block holds the title only"
        );
        assert_eq!(
            document.body, "# Fix the login\n",
            "the brief still has its heading"
        );

        // A title with `:` or a line break cannot break the block: the pair is
        // one line and the declared value is the whole title.
        let spec = spec_document("Retry: the loop\nsecond line", "", &[]);
        assert_eq!(
            spec,
            "---\ntitle: Retry: the loop second line\n---\n# Retry: the loop\nsecond line\n"
        );
        let document = warp_flow_core::artifact::Document::parse(&spec).expect("parses");
        assert_eq!(
            document.front.get("title"),
            Some("Retry: the loop second line")
        );

        // `---` and `#` in a title are value text, not structure.
        let spec = spec_document("Plan --- and # tags", "", &[]);
        assert_eq!(
            spec,
            "---\ntitle: Plan --- and # tags\n---\n# Plan --- and # tags\n"
        );
        let document = warp_flow_core::artifact::Document::parse(&spec).expect("parses");
        assert_eq!(document.front.get("title"), Some("Plan --- and # tags"));
    }

    #[test]
    fn an_attachment_section_follows_an_empty_body() {
        assert_eq!(
            spec_document("A heading", "A heading", &[attachment("notes.txt")]),
            "---\ntitle: A heading\n---\n# A heading\n\n## Attachments\n\n- [attachments/notes.txt](attachments/notes.txt) — text/plain\n"
        );
    }

    #[test]
    fn images_are_embedded_and_other_attachments_are_linked() {
        let shot = Attachment {
            name: "shot (2).png".to_owned(),
            mime: "image/png",
            bytes: Arc::new(Vec::new()),
            image: None,
        };
        assert_eq!(
            spec_document("Shots", "Shots", &[shot, attachment("notes.txt")]),
            "---\ntitle: Shots\n---\n# Shots\n\n## Attachments\n\n![](attachments/shot%20%282%29.png)\n- [attachments/notes.txt](attachments/notes.txt) — text/plain\n"
        );
    }

    #[test]
    fn a_new_issue_folder_carries_its_attachments() {
        let dir = scratch("attachments-create");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);

        let notes = dir.join("notes.txt");
        fs::write(&notes, "the failing log").expect("notes");
        let shot = dir.join("shot.png");
        fs::write(&shot, TINY_PNG).expect("png");
        let attachments = vec![
            read_attachment(&notes, &[]).expect("notes read"),
            read_attachment(&shot, &[]).expect("png read"),
        ];

        let key = create_issue(
            &repo,
            "Attach the log\nSo the step can read it.",
            &attachments,
        )
        .expect("issue created");
        let issue = repo.join(".scratch").join(&key.id);
        assert_eq!(
            fs::read(issue.join("attachments/notes.txt")).expect("notes bytes"),
            b"the failing log"
        );
        assert_eq!(
            fs::read(issue.join("attachments/shot.png")).expect("png bytes"),
            TINY_PNG
        );
        assert_eq!(
            fs::read_to_string(issue.join("spec.md")).expect("spec.md"),
            "---\ntitle: Attach the log\n---\n# Attach the log\n\nSo the step can read it.\n\n## Attachments\n\n- [attachments/notes.txt](attachments/notes.txt) — text/plain\n![](attachments/shot.png)\n"
        );
        assert_eq!(
            warp_flow_core::artifact::attachments(&issue),
            vec![
                issue
                    .join(warp_flow_core::artifact::ATTACHMENTS_DIR)
                    .join("notes.txt"),
                issue
                    .join(warp_flow_core::artifact::ATTACHMENTS_DIR)
                    .join("shot.png"),
            ]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_attachment_name_that_is_a_path_is_refused() {
        let dir = scratch("attachment-path");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);

        for name in ["", ".", "..", "x/y", "x\\y"] {
            let error = create_issue(&repo, "A guarded request", &[attachment(name)])
                .expect_err("a name that is not a file name is refused");
            assert_eq!(
                error,
                format!("`{name}` is not a file name, so the run was not created.")
            );
        }
        assert!(!repo.join(".scratch/a-guarded-request").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_same_attachment_name_twice_is_refused() {
        let dir = scratch("attachment-twice");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);

        let error = create_issue(
            &repo,
            "A doubled request",
            &[attachment("notes.txt"), attachment("notes.txt")],
        )
        .expect_err("a name attached twice is refused");
        assert_eq!(
            error,
            "`notes.txt` is attached twice, so the run was not created."
        );
        assert!(!repo.join(".scratch/a-doubled-request").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_attachment_write_removes_the_folder() {
        let dir = scratch("failed-write");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);

        // 300 characters is over the filesystem's name limit, so the write
        // fails after the folder and its attachments directory exist.
        let name = format!("{}.txt", "a".repeat(300));
        let error = create_issue(&repo, "An unwritable request", &[attachment(&name)])
            .expect_err("the write fails");
        assert!(error.contains("could not write"), "{error}");
        assert!(!repo.join(".scratch/an-unwritable-request").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn repository_documents_are_readme_and_docs_markdown_in_order() {
        let (dir, repo) = docs_repo();
        let documents = repository_documents(&repo);
        assert_eq!(
            labels(&documents),
            vec![
                "README.md",
                "docs/README.md",
                "docs/fenced.md",
                "docs/guide.md",
                "docs/levels.md",
                "docs/nested/notes.md",
            ],
            "only README.md and docs/**/*.md, sorted by relative path: no root \
             notes, hidden folders, ignored folders or non-Markdown files"
        );
        assert_eq!(
            titles(&documents),
            vec![
                "Warp Flow",
                "Docs home",
                "Real heading",
                "User guide",
                "Actual title",
                "notes",
            ],
            "the first H1 names the document; a document without one falls back \
             to its file stem"
        );
        for source in &documents {
            assert_eq!(source.kind(), SourceKind::RepositoryDocument);
            assert_eq!(
                source.path(),
                repo.join(source.label()),
                "a repository source points at the real file"
            );
        }
        assert_eq!(labels(&repository_documents(&repo)), labels(&documents));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_local_source_titles_from_its_file_name() {
        let dir = scratch("local-source");
        let notes = dir.join("notes.txt");
        fs::write(&notes, "the failing log\n").expect("notes");
        let source = Source::local(&notes).expect("local source");
        assert_eq!(source.kind(), SourceKind::LocalFile);
        assert_eq!(source.label(), "notes.txt");
        assert_eq!(source.title(), "notes.txt");
        assert_eq!(source.path(), notes);
        assert_eq!(
            title_for_request_or_sources("", std::slice::from_ref(&source)),
            "notes.txt"
        );
        assert_eq!(
            folder_for_request_or_sources(&dir, "", std::slice::from_ref(&source)),
            "notes-txt"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn source_identity_is_kind_and_path() {
        let (dir, repo) = docs_repo();
        let documents = repository_documents(&repo);
        let document = documents[0].clone();
        let local = Source::local(repo.join("README.md")).expect("local source");
        assert!(document.same_as(&document.clone()));
        assert!(
            !document.same_as(&local),
            "the same path picked as a repository document and as a local file \
             is two different sources"
        );

        let mut sources = Vec::new();
        assert!(add_source(&mut sources, document.clone()));
        assert!(
            !add_source(&mut sources, document.clone()),
            "a source already selected is not added again"
        );
        assert!(add_source(&mut sources, local));
        assert_eq!(sources.len(), 2);

        let other = Source::local(repo.join("docs/README.md")).expect("other local");
        assert!(
            !document.same_as(&other),
            "a different path is a different source"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn readiness_is_a_prompt_or_a_source() {
        let dir = scratch("ready");
        let notes = dir.join("notes.txt");
        fs::write(&notes, "notes").expect("notes");
        let source = Source::local(&notes).expect("source");
        assert!(ready("Do the thing", &[]));
        assert!(ready("", std::slice::from_ref(&source)));
        assert!(ready("Do the thing", std::slice::from_ref(&source)));
        assert!(!ready("", &[]));
        assert!(!ready(" \n\t", &[]));
        assert_eq!(title_for_request_or_sources("", &[]), "Run");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn source_only_title_and_slug_come_from_the_first_source() {
        let (dir, repo) = docs_repo();
        let documents = repository_documents(&repo);
        assert_eq!(title_for_request_or_sources("", &documents), "Warp Flow");
        assert_eq!(
            folder_for_request_or_sources(&repo.join(".scratch"), "", &documents),
            "warp-flow"
        );
        // A request still names the run when both are present.
        assert_eq!(
            title_for_request_or_sources("Fix the login\nbody", &documents),
            "Fix the login"
        );

        // A long source title is cut at the same word boundary as a request.
        fs::create_dir_all(repo.join("docs")).expect("docs");
        fs::write(
            repo.join("docs/long.md"),
            format!("# {}\n", "word ".repeat(20)),
        )
        .expect("long");
        let long = repository_documents(&repo)
            .into_iter()
            .find(|source| source.label() == "docs/long.md")
            .expect("the long document");
        assert_eq!(
            title_for_request_or_sources("", std::slice::from_ref(&long)),
            "word ".repeat(13) + "word"
        );

        // An untransliterable source title falls back to a unique folder.
        fs::write(repo.join("docs/japanese.md"), "# 日本語の依頼\n").expect("japanese");
        let japanese = repository_documents(&repo)
            .into_iter()
            .find(|source| source.label() == "docs/japanese.md")
            .expect("the japanese document");
        let scratch = repo.join(".scratch");
        assert_eq!(
            folder_for_request_or_sources(&scratch, "", std::slice::from_ref(&japanese)),
            "run"
        );
        fs::create_dir_all(scratch.join("run")).expect("the first run folder");
        assert_eq!(
            folder_for_request_or_sources(&scratch, "", std::slice::from_ref(&japanese)),
            "run-2"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn source_only_creation_copies_every_source_and_names_them() {
        let dir = scratch("source-only");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);
        fs::write(repo.join("README.md"), "# Warp Flow\n\nWhat it is.\n").expect("readme");
        fs::create_dir_all(repo.join("docs")).expect("docs");
        fs::write(
            repo.join("docs/guide.md"),
            "# User guide\n\nHow to use it.\n",
        )
        .expect("guide");
        let notes = dir.join("notes.txt");
        fs::write(&notes, "the failing log\n").expect("notes");
        let mut sources = repository_documents(&repo);
        sources.push(Source::local(&notes).expect("notes source"));

        let key = create_issue_with_sources(&repo, "", &[], &sources)
            .expect("a source alone creates the issue");
        assert_eq!(key.id, "warp-flow");
        assert_eq!(key.repo, repo);
        let issue = repo.join(".scratch/warp-flow");
        assert_eq!(
            fs::read(issue.join("attachments/README.md")).expect("readme bytes"),
            b"# Warp Flow\n\nWhat it is.\n"
        );
        assert_eq!(
            fs::read(issue.join("attachments/guide.md")).expect("guide bytes"),
            b"# User guide\n\nHow to use it.\n"
        );
        assert_eq!(
            fs::read(issue.join("attachments/notes.txt")).expect("notes bytes"),
            b"the failing log\n"
        );
        assert_eq!(
            fs::read_to_string(issue.join("spec.md")).expect("spec.md"),
            "---\ntitle: Warp Flow\n---\n# Warp Flow\n\nThis run was created from the selected sources: `README.md`, `docs/guide.md`, `notes.txt`.\n\n## Attachments\n\n- [attachments/README.md](attachments/README.md) — text/plain\n- [attachments/guide.md](attachments/guide.md) — text/plain\n- [attachments/notes.txt](attachments/notes.txt) — text/plain\n"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn colliding_source_basenames_get_unique_attachment_names() {
        let dir = scratch("source-collision");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);
        fs::write(repo.join("README.md"), "# Root readme\n").expect("root");
        fs::create_dir_all(repo.join("docs")).expect("docs");
        fs::write(repo.join("docs/README.md"), "# Docs readme\n").expect("docs");
        let local = dir.join("README.md");
        fs::write(&local, "# Local readme\n").expect("local");
        let mut sources = repository_documents(&repo);
        sources.push(Source::local(&local).expect("local source"));
        assert_eq!(sources.len(), 3);

        let key = create_issue_with_sources(&repo, "", &[], &sources).expect("issue");
        assert_eq!(key.id, "root-readme");
        let issue = repo.join(".scratch/root-readme");
        assert_eq!(
            fs::read(issue.join("attachments/README.md")).expect("first"),
            b"# Root readme\n"
        );
        assert_eq!(
            fs::read(issue.join("attachments/README-2.md")).expect("second"),
            b"# Docs readme\n"
        );
        assert_eq!(
            fs::read(issue.join("attachments/README-3.md")).expect("third"),
            b"# Local readme\n"
        );
        let spec = fs::read_to_string(issue.join("spec.md")).expect("spec");
        assert!(spec.contains("- [attachments/README.md](attachments/README.md) — text/plain"));
        assert!(spec.contains("- [attachments/README-2.md](attachments/README-2.md) — text/plain"));
        assert!(spec.contains("- [attachments/README-3.md](attachments/README-3.md) — text/plain"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_duplicate_source_is_copied_once() {
        let dir = scratch("duplicate-source");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);
        let notes = dir.join("notes.txt");
        fs::write(&notes, "once\n").expect("notes");
        let source = Source::local(&notes).expect("source");
        let sources = vec![source.clone(), source];
        assert_eq!(sources.len(), 2);

        let key = create_issue_with_sources(&repo, "Use the notes", &[], &sources).expect("issue");
        assert_eq!(key.id, "use-the-notes");
        let issue = repo.join(".scratch/use-the-notes");
        assert_eq!(
            fs::read(issue.join("attachments/notes.txt")).expect("bytes"),
            b"once\n"
        );
        let spec = fs::read_to_string(issue.join("spec.md")).expect("spec");
        assert_eq!(
            spec.lines()
                .filter(|line| line.contains("attachments/notes.txt"))
                .count(),
            1,
            "a duplicate source identity is copied and listed once: {spec}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_request_with_a_source_keeps_the_request_heading_and_copies_the_source() {
        let dir = scratch("request-source");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);
        let notes = dir.join("notes.txt");
        fs::write(&notes, "log\n").expect("notes");
        let source = Source::local(&notes).expect("source");

        let key = create_issue_with_sources(
            &repo,
            "# Fix the login\nBecause the retry loops.\n",
            &[],
            std::slice::from_ref(&source),
        )
        .expect("issue");
        assert_eq!(key.id, "fix-the-login");
        let issue = repo.join(".scratch/fix-the-login");
        assert_eq!(
            fs::read(issue.join("attachments/notes.txt")).expect("notes"),
            b"log\n"
        );
        assert_eq!(
            fs::read_to_string(issue.join("spec.md")).expect("spec"),
            "---\ntitle: Fix the login\n---\n# Fix the login\n\nBecause the retry loops.\n\n## Attachments\n\n- [attachments/notes.txt](attachments/notes.txt) — text/plain\n"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_request_without_a_source_is_refused() {
        let dir = scratch("nothing");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);
        let error =
            create_issue_with_sources(&repo, "  ", &[], &[]).expect_err("nothing to create");
        assert_eq!(error, "Describe what the run should do.");
        assert!(!repo.join(".scratch").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_source_read_leaves_no_partial_folder() {
        let dir = scratch("source-failure");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);
        let source = Source::local(dir.join("missing.txt")).expect("source handle");
        let error = create_issue_with_sources(
            &repo,
            "Read the missing file",
            &[],
            std::slice::from_ref(&source),
        )
        .expect_err("a missing source is refused");
        assert!(
            error.starts_with("`missing.txt` could not be read: "),
            "{error}"
        );
        assert!(!repo.join(".scratch/read-the-missing-file").exists());
        assert!(
            !repo.join(".scratch").exists(),
            "nothing is created before every source reads"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// A minimal valid gate-only flow named `name` at `revision`.
    fn flow_toml(name: &str, revision: u32) -> String {
        format!(
            "schema = 3\nname = \"{name}\"\nrevision = {revision}\n\n[[step]]\n\
             id = \"check\"\nkind = \"gate\"\ncommand = \"true\"\ndepends_on = []\n"
        )
    }

    /// Write `flow_toml(name, revision)` into `source` under `repo`.
    fn seed_flow(repo: &Path, source: warp_flow_core::flows::FlowRef, name: &str, revision: u32) {
        let path = warp_flow_core::flows::flow_path(repo, &source);
        fs::create_dir_all(path.parent().expect(".flow")).expect(".flow folder");
        fs::write(path, flow_toml(name, revision)).expect("flow file");
    }

    /// The catalog the effort tests shift on: one harness, one model, three
    /// tiers.
    fn effort_catalog() -> Vec<store::CatalogEntry> {
        vec![store::CatalogEntry {
            id: "opencode-v2".to_owned(),
            label: "opencode v2".to_owned(),
            models: vec![store::CatalogModelEntry {
                key: "m/a".to_owned(),
                variants: vec!["low".to_owned(), "high".to_owned(), "max".to_owned()],
            }],
            agents: Vec::new(),
        }]
    }

    /// A valid flow with three explicit harness efforts on one ladder.
    fn harness_flow_toml(name: &str, revision: u32) -> String {
        format!(
            "schema = 3\nname = \"{name}\"\nrevision = {revision}\n\n\
             [[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\
             harness = \"opencode-v2\"\nmodel = \"m/a\"\neffort = \"max\"\n\n\
             [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\n\
             harness = \"opencode-v2\"\nmodel = \"m/a\"\neffort = \"low\"\n\n\
             [[step]]\nid = \"review\"\nkind = \"harness\"\nskill = \"review\"\n\
             harness = \"opencode-v2\"\nmodel = \"m/a\"\neffort = \"high\"\n"
        )
    }

    /// A throwaway repository with one legacy flow, plus its containing
    /// scratch folder so the test can clean both up.
    fn repo_with_legacy_flow(name: &str, flow_name: &str, revision: u32) -> (PathBuf, PathBuf) {
        let dir = scratch(name);
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);
        seed_flow(
            &repo,
            warp_flow_core::flows::FlowRef::Legacy,
            flow_name,
            revision,
        );
        (dir, repo)
    }

    #[test]
    fn flow_choices_offer_only_valid_flows_with_the_engine_default() {
        use warp_flow_core::flows::FlowRef;

        let dir = scratch("flow-choices");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);
        seed_flow(&repo, FlowRef::Legacy, "implement", 3);
        seed_flow(&repo, FlowRef::Named("review".to_owned()), "review", 5);
        seed_flow(&repo, FlowRef::Named("release".to_owned()), "release", 2);

        let snapshot = store::scan(std::slice::from_ref(&repo));
        let view = &snapshot.repos[0];
        assert_eq!(view.flows_problem, None);
        let choices = flow_choices(&view.flows, view.flows_problem.as_deref());
        assert!(choices.has_flows);
        assert_eq!(choices.problem, None);
        assert_eq!(
            choices
                .options
                .iter()
                .map(|option| option.id.as_str())
                .collect::<Vec<_>>(),
            ["implement", "release", "review"],
            "legacy first, then named ids in store order"
        );
        let legacy = &choices.options[0];
        assert!(legacy.legacy);
        assert_eq!((legacy.steps, legacy.gates), (1, 1));
        assert_eq!(
            choices.default.as_deref(),
            Some("implement"),
            "the legacy flow is the default when present"
        );
        assert!(choices.broken.is_empty());
        assert_eq!(choices.note(None), None, "the legacy default needs no note");
        assert_eq!(choices.unavailable_message(), None);
        let _ = fs::remove_dir_all(&dir);

        // A sole named flow is the default when there is no legacy flow.
        let dir = scratch("flow-choices-sole");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);
        seed_flow(&repo, FlowRef::Named("review".to_owned()), "review", 7);
        let snapshot = store::scan(std::slice::from_ref(&repo));
        let choices = flow_choices(
            &snapshot.repos[0].flows,
            snapshot.repos[0].flows_problem.as_deref(),
        );
        assert_eq!(
            choices
                .options
                .iter()
                .map(|option| option.id.as_str())
                .collect::<Vec<_>>(),
            ["review"]
        );
        assert_eq!(choices.default.as_deref(), Some("review"));
        let _ = fs::remove_dir_all(&dir);

        // Multiple named flows with no legacy default are ambiguous: nothing
        // is preselected, and the page says so.
        let dir = scratch("flow-choices-ambiguous");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);
        seed_flow(&repo, FlowRef::Named("review".to_owned()), "review", 1);
        seed_flow(&repo, FlowRef::Named("run".to_owned()), "run", 1);
        let snapshot = store::scan(std::slice::from_ref(&repo));
        let choices = flow_choices(
            &snapshot.repos[0].flows,
            snapshot.repos[0].flows_problem.as_deref(),
        );
        assert_eq!(choices.options.len(), 2);
        assert_eq!(choices.default, None);
        let note = choices.note(None).expect("no-default note");
        assert!(note.contains("No default flow"), "{note}");
        assert!(note.contains("choose one to pin it"), "{note}");
        assert!(!note.contains("unpinned"), "{note}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn flow_choices_exclude_broken_flows_and_report_them_honestly() {
        use warp_flow_core::flows::FlowRef;

        // A broken legacy default does not hide a valid named flow, does not
        // become selectable, and is not replaced as the default.
        let dir = scratch("flow-choices-broken-legacy");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);
        let folder = warp_flow_core::layout::dir(&repo);
        fs::create_dir_all(&folder).expect(".flow folder");
        fs::write(
            warp_flow_core::layout::workflow_file(&repo),
            flow_toml("implement", 1).replace("depends_on = []", "depends_on = [\"missing\"]"),
        )
        .expect("broken legacy");
        seed_flow(&repo, FlowRef::Named("review".to_owned()), "review", 2);
        let snapshot = store::scan(std::slice::from_ref(&repo));
        let choices = flow_choices(
            &snapshot.repos[0].flows,
            snapshot.repos[0].flows_problem.as_deref(),
        );
        assert_eq!(
            choices
                .options
                .iter()
                .map(|option| option.id.as_str())
                .collect::<Vec<_>>(),
            ["review"],
            "only the valid named flow is offered"
        );
        assert_eq!(
            choices.default, None,
            "a broken legacy default is never replaced by another flow"
        );
        assert_eq!(choices.broken.len(), 1);
        assert_eq!(choices.broken[0].0, "implement");
        assert!(choices.broken[0].1.contains("missing"));
        let note = choices.note(None).expect("broken-flow note");
        assert!(note.contains("Not offered"), "{note}");
        assert!(
            note.contains("implement") && note.contains("missing"),
            "{note}"
        );
        let stale = choices.note(Some("gone")).expect("stale selection note");
        assert!(
            stale.contains("`gone`") && stale.contains("no longer available"),
            "{stale}"
        );
        assert_eq!(choices.unavailable_message(), None);
        let _ = fs::remove_dir_all(&dir);

        // A broken extra flow beside a valid legacy default is excluded while
        // the legacy default stays preselected.
        let dir = scratch("flow-choices-broken-extra");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);
        seed_flow(&repo, FlowRef::Legacy, "implement", 1);
        let folder = warp_flow_core::layout::dir(&repo);
        fs::write(folder.join("broken.toml"), "not toml").expect("broken named");
        let snapshot = store::scan(std::slice::from_ref(&repo));
        let choices = flow_choices(
            &snapshot.repos[0].flows,
            snapshot.repos[0].flows_problem.as_deref(),
        );
        assert_eq!(
            choices
                .options
                .iter()
                .map(|option| option.id.as_str())
                .collect::<Vec<_>>(),
            ["implement"]
        );
        assert_eq!(choices.default.as_deref(), Some("implement"));
        assert_eq!(choices.broken.len(), 1);
        assert_eq!(choices.broken[0].0, "broken");
        let _ = fs::remove_dir_all(&dir);

        // Every flow broken: nothing is offered and the page says why.
        let dir = scratch("flow-choices-all-broken");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);
        let folder = warp_flow_core::layout::dir(&repo);
        fs::create_dir_all(&folder).expect(".flow folder");
        fs::write(folder.join("malformed.toml"), "not toml").expect("malformed");
        let snapshot = store::scan(std::slice::from_ref(&repo));
        let choices = flow_choices(
            &snapshot.repos[0].flows,
            snapshot.repos[0].flows_problem.as_deref(),
        );
        assert!(choices.options.is_empty());
        assert_eq!(choices.default, None);
        let message = choices.unavailable_message().expect("unavailable message");
        assert!(message.contains("No usable flow"), "{message}");
        assert!(message.contains("malformed"), "{message}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn flow_choices_report_an_unreadable_flow_set_without_inventing_one() {
        use warp_flow_core::flows::FlowRef;

        let dir = scratch("flow-choices-unreadable");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);
        seed_flow(&repo, FlowRef::Legacy, "review", 1);
        // The named slot reuses the legacy identity: discovery refuses the set.
        seed_flow(&repo, FlowRef::Named("review".to_owned()), "review", 1);
        let snapshot = store::scan(std::slice::from_ref(&repo));
        let view = &snapshot.repos[0];
        assert!(view.flows.is_empty());
        assert!(view.flows_problem.is_some());
        let choices = flow_choices(&view.flows, view.flows_problem.as_deref());
        assert!(choices.options.is_empty());
        assert_eq!(choices.default, None);
        let message = choices.unavailable_message().expect("unavailable message");
        assert!(
            message.contains("duplicate flow name `review`"),
            "{message}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_selected_flow_is_pinned_before_spec_md_with_its_identity_and_revision() {
        use warp_flow_core::flows::FlowRef;

        let (dir, repo) = repo_with_legacy_flow("pin-selected", "implement", 3);
        seed_flow(&repo, FlowRef::Named("review".to_owned()), "review", 7);

        let key = create_issue_with_sources_and_flow(
            &repo,
            "Pin the chosen graph",
            &[],
            &[],
            Some("review"),
        )
        .expect("issue created");
        let issue = repo.join(".scratch").join(&key.id);
        assert_eq!(key.id, "pin-the-chosen-graph");
        assert_eq!(
            fs::read_to_string(issue.join("spec.md")).expect("spec.md"),
            "---\ntitle: Pin the chosen graph\n---\n# Pin the chosen graph\n",
            "spec.md carries no flow field"
        );
        let pin = warp_flow_core::layout::pinned_workflow(&issue);
        assert_eq!(pin, issue.join("workflow.toml"));
        let pinned = Workflow::read(&pin).expect("the pin reads");
        assert_eq!(pinned.name, "review", "the pin carries the chosen identity");
        assert_eq!(pinned.revision, 7, "the repository flow's revision is kept");
        let source = Workflow::read(warp_flow_core::layout::named_flow_file(&repo, "review"))
            .expect("the source flow reads");
        assert_eq!(
            pinned, source,
            "the pinned graph is the selected flow's graph"
        );

        // The legacy flow is selected by its embedded name too.
        let key = create_issue_with_sources_and_flow(
            &repo,
            "Pin the legacy graph",
            &[],
            &[],
            Some("implement"),
        )
        .expect("legacy selection creates");
        let pinned = Workflow::read(warp_flow_core::layout::pinned_workflow(
            repo.join(".scratch").join(&key.id),
        ))
        .expect("legacy pin reads");
        assert_eq!(pinned.name, "implement");
        assert_eq!(pinned.revision, 3);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn creation_without_a_selected_flow_stays_unpinned() {
        let (dir, repo) = repo_with_legacy_flow("unpinned-create", "implement", 4);

        let key =
            create_issue_with_sources(&repo, "Leave the run unpinned", &[], &[]).expect("wrapper");
        let issue = repo.join(".scratch").join(&key.id);
        assert!(
            !issue.join("workflow.toml").exists(),
            "the existing no-flow wrapper writes no pin"
        );
        assert_eq!(
            fs::read_to_string(issue.join("spec.md")).expect("spec.md"),
            "---\ntitle: Leave the run unpinned\n---\n# Leave the run unpinned\n"
        );

        let key = create_issue_with_sources_and_flow(&repo, "Explicitly unpinned", &[], &[], None)
            .expect("explicit no-flow creation");
        assert!(
            !repo
                .join(".scratch")
                .join(&key.id)
                .join("workflow.toml")
                .exists(),
            "an explicit None writes no pin either"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_broken_or_missing_selected_flow_creates_nothing() {
        use warp_flow_core::flows::FlowRef;

        let (dir, repo) = repo_with_legacy_flow("pin-failure", "implement", 1);
        seed_flow(&repo, FlowRef::Named("review".to_owned()), "review", 2);
        fs::write(
            warp_flow_core::layout::named_flow_file(&repo, "review"),
            flow_toml("review", 2).replace("depends_on = []", "depends_on = [\"missing\"]"),
        )
        .expect("broken selected flow");

        let error =
            create_issue_with_sources_and_flow(&repo, "Broken flow run", &[], &[], Some("review"))
                .expect_err("a broken selected flow is refused");
        assert!(error.contains("review"), "{error}");
        assert!(error.contains("broken"), "{error}");
        assert!(error.contains("missing"), "{error}");
        assert!(
            !repo.join(".scratch").exists(),
            "a refused flow creates no issue folder or .scratch debris"
        );

        let error =
            create_issue_with_sources_and_flow(&repo, "Missing flow run", &[], &[], Some("gone"))
                .expect_err("an unknown selected flow is refused");
        assert!(error.contains("no flow named `gone`"), "{error}");
        assert!(!repo.join(".scratch").exists());

        // The valid legacy flow is still selectable after the refusals.
        let key = create_issue_with_sources_and_flow(
            &repo,
            "Valid flow run",
            &[],
            &[],
            Some("implement"),
        )
        .expect("a valid selection creates");
        assert!(
            repo.join(".scratch")
                .join(&key.id)
                .join("workflow.toml")
                .is_file()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pinned_create_keeps_attachments_sources_and_slug() {
        let (dir, repo) = repo_with_legacy_flow("pin-with-sources", "implement", 2);
        fs::write(repo.join("README.md"), "# Readme\n").expect("readme");
        let notes = dir.join("notes.txt");
        fs::write(&notes, "the failing log\n").expect("notes");
        let attachment = read_attachment(&notes, &[]).expect("notes read");
        let source = Source::local(repo.join("README.md")).expect("readme source");

        let key = create_issue_with_sources_and_flow(
            &repo,
            "Pinned with sources",
            &[attachment],
            std::slice::from_ref(&source),
            Some("implement"),
        )
        .expect("issue created");
        assert_eq!(key.id, "pinned-with-sources");
        let issue = repo.join(".scratch").join(&key.id);
        assert_eq!(
            fs::read(issue.join("attachments/notes.txt")).expect("notes copied"),
            b"the failing log\n"
        );
        assert_eq!(
            fs::read(issue.join("attachments/README.md")).expect("source copied"),
            b"# Readme\n"
        );
        assert_eq!(
            fs::read_to_string(issue.join("spec.md")).expect("spec.md"),
            "---\ntitle: Pinned with sources\n---\n# Pinned with sources\n\n\
             This run was created from the selected source: `README.md`.\n\n## Attachments\n\n- [attachments/notes.txt](attachments/notes.txt) \
             — text/plain\n- [attachments/README.md](attachments/README.md) — text/plain\n"
        );
        let pinned =
            Workflow::read(warp_flow_core::layout::pinned_workflow(&issue)).expect("pin reads");
        assert_eq!(pinned.name, "implement");
        assert_eq!(pinned.revision, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_run_effort_shift_is_pinned_and_the_repository_flow_stays_untouched() {
        let (dir, repo) = repo_with_legacy_flow("effort-shift", "implement", 3);
        let source_path = warp_flow_core::layout::workflow_file(&repo);
        fs::write(&source_path, harness_flow_toml("implement", 3)).expect("harness flow");
        let before = fs::read(&source_path).expect("source bytes");
        let catalog = effort_catalog();

        let key = create_issue_with_sources_and_flow_and_effort(
            &repo,
            "Shift the run effort",
            &[],
            &[],
            Some("implement"),
            RunEffort {
                tier: Some("high"),
                catalog: &catalog,
            },
        )
        .expect("issue created");

        let issue = repo.join(".scratch").join(&key.id);
        let pinned =
            Workflow::read(warp_flow_core::layout::pinned_workflow(&issue)).expect("the pin reads");
        let efforts: Vec<Option<&str>> = pinned
            .steps
            .iter()
            .map(|step| step.effort.as_deref())
            .collect();
        assert_eq!(
            efforts,
            vec![Some("high"), Some("low"), Some("low")],
            "the pin carries the shifted efforts"
        );
        assert_eq!((pinned.name.as_str(), pinned.revision), ("implement", 3));
        assert_eq!(
            fs::read(&source_path).expect("source bytes after create"),
            before,
            "the repository's flow file is never written"
        );
        assert!(issue.join("spec.md").is_file());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_flow_max_tier_pins_the_graph_as_declared() {
        let (dir, repo) = repo_with_legacy_flow("effort-default", "implement", 3);
        let source_path = warp_flow_core::layout::workflow_file(&repo);
        fs::write(&source_path, harness_flow_toml("implement", 3)).expect("harness flow");
        let source = Workflow::read(&source_path).expect("source reads");
        let catalog = effort_catalog();

        let key = create_issue_with_sources_and_flow_and_effort(
            &repo,
            "Use the flow effort",
            &[],
            &[],
            Some("implement"),
            RunEffort {
                tier: Some("max"),
                catalog: &catalog,
            },
        )
        .expect("issue created");
        let issue = repo.join(".scratch").join(&key.id);
        let pinned =
            Workflow::read(warp_flow_core::layout::pinned_workflow(&issue)).expect("the pin reads");
        assert_eq!(pinned, source, "the flow's own max is no shift");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_effort_choice_that_cannot_apply_falls_back_to_the_declared_flow() {
        let (dir, repo) = repo_with_legacy_flow("effort-fallback", "implement", 3);
        let source_path = warp_flow_core::layout::workflow_file(&repo);
        fs::write(&source_path, harness_flow_toml("implement", 3)).expect("harness flow");
        let source = Workflow::read(&source_path).expect("source reads");
        let catalog = effort_catalog();
        let empty: Vec<store::CatalogEntry> = Vec::new();

        for (name, tier, used) in [
            ("off-ladder", Some("off"), catalog.as_slice()),
            ("no-models", Some("high"), empty.as_slice()),
        ] {
            let key = create_issue_with_sources_and_flow_and_effort(
                &repo,
                name,
                &[],
                &[],
                Some("implement"),
                RunEffort {
                    tier,
                    catalog: used,
                },
            )
            .expect("issue created");
            let issue = repo.join(".scratch").join(&key.id);
            let pinned = Workflow::read(warp_flow_core::layout::pinned_workflow(&issue))
                .expect("the pin reads");
            assert_eq!(pinned, source, "{name}: falls back to the flow as declared");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_typed_title_and_slug_are_honoured_in_the_folder_and_spec() {
        let dir = scratch("typed-naming");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);

        let key = create_issue_with_naming(
            &repo,
            "Ship the onboarding flow\nExplain the task first.\n",
            &[],
            &[],
            None,
            RunEffort::default(),
            RunNaming {
                title: Some("Custom onboarding title"),
                slug: Some("Custom Slug"),
            },
        )
        .expect("issue created");
        assert_eq!(key.id, "custom-slug");
        let spec = fs::read_to_string(repo.join(".scratch/custom-slug/spec.md")).expect("spec.md");
        assert_eq!(
            spec,
            "---\ntitle: Custom onboarding title\n---\n# Custom onboarding title\n\n\
             Ship the onboarding flow\nExplain the task first.\n"
        );
        assert!(
            !repo
                .join(".scratch")
                .join("ship-the-onboarding-flow")
                .exists(),
            "the derived slug is not also written"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_title_is_made_safe_for_one_heading_and_front_matter_line() {
        assert_eq!(
            sanitize_title("## Two\nlines\twith   spaces").as_deref(),
            Some("Two lines with spaces")
        );
        assert_eq!(sanitize_title("   \n\t "), None);
        assert_eq!(sanitize_title("#   "), None);
        let long = "word ".repeat(20);
        let cut = sanitize_title(&long).expect("a long title is kept");
        assert!(cut.chars().count() <= TITLE_LIMIT, "{cut}");
        assert!(!cut.contains('\n'));
    }

    #[test]
    fn a_typed_slug_rejects_paths_and_falls_back_for_invalid_values() {
        assert_eq!(sanitize_slug("  My Run  ").as_deref(), Some("my-run"));
        assert_eq!(
            sanitize_slug("giriş ekranı").as_deref(),
            Some("giris-ekrani")
        );
        assert_eq!(sanitize_slug(""), None);
        assert_eq!(sanitize_slug("   "), None);
        assert_eq!(sanitize_slug("!!!"), None);
        assert_eq!(sanitize_slug("."), None);
        assert_eq!(sanitize_slug(".."), None);
        assert_eq!(sanitize_slug("../outside"), None);
        assert_eq!(sanitize_slug("nested/folder"), None);
        assert_eq!(sanitize_slug("nested\\folder"), None);
    }

    #[test]
    fn a_typed_slug_is_made_unique_and_blank_naming_falls_back_to_the_request() {
        let dir = scratch("typed-unique");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);
        let scratch = repo.join(".scratch");

        // A typed title with no typed slug derives the slug from the title.
        let identity = resolve_identity(
            &scratch,
            "Ship the onboarding flow",
            &[],
            RunNaming {
                title: Some("Custom onboarding title"),
                slug: None,
            },
        );
        assert_eq!(identity.title, "Custom onboarding title");
        assert_eq!(identity.slug, "custom-onboarding-title");

        // Blank or unsafe fields fall back to the derived title/slug.
        for naming in [
            RunNaming {
                title: Some("  "),
                slug: Some("   "),
            },
            RunNaming {
                title: None,
                slug: Some("../outside"),
            },
            RunNaming {
                title: Some("!!!"),
                slug: Some("!!!"),
            },
        ] {
            let identity = resolve_identity(&scratch, "Ship the onboarding flow", &[], naming);
            assert_eq!(identity.title, "Ship the onboarding flow");
            assert_eq!(identity.slug, "ship-the-onboarding-flow");
        }

        // The same typed slug twice lands beside itself, never over it.
        let first = create_issue_with_naming(
            &repo,
            "First request",
            &[],
            &[],
            None,
            RunEffort::default(),
            RunNaming {
                title: Some("First title"),
                slug: Some("shared-slug"),
            },
        )
        .expect("first issue");
        assert_eq!(first.id, "shared-slug");
        let second = create_issue_with_naming(
            &repo,
            "Second request",
            &[],
            &[],
            None,
            RunEffort::default(),
            RunNaming {
                title: Some("Second title"),
                slug: Some("shared-slug"),
            },
        )
        .expect("second issue");
        assert_eq!(second.id, "shared-slug-2");
        assert!(
            fs::read_to_string(scratch.join("shared-slug-2/spec.md"))
                .expect("second spec")
                .starts_with("---\ntitle: Second title\n---\n# Second title\n"),
        );

        // A path-like slug writes a derived folder inside `.scratch/` and
        // nothing outside it.
        let escaped = create_issue_with_naming(
            &repo,
            "Escape attempt",
            &[],
            &[],
            None,
            RunEffort::default(),
            RunNaming {
                title: None,
                slug: Some("../../outside"),
            },
        )
        .expect("fallback issue");
        assert_eq!(escaped.id, "escape-attempt");
        assert!(scratch.join("escape-attempt/spec.md").is_file());
        assert!(!repo.join("outside").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn typed_naming_uses_the_first_source_when_the_request_is_empty() {
        let (dir, repo) = docs_repo();
        let documents = repository_documents(&repo);
        let identity = resolve_identity(
            &repo.join(".scratch"),
            "",
            &documents,
            RunNaming {
                title: Some("Named from a source"),
                slug: Some("source-named"),
            },
        );
        assert_eq!(identity.title, "Named from a source");
        assert_eq!(identity.slug, "source-named");
        let fallback = resolve_identity(
            &repo.join(".scratch"),
            "",
            &documents,
            RunNaming {
                title: Some(""),
                slug: Some("!!!"),
            },
        );
        assert_eq!(fallback.title, "Warp Flow");
        assert_eq!(fallback.slug, "warp-flow");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_temp_named_attachment_and_its_base_both_survive_create() {
        let dir = scratch("temp-collision");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);

        let first = Attachment {
            name: ".a.tmp-warp-flow".to_owned(),
            mime: "text/plain",
            bytes: Arc::new(b"first attachment bytes".to_vec()),
            image: None,
        };
        let second = Attachment {
            name: "a".to_owned(),
            mime: "text/plain",
            bytes: Arc::new(b"second attachment bytes".to_vec()),
            image: None,
        };
        let key = create_issue(&repo, "Temp names collide", &[first, second])
            .expect("both attachments are written");
        let issue = repo.join(".scratch").join(&key.id);
        assert_eq!(
            fs::read(issue.join("attachments/.a.tmp-warp-flow")).expect("dotfile attachment"),
            b"first attachment bytes"
        );
        assert_eq!(
            fs::read(issue.join("attachments/a")).expect("plain attachment"),
            b"second attachment bytes"
        );
        let spec = fs::read_to_string(issue.join("spec.md")).expect("spec.md");
        assert!(
            spec.contains("[attachments/.a.tmp-warp-flow](attachments/.a.tmp-warp-flow)"),
            "{spec}"
        );
        assert!(spec.contains("[attachments/a](attachments/a)"), "{spec}");
        assert!(
            !issue.join("attachments/.tmp-a.tmp-warp-flow").exists(),
            "no leftover temp files"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn control_characters_in_attachment_names_are_refused() {
        let dir = scratch("control-name");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);

        for name in ["a\nb.md", "a\rb.md", "a\0b.md", "a\tb.md", "\u{7}bell"] {
            let error = create_issue(&repo, "Control characters", &[attachment(name)])
                .expect_err("control characters are refused");
            assert!(
                error.contains("contains a control or line-break character"),
                "{name:?}: {error}"
            );
        }
        assert!(!repo.join(".scratch/control-characters").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_source_with_a_control_character_file_name_is_refused_before_create() {
        let dir = scratch("source-control-name");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);

        let source_path = dir.join("line\nbreak.md");
        fs::write(&source_path, "# Line break\n").expect("source file");
        let source = Source::local(&source_path).expect("local source");
        let error = create_issue_with_sources(&repo, "", &[], std::slice::from_ref(&source))
            .expect_err("source attachment with newline is refused");
        assert!(
            error.contains("contains a control or line-break character"),
            "{error}"
        );
        assert!(!repo.join(".scratch/line-break-md").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn markdown_link_labels_escape_brackets_without_changing_plain_names() {
        let evil = attachment("a[b](c).md");
        assert_eq!(
            evil.markdown_reference(),
            "[attachments/a\\[b\\](c).md](attachments/a%5Bb%5D%28c%29.md)"
        );
        let plain = attachment("foo.txt");
        assert_eq!(
            plain.markdown_reference(),
            "[attachments/foo.txt](attachments/foo.txt)"
        );
    }

    #[test]
    fn a_multiline_source_title_folds_to_one_line_for_front_matter_and_heading() {
        let dir = scratch("multiline-source-title");
        let source = Source {
            kind: SourceKind::LocalFile,
            path: dir.join("stem"),
            label: "stem".to_owned(),
            title: "  First line\n\n   second line  \n third ".to_owned(),
        };
        let title = title_for_request_or_sources("", std::slice::from_ref(&source));
        assert_eq!(title, "First line second line third");
        assert!(!title.contains('\n'));
        let spec = spec_document(&title, "", &[]);
        assert!(
            spec.starts_with(
                "---\ntitle: First line second line third\n---\n# First line second line third\n"
            ),
            "{spec}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_creators_with_the_same_slug_all_get_their_own_folder() {
        let dir = scratch("concurrent-slugs");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);

        let repo_path = &repo;
        let keys = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|index| {
                    scope.spawn(move || {
                        create_issue_with_naming(
                            repo_path,
                            &format!("Concurrent title\nThread {index}"),
                            &[],
                            &[],
                            None,
                            RunEffort::default(),
                            RunNaming {
                                title: Some("Shared title"),
                                slug: None,
                            },
                        )
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| {
                    handle
                        .join()
                        .expect("creator did not panic")
                        .expect("run created")
                })
                .collect::<Vec<_>>()
        });

        let mut ids: Vec<&str> = keys.iter().map(|key| key.id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 8, "every creator got a distinct slug: {ids:?}");
        for key in &keys {
            assert!(
                repo.join(".scratch")
                    .join(&key.id)
                    .join("spec.md")
                    .is_file(),
                "spec.md exists for {}",
                key.id
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn slug_allocation_skips_dangling_symlinks_and_plain_files() {
        let dir = scratch("slug-symlink");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);
        let scratch_dir = repo.join(".scratch");
        fs::create_dir_all(&scratch_dir).expect("scratch folder");
        let target = scratch_dir.join("file-run");
        fs::write(&target, "a plain file, not a folder\n").expect("plain file");
        assert_eq!(unique_slug(&scratch_dir, "file-run"), "file-run-2");
        let file_key = create_issue(&repo, "File run", &[]).expect("file collision gets -2");
        assert_eq!(file_key.id, "file-run-2");

        #[cfg(unix)]
        {
            let dangling = scratch_dir.join("link-run");
            std::os::unix::fs::symlink(dir.join("does-not-exist"), &dangling)
                .expect("dangling symlink");
            assert_eq!(unique_slug(&scratch_dir, "link-run"), "link-run-2");
            let link_key = create_issue(&repo, "Link run", &[]).expect("dangling symlink skipped");
            assert_eq!(link_key.id, "link-run-2");
            assert!(
                fs::symlink_metadata(&dangling)
                    .expect("dangling link still present")
                    .file_type()
                    .is_symlink()
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn git_ignored_paths_handles_output_larger_than_the_pipe_buffer() {
        let dir = scratch("check-ignore-pipe");
        let repo = dir.join("repo");
        fs::create_dir(&repo).expect("repository");
        git(&repo, &["init", "--quiet"]);
        fs::write(repo.join(".gitignore"), "ignored/\n").expect(".gitignore");

        let mut candidates: Vec<PathBuf> = (0..20_000)
            .map(|index| PathBuf::from(format!("ignored/document-{index:05}.md")))
            .collect();
        for index in 0..200 {
            candidates.push(PathBuf::from(format!("kept/document-{index:03}.md")));
        }

        let ignored = git_ignored_paths(&repo, &candidates);
        assert_eq!(ignored.len(), 20_000, "all ignored paths came back");
        for index in (0..20_000).step_by(997) {
            let expected = format!("ignored/document-{index:05}.md");
            assert!(ignored.contains(&expected), "missing {expected}");
        }
        assert!(!ignored.contains("kept/document-000.md"));
        let _ = fs::remove_dir_all(&dir);
    }
}
