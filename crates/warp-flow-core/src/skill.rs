//! The skill documents a harness step hands to its session.
//!
//! ADR-0008 puts the judgement behind one boundary: the engine composes the
//! step's **skill document** and its inputs into a prompt, and a harness
//! session answers it. This module is the document half of that — the text
//! `.flow/workflow.toml` names with `skill = "analyze"`, embedded in the binary
//! so a run needs no installed set and a session never has to look for one.
//!
//! A name a run names but this build does not ship is refused before the
//! harness is contacted ([`crate::prepare`]), never sent to a session that
//! would then spend its turn searching the filesystem for a document that does
//! not exist.

/// The document behind `skill = "analyze"`.
const ANALYZE: &str = include_str!("../skills/analyze.md");
/// The document behind `skill = "code"`.
const CODE: &str = include_str!("../skills/code.md");
/// The document behind `skill = "review"`.
const REVIEW: &str = include_str!("../skills/review.md");
/// The document behind `skill = "summary"`.
const SUMMARY: &str = include_str!("../skills/summary.md");
/// The document behind `skill = "merge-conflict"`.
const MERGE_CONFLICT: &str = include_str!("../skills/merge-conflict.md");
/// The document behind `skill = "fix-gates"`.
const FIX_GATES: &str = include_str!("../skills/fix-gates.md");

/// Every skill this build ships, in the order a workflow should offer them.
pub const NAMES: &[&str] = &[
    "analyze",
    "code",
    "review",
    "summary",
    "merge-conflict",
    "fix-gates",
];

/// The document for `name`, or `None` when this build does not ship it.
///
/// The returned text is the whole document, ready to be pasted into the
/// prompt; it carries its own heading so the prompt reads as one contract.
pub fn document(name: &str) -> Option<&'static str> {
    match name {
        "analyze" => Some(ANALYZE),
        "code" => Some(CODE),
        "review" => Some(REVIEW),
        "summary" => Some(SUMMARY),
        "merge-conflict" => Some(MERGE_CONFLICT),
        "fix-gates" => Some(FIX_GATES),
        _ => None,
    }
}

/// The shipped names as one comma-separated list, for an error a person reads.
pub fn shipped() -> String {
    NAMES.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_shipped_name_resolves_to_its_own_document() {
        for name in NAMES {
            let document = document(name).unwrap_or_else(|| panic!("`{name}` has a document"));
            assert!(
                document.starts_with(&format!("# Skill: {name}")),
                "`{name}` opens with its own heading: {document:.40}"
            );
            assert!(
                document.len() > 300,
                "`{name}` is a document, not a placeholder: {} bytes",
                document.len()
            );
        }
    }

    #[test]
    fn a_name_that_is_not_shipped_has_no_document() {
        assert!(document("repair").is_none());
        assert!(document("split").is_none());
        assert!(document("").is_none());
        assert_eq!(
            shipped(),
            "analyze, code, review, summary, merge-conflict, fix-gates"
        );
    }

    #[test]
    fn every_reading_skill_forbids_other_branches_and_repositories() {
        for name in ["analyze", "code", "review", "merge-conflict", "fix-gates"] {
            let document = document(name).expect("a shipped document");
            let text = document.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(
                text.contains("other branches"),
                "`{name}` must forbid reading other branches"
            );
            assert!(
                text.contains("sibling repositories"),
                "`{name}` must forbid reading sibling repositories"
            );
            assert!(
                text.contains("earlier run's solution"),
                "`{name}` must forbid copying an earlier run's solution"
            );
        }
    }

    #[test]
    fn the_code_skill_warns_about_double_held_global_resources_and_long_test_timeouts() {
        let code = document("code").expect("the code skill");
        let text = code.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            text.contains("process-global resource"),
            "a test must release its shared resource before opening another"
        );
        assert!(
            text.contains("10-minute timeout"),
            "a test command must time out before the engine's silence window"
        );
        assert!(
            text.contains("plan change, not a code change"),
            "the code skill must not grow the task to satisfy an out-of-scope finding"
        );
        let review = document("review").expect("the review skill");
        let review = review.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            review.contains("process-global resource"),
            "a reviewer must check a test that opens two instances of a shared resource"
        );
        assert!(
            review.contains("scope-widening changes"),
            "a reviewer must not send scope-widening changes as findings"
        );
    }

    #[test]
    fn the_shipped_skills_stay_language_neutral() {
        // The skills are shared by every repository warp-flow drives; naming a
        // toolchain or a repository-specific hook bypass here would make
        // another language's session look for a command it does not have. The
        // per-toolchain commands belong in the flow's gates and the example
        // recipes, never in the common skills.
        let forbidden = [
            "cargo",
            "clippy",
            "crate",
            "rust",
            "dotnet",
            "npm",
            "node ",
            "python",
            "golang",
            "go test",
            "warp_version_skip",
            "cargo.lock",
            "cargo.toml",
            "xunit",
            "nunit",
            "msbuild",
            "csproj",
        ];
        for name in NAMES {
            let document = document(name).expect("a shipped document");
            let lower = document.to_ascii_lowercase();
            for word in forbidden {
                assert!(
                    !lower.contains(word),
                    "`{name}` names the toolchain `{word}`; keep the common skills \
                     language-neutral"
                );
            }
        }
    }
}
