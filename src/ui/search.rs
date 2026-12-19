//! The title-bar search's matching helpers.
//!
//! A query is a list of whitespace-separated terms. Every term must occur,
//! case-insensitively, in the searchable text the surface builds. The Runs
//! board model applies the same all-terms rule over a card's title, id,
//! repository, lane/state word, current step and task; Repos uses
//! [`matches_repository`] over the repository's name and path. An empty query
//! matches everything, so clearing the field restores every match. Matching is
//! pure: no filesystem, no network and no window state.

use std::path::Path;

/// Whether every whitespace-separated term of `query` occurs in `haystack`.
/// Case-insensitive; an empty or whitespace-only query matches everything.
pub(crate) fn matches(haystack: &str, query: &str) -> bool {
    let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if terms.is_empty() {
        return true;
    }
    let haystack = haystack.to_lowercase();
    terms.iter().all(|term| haystack.contains(term.as_str()))
}

/// Whether a repository matches the query by its name or its path.
pub(crate) fn matches_repository(name: &str, path: &Path, query: &str) -> bool {
    let path = path.to_string_lossy();
    matches(&format!("{name} {path}"), query)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn an_empty_query_matches_everything() {
        assert!(matches("anything", ""));
        assert!(matches("anything", "  \t "));
        assert!(matches_repository("repo-a", Path::new("/repos/repo-a"), ""));
    }

    #[test]
    fn every_term_must_occur_case_insensitively() {
        let haystack = "Fix the beta flow repo-a running";
        assert!(matches(haystack, "beta flow"));
        assert!(matches(haystack, "BETA"));
        assert!(!matches(haystack, "beta missing"));
    }

    #[test]
    fn a_repository_matches_by_name_or_path() {
        let path = Path::new("/work/alpha/checkout");
        assert!(matches_repository("checkout", path, "checkout"));
        assert!(matches_repository("checkout", path, "alpha"));
        assert!(matches_repository("checkout", path, "alpha checkout"));
        assert!(!matches_repository("checkout", path, "beta"));
    }
}
