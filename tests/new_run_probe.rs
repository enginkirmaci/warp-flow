//! Headless probe for the New run form: the run column's one primary opens
//! the form, the request's first line names the run and writes
//! `.scratch/<slug>/spec.md`, and the scan that follows opens the new run with
//! Start run in reach.
//!
//! The repository is a throwaway git checkout under a scratch `HOME`, so the
//! scan and the settings document never touch the person's own.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard};

use gpui::{Modifiers, Point, TestAppContext, VisualTestContext, px, size};
use warp_flow::app::Launch;
use warp_flow::theme;
use warp_flow::ui::window::FlowApp;

/// A 1×1 RGBA PNG: small enough to inline, real enough for the decoder.
const TINY_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0xfc, 0xcf, 0xc0, 0x50,
    0x0f, 0x00, 0x04, 0x85, 0x01, 0x80, 0x84, 0xa9, 0x8c, 0x21, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

/// `HOME` is process-global and the settings document resolves from it, so the
/// one scenario takes the lock.
static HOME_LOCK: Mutex<()> = Mutex::new(());

fn hold_home() -> MutexGuard<'static, ()> {
    HOME_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn scratch_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!(
        "warpflow-new-run-probe-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&home);
    fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: the probe holds HOME_LOCK for its whole scenario.
    unsafe { std::env::set_var("HOME", &home) };
    home
}

/// A throwaway git repository with the workflow file a run needs, and no issue
/// folder: the form is the only way a run appears.
fn seed_repo(home: &Path, name: &str) -> PathBuf {
    let repo = home.join(name);
    fs::create_dir_all(&repo).expect("repository folder");
    git(&repo, &["init", "--initial-branch=main", "--quiet"]);
    git(&repo, &["config", "user.email", "probe@example.com"]);
    git(&repo, &["config", "user.name", "UI Probe"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    fs::write(repo.join("readme.md"), "probe\n").expect("readme");
    fs::create_dir_all(warp_flow_core::layout::dir(&repo)).expect("the .flow folder");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "--quiet", "-m", "probe"]);
    repo
}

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

/// Let the background scan and the render land, then paint the frame.
fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));
    }
}

fn selector(name: &str) -> &'static str {
    Box::leak(name.to_string().into_boxed_str())
}

fn bounds(cx: &mut VisualTestContext, name: &str) -> gpui::Bounds<gpui::Pixels> {
    cx.debug_bounds(selector(name))
        .unwrap_or_else(|| panic!("{name} is missing from the frame"))
}

fn click(cx: &mut VisualTestContext, name: &str) {
    let bounds = bounds(cx, name);
    let center = Point {
        x: bounds.origin.x + bounds.size.width / 2.,
        y: bounds.origin.y + bounds.size.height / 2.,
    };
    cx.simulate_click(center, Modifiers::default());
    settle(cx);
}

#[gpui_kit::gpui::test]
fn new_run_writes_the_issue_folder_and_opens_the_run(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("one");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo");
    let mut page = None;
    let handle = cx.open_window(size(px(1500.), px(960.)), |window, cx| {
        let app = FlowApp::new(
            Launch {
                repos: vec![repo.clone()],
            },
            window,
            cx,
        );
        page = Some(cx.entity());
        app
    });
    let page = page.expect("the window entity exists");
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // the empty board still offers the runs list's primary
    assert!(
        cx.debug_bounds("flow-runs-new").is_some(),
        "the board offers New run"
    );
    assert!(cx.debug_bounds("flow-new-run").is_none());

    click(cx, "flow-runs-new");
    assert!(cx.debug_bounds("flow-new-run").is_some(), "the form is up");
    assert!(
        cx.debug_bounds("flow-new-run-title").is_none(),
        "the form asks for no title"
    );
    assert!(cx.debug_bounds("flow-new-run-request").is_some());
    assert!(cx.debug_bounds("flow-new-run-create").is_some());

    // the form opens with the request focused: this types without clicking it
    cx.simulate_input("Probe the new run form");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Create a run from the screen.");
    settle(cx);

    // the folder line follows the request's first line, before the folder exists
    let folder = repo.join(".scratch/probe-the-new-run-form");
    assert!(!folder.exists(), "nothing is written until Create run");

    click(cx, "flow-new-run-create");
    settle(cx);

    assert!(
        cx.debug_bounds("flow-new-run").is_none(),
        "the form closes once the folder is written"
    );
    let spec = fs::read_to_string(folder.join("spec.md")).expect("spec.md is written");
    assert_eq!(
        spec,
        "# Probe the new run form\n\nCreate a run from the screen.\n"
    );

    // the scan lands the run, and the window opens it with Start run in reach
    let key = page
        .read_with(cx, |page, _| page.run_screen_for_probe().cloned())
        .expect("the new run is open");
    assert_eq!(key.id, "probe-the-new-run-form");
    assert!(
        cx.debug_bounds("flow-run").is_some(),
        "the run screen draws"
    );
    assert!(
        cx.debug_bounds("flow-run-start").is_some(),
        "a new run offers Start run"
    );

    let _ = fs::remove_dir_all(&home);
}

