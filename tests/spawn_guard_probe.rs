//! No app spawn may open a console window on Windows.
//!
//! The release app is a Windows GUI-subsystem exe, so it has no console to
//! hand down; Windows opens a fresh console for every console-subsystem child
//! spawned without `CREATE_NO_WINDOW`. The scan loop spawns a console child on
//! every poll unless its spawn is guarded, so one unguarded `Command::new` puts
//! a command window on screen when the app opens — invisible on Linux CI.
//! This guard is a source scan over the shipped app code: every `Command::new`
//! must sit in a function that calls `hide_console` (or passes through the
//! process runner that sets it), unless the launch is the window the user
//! asked for.

use std::fs;
use std::path::{Path, PathBuf};

/// A file-manager launch is the window the user asked for, so it deliberately
/// keeps the launcher's own behavior. Named by the method that spawns it.
const USER_ASKED_LAUNCHES: &[&str] = &["open_run_folder", "open_run_folder_action"];

fn is_test_gate(trimmed: &str) -> bool {
    trimmed.starts_with("#[cfg(") && trimmed.contains("test")
}

/// The shipped lines of a source file, with their original 1-based numbers.
/// Test-only items (`#[cfg(test)]`, `#[cfg(all(test, unix))]`) are dropped:
/// fixtures spawn `git` freely and none of that ships.
fn shipped_lines(source: &str) -> Vec<(usize, &str)> {
    let lines: Vec<&str> = source.lines().collect();
    let mut shipped = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if is_test_gate(lines[i].trim_start()) {
            let mut j = i + 1;
            while j < lines.len() {
                let trimmed = lines[j].trim_start();
                if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with("#[") {
                    j += 1;
                } else {
                    break;
                }
            }
            if j >= lines.len() {
                break;
            }
            let mut depth = 0i32;
            let mut opened = false;
            let mut end = j;
            while end < lines.len() {
                for ch in lines[end].chars() {
                    match ch {
                        '{' => {
                            depth += 1;
                            opened = true;
                        }
                        '}' => {
                            depth -= 1;
                        }
                        _ => {}
                    }
                }
                if opened && depth <= 0 {
                    break;
                }
                if !opened && lines[end].trim_end().ends_with(';') {
                    break;
                }
                end += 1;
            }
            i = end + 1;
            continue;
        }
        shipped.push((i + 1, lines[i]));
        i += 1;
    }
    shipped
}

fn is_fn_start(trimmed: &str) -> bool {
    if trimmed.starts_with("//") {
        return false;
    }
    [
        "fn ",
        "pub fn ",
        "pub(crate) fn ",
        "pub(super) fn ",
        "async fn ",
        "pub async fn ",
        "pub(crate) async fn ",
        "const fn ",
    ]
    .iter()
    .any(|prefix| trimmed.starts_with(prefix))
}

fn fn_name(fn_line: &str) -> &str {
    let after = fn_line
        .split_once("fn ")
        .map(|(_, rest)| rest)
        .unwrap_or(fn_line);
    after
        .split(|ch: char| ch == '(' || ch == '<' || ch.is_whitespace())
        .next()
        .unwrap_or("")
}

/// The shipped function a line belongs to: the nearest preceding `fn` start to
/// its closing brace at the same indentation. Rustfmt aligns that brace, so the
/// indentation scan is enough for the formatted sources this checks.
fn function_body<'a>(shipped: &[(usize, &'a str)], at: usize) -> (&'a str, String) {
    let start = (0..=at)
        .rev()
        .find(|&index| is_fn_start(shipped[index].1.trim_start()))
        .unwrap_or(at);
    let fn_line = shipped[start].1;
    let indent: String = fn_line
        .chars()
        .take_while(|ch| ch.is_whitespace())
        .collect();
    let close = format!("{indent}}}");
    let end = ((start + 1)..shipped.len())
        .find(|&index| shipped[index].1 == close)
        .unwrap_or(shipped.len() - 1);
    let body = shipped[start..=end]
        .iter()
        .map(|(_, line)| *line)
        .collect::<Vec<_>>()
        .join("\n");
    (fn_line, body)
}

fn source_files(root: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|name| name == "tests") {
                continue;
            }
            source_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs")
            && !path.file_name().is_some_and(|name| name == "tests.rs")
        {
            out.push(path);
        }
    }
}

#[test]
fn every_shipped_spawn_hides_its_console() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    source_files(&root, &mut files);

    let mut offenders = Vec::new();
    for path in files {
        let source = fs::read_to_string(&path).expect("read app source");
        let shipped = shipped_lines(&source);
        for (at, (line_number, line)) in shipped.iter().enumerate() {
            if !line.contains("Command::new") || line.trim_start().starts_with("//") {
                continue;
            }
            let (fn_line, body) = function_body(&shipped, at);
            if USER_ASKED_LAUNCHES.contains(&fn_name(fn_line)) {
                continue;
            }
            // the command is configured and then spawned, so the flag is set
            // somewhere in the same function
            if !body.contains("hide_console") && !body.contains("configure_group") {
                let relative = path.strip_prefix(&root).unwrap_or(&path);
                offenders.push(format!(
                    "{}:{line_number}: {}",
                    relative.display(),
                    line.trim()
                ));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "these spawn a console-subsystem child with no CREATE_NO_WINDOW, so Windows opens a \
         command window for it:\n{}\ncall warpui_kit_platform::process::hide_console, or add \
         the method to USER_ASKED_LAUNCHES when the launched window is what the user asked for",
        offenders.join("\n")
    );
}
