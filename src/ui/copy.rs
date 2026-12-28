//! The app's one copy source: the approved term table, the one plural rule
//! and the list-head sentence. Screens read their words from here rather than
//! spelling them inline, so the same fact is named the same way everywhere.
//! Lane labels and state words have one owner — the store's `Column` — and
//! `lane_label`/`lane_word` delegate to it instead of keeping a second list.

use crate::store::Column;

/// A word that has a singular and a plural form, counted as `1 run`/`2 runs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Countable {
    pub one: &'static str,
    pub many: &'static str,
}

pub const RUNS: Countable = Countable {
    one: "run",
    many: "runs",
};
pub const REPOSITORIES: Countable = Countable {
    one: "repository",
    many: "repositories",
};
pub const TASKS: Countable = Countable {
    one: "task",
    many: "tasks",
};
pub const FILES: Countable = Countable {
    one: "file",
    many: "files",
};
pub const STEPS: Countable = Countable {
    one: "step",
    many: "steps",
};
pub const GATES: Countable = Countable {
    one: "gate",
    many: "gates",
};
pub const ATTEMPTS: Countable = Countable {
    one: "attempt",
    many: "attempts",
};
pub const ITEMS: Countable = Countable {
    one: "item",
    many: "items",
};
pub const COMMITS: Countable = Countable {
    one: "commit",
    many: "commits",
};

/// A count with its word: `1 run`, `2 runs`.
pub fn counted(n: usize, c: Countable) -> String {
    if n == 1 {
        format!("1 {}", c.one)
    } else {
        format!("{n} {}", c.many)
    }
}

/// `1 task`, `3 tasks`: a count with its word, the one plural rule the shell
/// uses. Every list, tab and card that counts something reads it, so a tab and
/// the list under it cannot disagree about `1 attempt`.
pub fn plural(count: usize, word: &str) -> String {
    if count == 1 {
        format!("1 {word}")
    } else {
        format!("{count} {word}s")
    }
}

/// `1 file`, `3 files`: the same rule, kept as the helper the Run tab and its
/// records were written against.
pub fn count_word(count: usize, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}

/// The one phrase for "a person has to act": Waiting + Blocked as one count,
/// `needs you`. The board's lane words stay `Waiting on you` and `Blocked`;
/// this is the aggregate concept the title bar, the board filter, the Runs
/// list sentence and the OS title share.
pub const NEEDS_YOU: &str = "needs you";

/// A run-attention count in the one approved phrase: `1 needs you`.
pub fn needs_you(count: usize) -> String {
    format!("{count} {NEEDS_YOU}")
}

/// A lane's heading, owned by the store's `Column`.
pub fn lane_label(column: Column) -> &'static str {
    column.label()
}

/// A lane's word inside running text, owned by the store's `Column`.
pub fn lane_word(column: Column) -> &'static str {
    column.state_word()
}

/// The Runs list-head sentence, identical at zero: `2 of 7 needs you ·
/// 7 runs · 2 dirty`. A dirty tree is reported separately and is never
/// counted as attention.
pub fn runs_summary(attention: usize, total: usize, dirty: usize) -> String {
    format!(
        "{attention} of {total} {NEEDS_YOU} · {} · {dirty} dirty",
        plural(total, "run")
    )
}
