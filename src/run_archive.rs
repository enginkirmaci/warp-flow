//! Archiving a run: a reversible hide that travels with the issue folder.
//!
//! The marker is a hidden file in the issue folder, so a clone carries the
//! archive with the record and the engine never reads it. A run's archived
//! state is not a workflow state: the engine keeps its record and its
//! branches, while the window leaves it out of the ordinary board and counts
//! until a person restores it or opens the archived lens.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

/// The hidden marker in `<issue>/.archived`. No `.md` suffix, so the Documents
/// reader never lists it as a produced document.
pub const MARKER: &str = ".archived";

/// Whether the issue folder carries the archive marker.
pub fn is_archived(issue: &Path) -> bool {
    issue.join(MARKER).is_file()
}

/// Archive or restore `issue`. Archiving writes the marker only when it is
/// absent; restoring removes it and treats an already-absent marker as done.
pub fn set_archived(issue: &Path, archived: bool) -> Result<(), String> {
    let marker = issue.join(MARKER);
    if archived {
        if marker.is_file() {
            return Ok(());
        }
        check_archive_allowed(issue)?;
        fs::write(&marker, "archived\n")
            .map_err(|error| format!("Could not archive {}: {error}", issue.display()))
    } else {
        match fs::remove_file(&marker) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!("Could not restore {}: {error}", issue.display())),
        }
    }
}

/// Write-time guard behind [`set_archived`]: a run that has started moving
/// since the menu or palette was drawn must not be hidden from the board.
/// Restoring (`archived == false`) never calls this.
fn check_archive_allowed(issue: &Path) -> Result<(), String> {
    let status = warp_flow_core::Document::read(issue.join("run.md"))
        .ok()
        .and_then(|doc| doc.front.get("status").map(str::trim).map(str::to_owned))
        .or_else(|| {
            warp_flow_core::Document::read(issue.join("spec.md"))
                .ok()
                .and_then(|doc| doc.front.get("status").map(str::trim).map(str::to_owned))
        });
    if let Some(status) = status.as_deref()
        && matches!(status, "running" | "closing")
    {
        return Err(format!(
            "Could not archive {}: the run is `{status}` right now; wait until it stops.",
            issue.display()
        ));
    }

    let repo_root = warp_flow_core::worktree::Repo::open(issue)
        .ok()
        .map(|opened| opened.root);
    if let Some(owner) = warp_flow_core::lock::run_driver(repo_root.as_deref(), issue) {
        return Err(format!(
            "Could not archive {}: a live run lock is held by {owner}; wait until it stops.",
            issue.display()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(1);

    fn scratch() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "warpflow-run-archive-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch folder");
        dir
    }

    #[test]
    fn archive_and_restore_flip_the_marker_and_survive_a_repeat() {
        let issue = scratch();
        assert!(!is_archived(&issue));
        set_archived(&issue, true).expect("archive");
        assert!(is_archived(&issue));
        set_archived(&issue, true).expect("archiving twice is a no-op");
        assert!(is_archived(&issue));
        set_archived(&issue, false).expect("restore");
        assert!(!is_archived(&issue));
        set_archived(&issue, false).expect("restoring twice is a no-op");
        let _ = fs::remove_dir_all(issue);
    }

    #[test]
    fn archiving_a_missing_issue_folder_reports_why() {
        let missing = scratch().join("gone");
        let error = set_archived(&missing, true).expect_err("missing folder");
        assert!(error.contains("Could not archive"), "{error}");
    }

    #[test]
    fn archiving_refuses_running_or_closing_status_but_restore_is_never_blocked() {
        let issue = scratch();
        fs::write(issue.join("run.md"), "---\nstatus: running\n---\n").expect("run.md");
        let error = set_archived(&issue, true).expect_err("running run refuses archive");
        assert!(error.contains("running"), "{error}");
        assert!(!is_archived(&issue));

        fs::write(issue.join("run.md"), "---\nstatus: closing\n---\n").expect("run.md");
        let error = set_archived(&issue, true).expect_err("closing run refuses archive");
        assert!(error.contains("closing"), "{error}");
        assert!(!is_archived(&issue));

        fs::write(issue.join("run.md"), "---\nstatus: waiting\n---\n").expect("run.md");
        set_archived(&issue, true).expect("a stopped run archives");
        assert!(is_archived(&issue));

        // The run starts moving again before the person restores it: restore
        // must still succeed.
        fs::write(issue.join("run.md"), "---\nstatus: running\n---\n").expect("run.md");
        set_archived(&issue, false).expect("restore is never blocked");
        assert!(!is_archived(&issue));
        set_archived(&issue, false).expect("restoring a running run is also a no-op");
        let _ = fs::remove_dir_all(issue);
    }

    #[test]
    fn archiving_refuses_a_live_run_lock_until_released() {
        use std::io::Write as _;

        let issue = scratch();
        fs::write(issue.join("run.md"), "---\nstatus: paused\n---\n").expect("run.md");
        let lock_path = warp_flow_core::lock::lock_path(None, &issue);
        let mut lock_file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&lock_path)
            .expect("open lock file");
        lock_file
            .write_all(b"pid 99 \xc2\xb7 cli driver\n")
            .expect("write owner");
        lock_file.sync_all().expect("sync");
        lock_file.try_lock().expect("hold lock");

        let error = set_archived(&issue, true).expect_err("held lock refuses archive");
        assert!(error.contains("cli driver"), "{error}");
        assert!(!is_archived(&issue));

        drop(lock_file);
        set_archived(&issue, true).expect("archives once lock is free");
        assert!(is_archived(&issue));
        let _ = fs::remove_dir_all(issue);
    }
}
