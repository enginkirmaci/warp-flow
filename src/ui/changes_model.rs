//! The pure model for the Changes desk: task-rail cards, selection fallback and
//! empty states.
//!
//! A card is built from the run's real scanned tasks ([`Run::task_rows`]), the
//! foundation progress reading ([`Run::task_progress`]) and the per-task stats
//! the screen loads through `task_read`. A missing stat is `None` and renders
//! as `—`; nothing here invents a file count, a diffstat or a task state. The
//! module has no UI or filesystem dependency: the screen passes in the scanned
//! run and whatever stats have landed so far.

use std::collections::BTreeMap;

use warp_flow_core::artifact::Status;
use warp_flow_core::diff::TaskDiff;

use crate::store::{Run, TaskProgress, TaskRow};

/// One task's real file count and `+/-` diffstat, read from its branch diff.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TaskStats {
    pub files: usize,
    pub added: usize,
    pub removed: usize,
}

impl TaskStats {
    /// The stats of one task's loaded branch diff.
    pub fn from_diff(diff: &TaskDiff) -> Self {
        Self {
            files: diff.files.len(),
            added: diff.files.iter().map(|file| file.added).sum(),
            removed: diff.files.iter().map(|file| file.removed).sum(),
        }
    }

    /// The card's text: `2 files · +3 −1`.
    pub fn label(self) -> String {
        format!(
            "{} · +{} −{}",
            crate::ui::plural(self.files, "file"),
            self.added,
            self.removed
        )
    }
}

/// One real task's card in the task rail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskCard {
    /// The task's number in the plan.
    pub number: u32,
    pub title: String,
    /// The task's `**What to build:**` paragraph when the file has one.
    pub intent: Option<String>,
    /// The task file's recorded status.
    pub status: Status,
    /// The foundation progress reading; `None` only when the run cannot read
    /// one, never fabricated as done or planned.
    pub progress: Option<TaskProgress>,
    /// The loaded file count and diffstat; `None` until the task's read lands
    /// (drawn `—`).
    pub stats: Option<TaskStats>,
    pub selected: bool,
}

impl TaskCard {
    /// The card's progress word, or `—` when the run has no reading.
    pub fn progress_label(&self) -> String {
        self.progress
            .map_or_else(|| "—".to_owned(), |progress| progress.label().to_owned())
    }

    /// The card's stats text, or `—` until the task's files are known.
    pub fn stats_label(&self) -> String {
        self.stats.map_or_else(|| "—".to_owned(), TaskStats::label)
    }
}

/// Build the task-rail cards, in task order, from the scanned run and the
/// stats loaded so far. Cards never reorder as reads land, so a late answer
/// only fills in a card's stats.
pub fn task_cards(
    run: &Run,
    selected: Option<u32>,
    stats: &BTreeMap<u32, TaskStats>,
) -> Vec<TaskCard> {
    task_cards_from(
        &run.task_rows,
        |number| run.task_progress(number),
        selected,
        stats,
    )
}

/// The card builder over task rows and a progress reader, kept separate so the
/// model can be tested with real rows and without constructing a whole run.
fn task_cards_from(
    tasks: &[TaskRow],
    progress: impl Fn(u32) -> Option<TaskProgress>,
    selected: Option<u32>,
    stats: &BTreeMap<u32, TaskStats>,
) -> Vec<TaskCard> {
    tasks
        .iter()
        .map(|task| TaskCard {
            number: task.number,
            title: task.title.clone(),
            intent: task.intent.clone(),
            status: task.status,
            progress: progress(task.number),
            stats: stats.get(&task.number).copied(),
            selected: selected == Some(task.number),
        })
        .collect()
}

/// Resolve the selected task against the tasks that still exist.
///
/// The stored selection wins while it is a real task; otherwise the run's
/// current task wins while it exists; otherwise the first task. An invalid or
/// missing selection resolves to a real task (or `None` when there are none)
/// and never rewrites the stored preference.
pub fn resolve_task_selection(
    tasks: &[u32],
    stored: Option<u32>,
    current: Option<u32>,
) -> Option<u32> {
    stored
        .filter(|task| tasks.contains(task))
        .or_else(|| current.filter(|task| tasks.contains(task)))
        .or_else(|| tasks.first().copied())
}

/// The real count of tasks whose progress is `planned`, when at least one is.
///
/// The count comes from cards built from the run; when no plan gate is open
/// (or no task is planned) there is no `planned` count to show.
pub fn planned_task_count(cards: &[TaskCard]) -> Option<usize> {
    let count = cards
        .iter()
        .filter(|card| card.progress == Some(TaskProgress::Planned))
        .count();
    (count > 0).then_some(count)
}

/// The copy for the Changes empty states.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmptyState {
    pub title: &'static str,
    pub detail: String,
    /// The real planned task count when a plan gate is open.
    pub planned: Option<usize>,
}

impl EmptyState {
    /// No task file exists yet: there is nothing to review.
    pub fn no_tasks() -> Self {
        Self {
            title: "Nothing to review yet",
            detail: "The plan step writes the tasks; the diff appears once a task runs.".to_owned(),
            planned: None,
        }
    }

