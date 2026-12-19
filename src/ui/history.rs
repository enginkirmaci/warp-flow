//! The in-memory Back stack for the Runs section.
//!
//! [`History`] stores the views a person has left, newest last. `push` records
//! the view being left, `back` pops the newest one to return to, and the
//! stack is empty exactly when Back must be disabled. Consecutive identical
//! views collapse: equality is the snapshot's own `PartialEq`, which the
//! concrete `ViewSnapshot` defines to ignore scroll offsets so scrolling never
//! creates an entry. The stack keeps the newest [`HISTORY_LIMIT`] views and
//! drops the oldest first. Nothing is persisted or written to the issue folder.

use std::collections::VecDeque;

/// The most views Back keeps; older entries fall off the front.
pub const HISTORY_LIMIT: usize = 40;

/// A stack of views left behind, newest last.
///
/// `T` must be comparable with the same equality that decides whether two
/// views are the same; `Clone` lets a caller keep the snapshot it also pushed.
#[derive(Clone, Debug)]
pub struct History<T: Clone + PartialEq> {
    views: VecDeque<T>,
}

impl<T: Clone + PartialEq> Default for History<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Clone + PartialEq> History<T> {
    /// No views to go back to.
    pub fn new() -> Self {
        Self {
            views: VecDeque::new(),
        }
    }

    /// Record `view` as the view being left.
    ///
    /// A view equal to the newest entry is the same place, not a new one, and
    /// is ignored; when the stack is full a different view evicts the oldest
    /// entry before it is added.
    pub fn push(&mut self, view: T) {
        if self.views.back().is_some_and(|newest| newest == &view) {
            return;
        }
        if self.views.len() >= HISTORY_LIMIT {
            self.views.pop_front();
        }
        self.views.push_back(view);
    }

    /// Pop the newest stored view to return to, or `None` when there is none.
    pub fn back(&mut self) -> Option<T> {
        self.views.pop_back()
    }

    /// Alias of [`History::back`]: pop the newest stored view.
    pub fn pop(&mut self) -> Option<T> {
        self.back()
    }

    /// Whether Back is disabled because there is nothing to return to.
    pub fn is_empty(&self) -> bool {
        self.views.is_empty()
    }

    /// How many views the stack holds.
    pub fn len(&self) -> usize {
        self.views.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stand-in for the concrete `ViewSnapshot`: equality compares the view
    /// identity and ignores the scroll offset, the way Task 09's snapshot will.
    #[derive(Clone, Debug)]
    struct Snapshot {
        view: &'static str,
        id: usize,
        scroll: usize,
    }

    impl PartialEq for Snapshot {
        fn eq(&self, other: &Self) -> bool {
            self.view == other.view && self.id == other.id
        }
    }

    fn snapshot(view: &'static str, id: usize) -> Snapshot {
        Snapshot {
            view,
            id,
            scroll: 0,
        }
    }

    #[test]
    fn a_fresh_history_is_empty_and_cannot_go_back() {
        let mut history: History<Snapshot> = History::new();
        assert!(history.is_empty());
        assert_eq!(history.len(), 0);
        assert!(history.back().is_none());
        assert!(history.pop().is_none());
        assert!(History::<Snapshot>::default().is_empty());
    }

    #[test]
    fn back_pops_the_newest_view_first() {
        let mut history = History::new();
        history.push(snapshot("board", 0));
        history.push(snapshot("run", 0));
        history.push(snapshot("changes", 0));

        assert_eq!(history.len(), 3);
        assert!(!history.is_empty());
        assert_eq!(history.back().map(|view| view.view), Some("changes"));
        assert_eq!(history.pop().map(|view| view.view), Some("run"));
        assert_eq!(history.len(), 1);
        assert_eq!(history.back().map(|view| view.view), Some("board"));
        assert!(history.is_empty());
        assert!(history.back().is_none());
    }

    #[test]
    fn consecutive_duplicates_collapse_but_a_revisit_is_a_new_entry() {
        let mut history: History<Snapshot> = History::new();
        history.push(snapshot("board", 0));
        history.push(snapshot("board", 0));
        assert_eq!(history.len(), 1);

        history.push(snapshot("run", 0));
        history.push(snapshot("run", 0));
        assert_eq!(history.len(), 2);

        history.push(snapshot("board", 0));
        assert_eq!(
            history.len(),
            3,
            "a different snapshot between makes the repeat its own entry"
        );
        history.push(snapshot("board", 0));
        assert_eq!(history.len(), 3);
    }

    #[test]
    fn dedupe_follows_snapshot_equality_which_ignores_scroll() {
        let mut history: History<Snapshot> = History::new();
        history.push(Snapshot {
            view: "board",
            id: 0,
            scroll: 0,
        });
        history.push(Snapshot {
            view: "board",
            id: 0,
            scroll: 240,
        });
        assert_eq!(history.len(), 1, "a scroll-only change is the same view");

        history.push(Snapshot {
            view: "run",
            id: 0,
            scroll: 500,
        });
        history.push(Snapshot {
            view: "run",
            id: 0,
            scroll: 0,
        });
        assert_eq!(history.len(), 2);
        let newest = history.back().expect("the run view was pushed");
        assert_eq!(
            newest.scroll, 500,
            "the stored snapshot is the one first pushed"
        );
    }

    #[test]
    fn the_stack_caps_at_forty_entries_dropping_the_oldest() {
        let mut history: History<Snapshot> = History::new();
        for id in 0..HISTORY_LIMIT + 5 {
            history.push(snapshot("view", id));
        }
        assert_eq!(HISTORY_LIMIT, 40);
        assert_eq!(history.len(), HISTORY_LIMIT);
        for id in (5..HISTORY_LIMIT + 5).rev() {
            assert_eq!(history.back().map(|view| view.id), Some(id));
        }
        assert!(history.is_empty());
    }

    #[test]
    fn a_duplicate_at_the_cap_does_not_evict_the_oldest_view() {
        let mut history: History<Snapshot> = History::new();
        for id in 0..HISTORY_LIMIT {
            history.push(snapshot("view", id));
        }
        history.push(snapshot("view", HISTORY_LIMIT - 1));
        assert_eq!(history.len(), HISTORY_LIMIT);

        let mut popped = Vec::new();
        while let Some(view) = history.back() {
            popped.push(view.id);
        }
        assert_eq!(popped, (0..HISTORY_LIMIT).rev().collect::<Vec<_>>());
    }

    #[test]
    fn a_popped_view_can_be_recorded_again() {
        let mut history: History<Snapshot> = History::new();
        history.push(snapshot("board", 0));
        history.push(snapshot("run", 0));
        assert_eq!(history.back().map(|view| view.view), Some("run"));
        assert_eq!(history.back().map(|view| view.view), Some("board"));

        history.push(snapshot("board", 0));
        history.push(snapshot("board", 0));
        assert_eq!(history.len(), 1);
    }
}