/// The request's files become the issue folder's attachments: the picker puts
/// them in the strip, the X takes one back out, a folder is skipped, and Create
/// writes the rest byte for byte and names them in `spec.md` in attach order.
#[gpui_kit::gpui::test]
fn new_run_attaches_files_to_the_request(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("attachments");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo");
    let mut page = None;
    let handle = cx.open_window(size(px(1500.), px(960.)), |window, cx| {
        let app = FlowApp::new(
            Launch {
                repos: vec![repo.clone()],
            },
            window,
            cx,
        );
        page = Some(cx.entity());
        app
    });
    let page = page.expect("the window entity exists");
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    click(cx, "flow-runs-new");
    cx.simulate_input("Probe the attached request");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Create a run with attachments.");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-new-run-attach").is_some(),
        "the form offers Attach files"
    );
    assert!(
        cx.debug_bounds("flow-new-run-attachments").is_none(),
        "an empty request has no strip"
    );

    let notes = home.join("notes.txt");
    fs::write(&notes, "the failing log\n").expect("notes");
    let shot = home.join("shot.png");
    fs::write(&shot, TINY_PNG).expect("png");
    let folder = home.join("folder");
    fs::create_dir(&folder).expect("folder");

    click(cx, "flow-new-run-attach");
    assert!(cx.did_prompt_for_paths(), "the attach opens the picker");
    cx.simulate_path_prompt_response(|_| Some(vec![notes.clone(), shot.clone(), folder.clone()]));
    settle(cx);

    assert_eq!(
        page.read_with(cx, |page, _| page.new_run_attachments_for_probe()),
        vec!["notes.txt".to_owned(), "shot.png".to_owned()],
        "the folder was skipped and the two files landed in order"
    );
    assert!(
        cx.debug_bounds("flow-new-run-attachments").is_some(),
        "the strip draws"
    );
    assert!(
        cx.debug_bounds("flow-new-run-error").is_some(),
        "the folder's refusal reaches the message line"
    );
    assert!(
        cx.debug_bounds("flow-new-run-attachment-notes.txt")
            .is_some(),
        "the text file has a chip"
    );
    assert!(
        cx.debug_bounds("flow-new-run-attachment-shot.png")
            .is_some(),
        "the image has a chip"
    );

    click(cx, "flow-new-run-attachment-remove-notes.txt");
    assert_eq!(
        page.read_with(cx, |page, _| page.new_run_attachments_for_probe()),
        vec!["shot.png".to_owned()],
        "the X takes one file back out"
    );
    assert!(
        cx.debug_bounds("flow-new-run-attachment-notes.txt")
            .is_none(),
        "the removed chip is gone"
    );

    // re-attaching lands the same file after the one that stayed: attach order
    // is what `spec.md` follows.
    click(cx, "flow-new-run-attach");
    assert!(
        cx.did_prompt_for_paths(),
        "the second attach opens the picker"
    );
    cx.simulate_path_prompt_response(|_| Some(vec![notes.clone()]));
    settle(cx);
    assert_eq!(
        page.read_with(cx, |page, _| page.new_run_attachments_for_probe()),
        vec!["shot.png".to_owned(), "notes.txt".to_owned()]
    );
    assert!(
        cx.debug_bounds("flow-new-run-error").is_none(),
        "an attach with nothing refused clears the message line"
    );

    click(cx, "flow-new-run-create");
    settle(cx);

    let issue = repo.join(".scratch/probe-the-attached-request");
    assert_eq!(
        fs::read(issue.join("attachments/notes.txt")).expect("notes bytes"),
        b"the failing log\n",
        "the text file is copied byte for byte"
    );
    assert_eq!(
        fs::read(issue.join("attachments/shot.png")).expect("png bytes"),
        TINY_PNG,
        "the image is copied byte for byte"
    );
    assert!(
        !issue.join("attachments/folder").exists(),
        "the folder never reached the issue folder"
    );
    assert_eq!(
        fs::read_to_string(issue.join("spec.md")).expect("spec.md"),
        "# Probe the attached request\n\nCreate a run with attachments.\n\n## Attachments\n\n- `attachments/shot.png` — image/png\n- `attachments/notes.txt` — text/plain\n"
    );

    let _ = fs::remove_dir_all(&home);
}