    /// The selected task has no files. When a plan gate is open, the detail
    /// carries the real count of planned tasks.
    pub fn no_files(planned: Option<usize>) -> Self {
        let detail = match planned {
            Some(count) => format!(
                "No files for this task. {} planned.",
                crate::ui::plural(count, "task")
            ),
            None => "No files for this task.".to_owned(),
        };
        Self {
            title: "Nothing to review yet",
            detail,
            planned,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use warp_flow_core::artifact::Status;
    use warp_flow_core::diff::{FileChange, FileStatus};

    fn task(number: u32, title: &str, intent: Option<&str>) -> TaskRow {
        TaskRow {
            number,
            title: title.to_owned(),
            intent: intent.map(str::to_owned),
            status: Status::ReadyForAgent,
            blocked_by: Vec::new(),
        }
    }

    #[test]
    fn selection_keeps_a_real_stored_task_then_current_then_first() {
        let tasks = [1, 2, 3];
        assert_eq!(
            resolve_task_selection(&tasks, Some(2), Some(3)),
            Some(2),
            "the stored task wins while it exists"
        );
        assert_eq!(
            resolve_task_selection(&tasks, Some(9), Some(3)),
            Some(3),
            "an invalid stored task falls back to the current task"
        );
        assert_eq!(
            resolve_task_selection(&tasks, Some(9), Some(9)),
            Some(1),
            "when neither is real the first task is used"
        );
        assert_eq!(
            resolve_task_selection(&tasks, None, None),
            Some(1),
            "a missing selection defaults to the first task"
        );
        assert_eq!(
            resolve_task_selection(&[], Some(1), Some(1)),
            None,
            "no tasks resolves to no selection without panicking"
        );
    }

    #[test]
    fn cards_carry_real_intent_progress_selection_and_stats() {
        let tasks = [
            task(1, "First", Some("the first slice.")),
            task(2, "Second", None),
        ];
        let mut stats = BTreeMap::new();
        stats.insert(
            1,
            TaskStats {
                files: 2,
                added: 3,
                removed: 1,
            },
        );
        let cards = task_cards_from(
            &tasks,
            |number| match number {
                1 => Some(TaskProgress::Done),
                2 => Some(TaskProgress::Planned),
                _ => None,
            },
            Some(1),
            &stats,
        );

        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].number, 1);
        assert_eq!(cards[0].title, "First");
        assert_eq!(cards[0].intent.as_deref(), Some("the first slice."));
        assert_eq!(cards[0].progress, Some(TaskProgress::Done));
        assert_eq!(cards[0].progress_label(), "done");
        assert_eq!(
            cards[0].stats,
            Some(TaskStats {
                files: 2,
                added: 3,
                removed: 1,
            })
        );
        assert_eq!(cards[0].stats_label(), "2 files · +3 −1");
        assert!(cards[0].selected);

        assert_eq!(cards[1].number, 2);
        assert_eq!(cards[1].intent, None, "no intent is not invented");
        assert_eq!(cards[1].progress, Some(TaskProgress::Planned));
        assert_eq!(
            cards[1].stats, None,
            "an unloaded task has no fixed stats and renders —"
        );
        assert_eq!(cards[1].stats_label(), "—");
        assert!(!cards[1].selected);
    }

    #[test]
    fn planned_count_is_real_and_only_present_when_a_plan_gate_is_open() {
        let card = |number: u32, progress: Option<TaskProgress>| TaskCard {
            number,
            title: format!("Task {number}"),
            intent: None,
            status: Status::ReadyForAgent,
            progress,
            stats: None,
            selected: false,
        };
        let planned = vec![
            card(1, Some(TaskProgress::Planned)),
            card(2, Some(TaskProgress::Planned)),
        ];
        assert_eq!(planned_task_count(&planned), Some(2));

        let mixed = vec![
            card(1, Some(TaskProgress::Planned)),
            card(2, Some(TaskProgress::Running)),
        ];
        assert_eq!(planned_task_count(&mixed), Some(1));

        let started = vec![card(1, Some(TaskProgress::Running))];
        assert_eq!(planned_task_count(&started), None);
        assert_eq!(planned_task_count(&[]), None);
    }

    #[test]
    fn empty_states_say_nothing_to_review_and_name_a_real_planned_count() {
        let no_tasks = EmptyState::no_tasks();
        assert_eq!(no_tasks.title, "Nothing to review yet");
        assert_eq!(no_tasks.planned, None);
        assert!(no_tasks.detail.contains("plan step writes the tasks"));

        let no_files = EmptyState::no_files(None);
        assert_eq!(no_files.title, "Nothing to review yet");
        assert_eq!(no_files.detail, "No files for this task.");
        assert_eq!(no_files.planned, None);

        let planned = EmptyState::no_files(Some(2));
        assert_eq!(planned.title, "Nothing to review yet");
        assert_eq!(planned.detail, "No files for this task. 2 tasks planned.");
        assert_eq!(planned.planned, Some(2));

        let one = EmptyState::no_files(Some(1));
        assert_eq!(one.detail, "No files for this task. 1 task planned.");
    }

    #[test]
    fn stats_come_from_the_real_diff_files() {
        let diff = TaskDiff {
            task: 1,
            branch: "agent/01-demo".to_owned(),
            exists: true,
            worktree: None,
            base: "main".to_owned(),
            commits: 2,
            files: vec![
                FileChange {
                    path: "src/a.rs".to_owned(),
                    old_path: None,
                    added: 4,
                    removed: 1,
                    binary: false,
                    status: FileStatus::Modified,
                },
                FileChange {
                    path: "src/b.rs".to_owned(),
                    old_path: None,
                    added: 2,
                    removed: 0,
                    binary: false,
                    status: FileStatus::Added,
                },
            ],
            patch: String::new(),
        };
        let stats = TaskStats::from_diff(&diff);
        assert_eq!(
            stats,
            TaskStats {
                files: 2,
                added: 6,
                removed: 1,
            }
        );
        assert_eq!(stats.label(), "2 files · +6 −1");
    }
}
