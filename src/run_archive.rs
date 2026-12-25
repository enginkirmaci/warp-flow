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
}