/// A clipboard image pasted into the request becomes `paste-1.png` in the strip
/// without typing anything into the field; Create writes those exact bytes
/// under the issue folder's `attachments/`.
#[gpui_kit::gpui::test]
fn new_run_pastes_an_image_into_the_request(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("paste");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let repo = seed_repo(&home, "repo");
    let mut page = None;
    let handle = cx.open_window(size(px(1500.), px(960.)), |window, cx| {
        let app = FlowApp::new(
            Launch {
                repos: vec![repo.clone()],
            },
            window,
            cx,
        );
        page = Some(cx.entity());
        app
    });
    let page = page.expect("the window entity exists");
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    click(cx, "flow-runs-new");
    assert!(
        cx.debug_bounds("flow-new-run-request").is_some(),
        "the form seats the request area"
    );

    cx.write_to_clipboard(gpui::ClipboardItem::new_image(&gpui::Image {
        format: gpui::ImageFormat::Png,
        bytes: TINY_PNG.to_vec(),
        id: 1,
    }));
    cx.update(|window, cx| window.dispatch_action(Box::new(gpui_kit::component::input::Paste), cx));
    settle(cx);

    assert_eq!(
        page.read_with(cx, |page, _| page.new_run_attachments_for_probe()),
        vec!["paste-1.png".to_owned()],
        "the pasted image is the strip's one file"
    );
    assert!(
        cx.debug_bounds("flow-new-run-attachment-paste-1.png")
            .is_some(),
        "the pasted image has a chip"
    );
    assert_eq!(
        page.read_with(cx, |page, cx| page.new_run_request_for_probe(cx)),
        Some(String::new()),
        "the image paste inserts no text into the request"
    );

    cx.simulate_input("Paste the screenshot");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("The image explains the ask.");
    settle(cx);
    click(cx, "flow-new-run-create");
    settle(cx);

    let issue = repo.join(".scratch/paste-the-screenshot");
    assert_eq!(
        fs::read(issue.join("attachments/paste-1.png")).expect("the pasted bytes"),
        TINY_PNG,
        "Create writes the pasted image byte for byte"
    );
    assert!(
        fs::read_to_string(issue.join("spec.md"))
            .expect("spec.md")
            .contains("`attachments/paste-1.png` — image/png"),
        "spec.md names the pasted image"
    );

    let _ = fs::remove_dir_all(&home);
}

/// Over every repository New run is still live: the form offers one chip per
/// repository, and the picked one decides whose `.scratch/` is written.
#[gpui_kit::gpui::test]
fn new_run_picks_its_repository_when_several_are_configured(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("many");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let first = seed_repo(&home, "repo-a");
    let second = seed_repo(&home, "repo-b");
    let handle = cx.open_window(size(px(1500.), px(960.)), |window, cx| {
        FlowApp::new(
            Launch {
                repos: vec![first.clone(), second.clone()],
            },
            window,
            cx,
        )
    });
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    click(cx, "flow-runs-new");
    assert!(
        cx.debug_bounds("flow-new-run").is_some(),
        "the form is up over every repository"
    );
    assert!(
        cx.debug_bounds("flow-new-run-repos").is_some(),
        "the form offers the pick"
    );
    assert!(cx.debug_bounds("flow-new-run-repo-repo-a").is_some());
    assert!(cx.debug_bounds("flow-new-run-repo-repo-b").is_some());

    click(cx, "flow-new-run-repo-repo-b");
    click(cx, "flow-new-run-request");
    cx.simulate_input("A run for the second repository");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Create it in repo-b.");
    settle(cx);
    click(cx, "flow-new-run-create");
    settle(cx);

    assert!(
        second
            .join(".scratch/a-run-for-the-second-repository/spec.md")
            .is_file(),
        "the picked repository receives the issue folder"
    );
    assert!(
        !first.join(".scratch").exists(),
        "the other repository is untouched"
    );

    let _ = fs::remove_dir_all(&home);
}

/// A repository configured by a subfolder still files its runs at the git
/// root's `.scratch/`, while the key keeps the configured spelling so the board
/// and the pending-run lookup open the run it just wrote.
#[gpui_kit::gpui::test]
fn new_run_from_a_configured_subfolder_writes_at_the_git_root(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("subfolder");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let root = seed_repo(&home, "repo");
    let configured = root.join("packages/app");
    fs::create_dir_all(&configured).expect("configured subfolder");
    let mut page = None;
    let handle = cx.open_window(size(px(1500.), px(960.)), |window, cx| {
        let app = FlowApp::new(
            Launch {
                repos: vec![configured.clone()],
            },
            window,
            cx,
        );
        page = Some(cx.entity());
        app
    });
    let page = page.expect("the window entity exists");
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    click(cx, "flow-runs-new");
    cx.simulate_input("Fix the nested checkout");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Write the issue at the git root.");
    settle(cx);
    click(cx, "flow-new-run-create");
    settle(cx);

    let issue = root.join(".scratch/fix-the-nested-checkout");
    assert_eq!(
        fs::read_to_string(issue.join("spec.md")).expect("spec.md at the git root"),
        "# Fix the nested checkout\n\nWrite the issue at the git root.\n"
    );
    assert!(
        !configured.join(".scratch").exists(),
        "nothing is written under the configured subfolder"
    );

    // The scan's run key keeps the configured spelling, so the pending run
    // still matches and the window opens it.
    let key = page
        .read_with(cx, |page, _| page.run_screen_for_probe().cloned())
        .expect("the new run is open");
    assert_eq!(
        key.repo, configured,
        "the key keeps the configured spelling"
    );
    assert_eq!(key.id, "fix-the-nested-checkout");
    assert!(
        cx.debug_bounds("flow-run").is_some(),
        "the run screen draws the new run"
    );

    let _ = fs::remove_dir_all(&home);
}
