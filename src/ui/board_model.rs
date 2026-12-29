//! The pure board model the Runs board and its header render from.
//!
//! One reading of a [`crate::store::Snapshot`]: repository rows with visible
//! cards, seven workflow-ordered cells, the visible summary and count, the
//! contextual empty reason, and each card's meta line. Scope selects one exact
//! repository path; filter and query only narrow cards, never the store's
//! global counts or the Runs list's unfiltered totals.

use std::path::{Path, PathBuf};

use crate::store::{Column, RepoView, Run, RunFilter, Snapshot, age_words};

/// One visible card: the scanned run and the meta line the board draws for it.
#[derive(Clone, Debug)]
pub(crate) struct BoardCard<'a> {
    pub run: &'a Run,
    pub meta: CardMeta,
}

/// The meta line a card prints: `step · task 02`, the bare step, or the run's
/// honest state word when the record names no step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CardMeta {
    /// The one-line text for the card.
    pub text: String,
}

/// One repository row: its label facts and seven cells in workflow order.
#[derive(Clone, Debug)]
pub(crate) struct BoardRow<'a> {
    pub repo: &'a RepoView,
    /// How many visible cards the row holds.
    pub matching: usize,
    /// The repository's total run count when a filter or query is active;
    /// `None` when every run in the repository is already shown.
    pub total: Option<usize>,
    /// The repository's latest age, in the store's short form. It follows the
    /// repository, not the narrowed cards, so the board row and the Runs list
    /// show the same age for one repository.
    pub latest_age: Option<String>,
    /// One cell per [`Column::ALL`] lane, in that order.
    pub cells: [Vec<BoardCard<'a>>; 7],
}

impl<'a> BoardRow<'a> {
    /// The cards in `column`'s cell.
    pub(crate) fn cell(&self, column: Column) -> &[BoardCard<'a>] {
        match lane_index(column) {
            Some(index) => self.cells[index].as_slice(),
            None => &[],
        }
    }
}

/// One computation of the board from a snapshot: its rows, visible card count,
/// visible lane summary in summary order, and the reason when it is empty.
#[derive(Clone, Debug)]
pub(crate) struct Board<'a> {
    pub rows: Vec<BoardRow<'a>>,
    pub visible: usize,
    pub summary: Vec<(Column, usize)>,
    pub empty: Option<EmptyReason>,
}

/// Why a board has no visible cards. The exact sentences live here so the
/// header, a probe and the model cannot drift apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EmptyReason {
    /// The selected scope names a repository the scan does not hold. The name
    /// is the scope path, so the sentence can name it rather than promise it
    /// runs.
    UnknownScope { name: String },
    /// The Attention First lens found runs in the selected scope, but none in
    /// the two lanes that need a person.
    NoAttention,
    /// A query matched no card in the selected scope.
    Search,
    /// The active filter passed no run in the selected scope.
    Filter,
    /// The archived lens has no run in the selected scope.
    NoArchived,
    /// The scope has archived runs but no active one.
    NoActiveRuns,
    /// The selected scope has no runs at all.
    NoRuns,
}

impl EmptyReason {
    /// The exact sentence the empty board prints.
    pub(crate) fn message(&self) -> String {
        match self {
            Self::UnknownScope { name } => {
                format!("This repository is not in the current scan: {name}")
            }
            Self::NoAttention => "Nothing needs you right now.".to_owned(),
            Self::Search => "No run matches this search.".to_owned(),
            Self::Filter => "No runs match this filter.".to_owned(),
            Self::NoArchived => "No archived runs.".to_owned(),
            Self::NoActiveRuns => {
                "No active runs. Archived runs are under Show: Archived runs.".to_owned()
            }
            Self::NoRuns => "No runs yet. A new run starts in Triage.".to_owned(),
        }
    }
}

/// The two lanes the Attention First board shows: the states that need a
/// person, in workflow order. The default lens narrows the board to these so
/// the first paint at a laptop width spends its width on the runs waiting for
/// a person instead of empty earlier lanes.
const ATTENTION_LANES: [Column; 2] = [Column::Waiting, Column::Blocked];
const ALL_LANES: [Column; 7] = Column::ALL;

/// The lanes a board lens draws, in order: the two attention lanes for
/// Attention First, otherwise the full seven-lane workflow order.
pub(crate) fn board_lanes(attention_first: bool) -> &'static [Column] {
    if attention_first {
        &ATTENTION_LANES
    } else {
        &ALL_LANES
    }
}

/// Compute the board from a scan, scope, filter, Attention First lens, query
/// and archived repository paths.
///
/// Rows keep the snapshot's repository order and exist only when a repository
/// has at least one visible card. When the scope is All Repos, archived
/// repositories contribute no rows; an explicit repository scope still shows
/// an archived repository. Cells follow [`Column::ALL`]; cards keep their
/// snapshot order inside a cell. `attention_first` narrows the cards to
/// Waiting + Blocked and the renderer to those two lanes; `filter` is the
/// ordinary filter from the same menu. The window keeps the two mutually
/// exclusive, so `attention_first` wins when both are set. The empty reason
/// names the first stage that leaves nothing: a scope the snapshot does not
/// hold, no runs in scope, no attention runs, the filter, or the query.
pub(crate) fn board_lens<'a>(
    snapshot: &'a Snapshot,
    scope: Option<&Path>,
    filter: RunFilter,
    attention_first: bool,
    query: &str,
    archived: &[PathBuf],
) -> Board<'a> {
    let query = query.trim();
    let narrowed = attention_first || filter != RunFilter::All || !query.is_empty();
    let archived_lens = filter == RunFilter::Archived && !attention_first;
    // Ordinary lenses leave an archived run out; the archived lens reads only
    // archived runs, in the lanes they still have. It is a lens over the same
    // board, never an eighth lane.
    let eligible = |run: &Run| {
        if archived_lens {
            run.archived
        } else {
            !run.archived
        }
    };
    let lane_passes = |column: Column| {
        if attention_first {
            column.is_attention()
        } else {
            archived_lens || filter.passes(column)
        }
    };
    let passes = |run: &Run| eligible(run) && lane_passes(run.column);
    let mut board = Board {
        rows: Vec::new(),
        visible: 0,
        summary: Vec::new(),
        empty: None,
    };
    let mut scope_runs = 0usize;
    let mut filtered_runs = 0usize;
    let mut archived_runs = 0usize;
    let mut attention_runs = 0usize;

    for repo in snapshot.repos.iter().filter(|repo| match scope {
        Some(path) => repo.path == path,
        None => !archived.iter().any(|path| path == &repo.path),
    }) {
        scope_runs += repo.runs.iter().filter(|run| eligible(run)).count();
        archived_runs += repo.runs.iter().filter(|run| run.archived).count();
        attention_runs += repo
            .runs
            .iter()
            .filter(|run| eligible(run) && run.column.is_attention())
            .count();
        filtered_runs += repo.runs.iter().filter(|run| passes(run)).count();

        let cells: [Vec<BoardCard<'a>>; 7] = std::array::from_fn(|index| {
            let column = Column::ALL[index];
            if !lane_passes(column) {
                return Vec::new();
            }
            repo.runs
                .iter()
                .filter(|run| {
                    run.column == column && passes(run) && matches_query(run, &repo.name, query)
                })
                .map(|run| BoardCard {
                    run,
                    meta: card_meta(run),
                })
                .collect()
        });

        let matching: usize = cells.iter().map(Vec::len).sum();
        if matching == 0 {
            continue;
        }
        board.rows.push(BoardRow {
            repo,
            matching,
            total: narrowed.then_some(repo.runs.iter().filter(|run| eligible(run)).count()),
            latest_age: repo
                .runs
                .iter()
                .filter(|run| eligible(run))
                .filter_map(|run| run.updated)
                .max()
                .and_then(|at| age_words(Some(at))),
            cells,
        });
    }

    let visible: usize = board.rows.iter().map(|row| row.matching).sum();
    let summary = state_summary(
        board
            .rows
            .iter()
            .flat_map(|row| row.cells.iter().flatten())
            .map(|card| card.run),
    );
    board.visible = visible;
    board.summary = summary;
    board.empty = if board.visible > 0 {
        None
    } else if let Some(path) = scope
        && snapshot.repo(path).is_none()
    {
        // A scope the scan does not hold (a stale selection, or a repository
        // that left the scan) is not a repository with zero runs: name it
        // instead of promising a new run starts there.
        Some(EmptyReason::UnknownScope {
            name: scope_name(path),
        })
    } else if scope_runs == 0 {
        Some(if archived_lens {
            EmptyReason::NoArchived
        } else if archived_runs > 0 {
            EmptyReason::NoActiveRuns
        } else {
            EmptyReason::NoRuns
        })
    } else if attention_first && attention_runs == 0 {
        Some(EmptyReason::NoAttention)
    } else if filtered_runs == 0 {
        Some(EmptyReason::Filter)
    } else {
        Some(EmptyReason::Search)
    };
    board
}

/// The name an unknown scope is called by in the empty sentence and the
/// header: the folder name, or the whole path when the path has none.
pub(crate) fn scope_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| path.display().to_string())
}

/// Count runs per lane in summary order, omitting zero lanes. The board uses
/// it for its header; list summaries call it with the unfiltered scope so
/// every surface counts through one helper.
pub(crate) fn state_summary<'a>(runs: impl IntoIterator<Item = &'a Run>) -> Vec<(Column, usize)> {
    let mut counts = [0usize; 7];
    for run in runs {
        if let Some(index) = lane_index(run.column) {
            counts[index] += 1;
        }
    }
    Column::BOARD
        .into_iter()
        .filter_map(|column| {
            let count = counts[lane_index(column)?];
            (count > 0).then_some((column, count))
        })
        .collect()
}

/// The meta line for a run: the store's current step and task, or the run's
/// state word when the record names no step. Never invents a step the record
/// does not contain.
pub(crate) fn card_meta(run: &Run) -> CardMeta {
    let (step, task) = run.current_step_and_task();
    let step = step.trim();
    if step.is_empty() || step == "—" {
        return CardMeta {
            text: run.status.label().to_owned(),
        };
    }
    let text = match task {
        Some(number) => format!("{step} · task {number:02}"),
        None => step.to_owned(),
    };
    CardMeta { text }
}

/// Whether `run`, filed under the repository named `repo_name`, matches the
/// query. Every whitespace-separated term must occur in the title, id,
/// repository name, lane word, state word, current step or current task; an
/// empty query matches every card. Matching is case-insensitive.
pub(crate) fn matches_query(run: &Run, repo_name: &str, query: &str) -> bool {
    let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if terms.is_empty() {
        return true;
    }
    let text = search_text(run, repo_name);
    terms.iter().all(|term| text.contains(term.as_str()))
}

/// The lower-cased text a query is matched against.
fn search_text(run: &Run, repo_name: &str) -> String {
    let (step, task) = run.current_step_and_task();
    let mut parts = vec![
        run.title.clone(),
        run.key.id.clone(),
        repo_name.to_owned(),
        run.column.state_word().to_owned(),
        run.status.label().to_owned(),
    ];
    let step = step.trim();
    if !step.is_empty() && step != "—" {
        parts.push(step.to_owned());
    }
    if let Some(task) = task {
        parts.push(format!("task {task:02}"));
    }
    parts.join(" ").to_lowercase()
}

/// The index of a lane in [`Column::ALL`].
fn lane_index(column: Column) -> Option<usize> {
    Column::ALL
        .iter()
        .position(|candidate| *candidate == column)
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, SystemTime};

    use super::*;
    use crate::store::{
        Column, RepoView, Run, RunFilter, RunKey, RunRow, RunState, Snapshot, age_words,
    };

    fn repo_path(name: &str) -> std::path::PathBuf {
        std::path::PathBuf::from(format!("/repos/{name}"))
    }

    fn run(repo: &Path, id: &str, title: &str, status: RunState, step: &str) -> Run {
        Run {
            key: RunKey {
                repo: repo.to_path_buf(),
                id: id.to_owned(),
            },
            dir: repo.join(".scratch").join(id),
            has_run: true,
            title: title.to_owned(),
            status,
            column: Column::from_state(status, false),
            held_result: false,
            waiting_for_door: false,
            step: step.to_owned(),
            workflow: "implement@1".to_owned(),
            attempts: 0,
            attempt_budget: None,
            tasks_total: 0,
            tasks_done: 0,
            task_rows: Vec::new(),
            task_levels: Vec::new(),
            question: None,
            open_questions: Vec::new(),
            rows: Vec::new(),
            stop_reason: None,
            graph: None,
            workflow_path: None,
            workflow_note: None,
            steps: Vec::new(),
            spec: String::new(),
            result_summary: None,
            tasks: String::new(),
            sessions: Vec::new(),
            repairs: Vec::new(),
            evidence: Vec::new(),
            note: None,
            started: None,
            archived: false,
            updated: None,
            scan_stamp: 0,
        }
    }

    fn repo(name: &str, runs: Vec<Run>) -> RepoView {
        let path = repo_path(name);
        RepoView {
            path: path.clone(),
            name: name.to_owned(),
            root: Some(path),
            dirty: false,
            note: None,
            gates: 2,
            flows: Vec::new(),
            flows_problem: None,
            driver: None,
            runs,
        }
    }

    fn snapshot(repos: Vec<RepoView>) -> Snapshot {
        Snapshot { repos }
    }

    fn cell_ids<'a>(row: &'a BoardRow<'_>, column: Column) -> Vec<&'a str> {
        row.cell(column)
            .iter()
            .map(|card| card.run.key.id.as_str())
            .collect()
    }

    fn all_ids<'a>(board: &'a Board<'_>) -> Vec<&'a str> {
        board
            .rows
            .iter()
            .flat_map(|row| row.cells.iter().flatten())
            .map(|card| card.run.key.id.as_str())
            .collect()
    }

    fn strings(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    #[test]
    fn every_row_has_seven_workflow_ordered_cells_and_each_card_appears_once() {
        let path = repo_path("alpha");
        let runs = vec![
            run(&path, "triage", "Triage run", RunState::NeedsTriage, ""),
            run(&path, "ready", "Ready run", RunState::ReadyForAgent, ""),
            run(&path, "running", "Running run", RunState::Running, ""),
            run(&path, "waiting", "Waiting run", RunState::Waiting, ""),
            run(&path, "blocked", "Blocked run", RunState::Blocked, ""),
            run(&path, "paused", "Paused run", RunState::Paused, ""),
            run(&path, "merged", "Landed run", RunState::Merged, ""),
        ];
        let snap = snapshot(vec![repo("alpha", runs)]);
        let model = board_lens(&snap, None, RunFilter::All, false, "", &[]);
        assert_eq!(model.rows.len(), 1);
        assert_eq!(model.visible, 7);
        assert_eq!(model.empty, None);

        let row = &model.rows[0];
        assert_eq!(row.cells.len(), 7);
        let columns: Vec<&str> = row
            .cells
            .iter()
            .map(|cell| cell.first().map_or("empty", |card| card.run.column.key()))
            .collect();
        assert_eq!(
            columns,
            vec![
                "triage", "ready", "running", "waiting", "blocked", "paused", "merged"
            ]
        );
        for column in Column::ALL {
            let cards = row.cell(column);
            assert_eq!(cards.len(), 1, "one card in {}", column.key());
            assert_eq!(cards[0].run.column, column);
            assert_eq!(cards[0].run.key.id, column.key());
        }

        let mut seen = all_ids(&model);
        assert_eq!(seen.len(), 7);
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), 7, "every card appears exactly once");

        assert_eq!(
            model.summary,
            vec![
                (Column::Waiting, 1),
                (Column::Blocked, 1),
                (Column::Running, 1),
                (Column::Paused, 1),
                (Column::Ready, 1),
                (Column::Triage, 1),
                (Column::Merged, 1),
            ]
        );
    }

    #[test]
    fn rows_exist_only_for_repositories_with_visible_cards_in_snapshot_order() {
        let alpha = repo_path("alpha");
        let beta = repo_path("beta");
        let gamma = repo_path("gamma");
        let snap = snapshot(vec![
            repo("empty", vec![]),
            repo(
                "alpha",
                vec![run(
                    &alpha,
                    "a1",
                    "Alpha waiting",
                    RunState::Waiting,
                    "review@01",
                )],
            ),
            repo(
                "gamma",
                vec![run(&gamma, "g1", "Gamma landed", RunState::Merged, "")],
            ),
            repo(
                "beta",
                vec![run(&beta, "b1", "Beta running", RunState::Running, "code")],
            ),
        ]);

        let all = board_lens(&snap, None, RunFilter::All, false, "", &[]);
        assert_eq!(
            all.rows
                .iter()
                .map(|row| row.repo.name.as_str())
                .collect::<Vec<_>>(),
            vec!["alpha", "gamma", "beta"]
        );
        let needs = board_lens(&snap, None, RunFilter::Need, false, "", &[]).rows;
        assert_eq!(
            needs
                .iter()
                .map(|row| row.repo.name.as_str())
                .collect::<Vec<_>>(),
            vec!["alpha"]
        );
        let running = board_lens(&snap, None, RunFilter::Running, false, "", &[]);
        assert_eq!(
            running
                .rows
                .iter()
                .map(|row| row.repo.name.as_str())
                .collect::<Vec<_>>(),
            vec!["beta"]
        );
        let landed = board_lens(&snap, None, RunFilter::Landed, false, "", &[]);
        assert_eq!(
            landed
                .rows
                .iter()
                .map(|row| row.repo.name.as_str())
                .collect::<Vec<_>>(),
            vec!["gamma"]
        );
        let searched = board_lens(&snap, None, RunFilter::All, false, "beta", &[]);
        assert_eq!(
            searched
                .rows
                .iter()
                .map(|row| row.repo.name.as_str())
                .collect::<Vec<_>>(),
            vec!["beta"]
        );
        let scoped = board_lens(&snap, Some(alpha.as_path()), RunFilter::All, false, "", &[]);
        assert_eq!(scoped.rows.len(), 1);
        assert_eq!(scoped.rows[0].repo.path, alpha);
    }

    #[test]
    fn scope_selects_one_exact_repository_path() {
        let app = repo_path("app");
        let app_two = repo_path("app-two");
        let snap = snapshot(vec![
            repo(
                "app",
                vec![run(&app, "a1", "App run", RunState::Running, "code")],
            ),
            repo(
                "app-two",
                vec![run(&app_two, "b1", "Other run", RunState::Running, "code")],
            ),
        ]);

        let scoped = board_lens(&snap, Some(app.as_path()), RunFilter::All, false, "", &[]);
        assert_eq!(scoped.rows.len(), 1);
        assert_eq!(scoped.rows[0].repo.path, app);
        assert_eq!(scoped.visible, 1);

        let sibling = board_lens(
            &snap,
            Some(app_two.as_path()),
            RunFilter::All,
            false,
            "",
            &[],
        );
        assert_eq!(sibling.rows.len(), 1);
        assert_eq!(sibling.rows[0].repo.path, app_two);

        let prefix = board_lens(
            &snap,
            Some(Path::new("/repos/ap")),
            RunFilter::All,
            false,
            "",
            &[],
        );
        assert!(prefix.rows.is_empty());
        assert_eq!(prefix.visible, 0);
        assert_eq!(
            prefix.empty,
            Some(EmptyReason::UnknownScope {
                name: "ap".to_owned()
            })
        );

        let missing = board_lens(
            &snap,
            Some(Path::new("/elsewhere/app")),
            RunFilter::Need,
            false,
            "run",
            &[],
        );
        assert!(missing.rows.is_empty());
        assert_eq!(
            missing.empty,
            Some(EmptyReason::UnknownScope {
                name: "app".to_owned()
            }),
            "an unknown scope outranks the filter and the query"
        );
        assert_eq!(
            EmptyReason::UnknownScope {
                name: "app".to_owned()
            }
            .message(),
            "This repository is not in the current scan: app"
        );
    }

    #[test]
    fn cards_keep_snapshot_order_within_a_cell_and_when_narrowed() {
        let path = repo_path("demo");
        let snap = snapshot(vec![repo(
            "demo",
            vec![
                run(&path, "r2", "Apple", RunState::Waiting, ""),
                run(&path, "r4", "Ignored", RunState::Running, ""),
                run(&path, "r1", "Mango", RunState::Waiting, ""),
                run(&path, "r3", "Peach", RunState::Waiting, ""),
            ],
        )]);

        let model = board_lens(&snap, None, RunFilter::All, false, "", &[]);
        let row = &model.rows[0];
        assert_eq!(cell_ids(row, Column::Waiting), vec!["r2", "r1", "r3"]);
        assert_eq!(cell_ids(row, Column::Running), vec!["r4"]);

        let searched = board_lens(&snap, None, RunFilter::All, false, "p", &[]);
        let row = &searched.rows[0];
        assert_eq!(
            cell_ids(row, Column::Waiting),
            vec!["r2", "r3"],
            "querying narrows without reordering the snapshot's cards"
        );
        assert!(row.cell(Column::Running).is_empty());
        assert_eq!(searched.visible, 2);
    }

    #[test]
    fn row_labels_carry_matching_count_total_when_narrowed_and_latest_age() {
        let path = repo_path("alpha");
        let now = SystemTime::now();
        let waiting_at = now - Duration::from_secs(195);
        let running_at = now - Duration::from_secs(75);
        let landed_at = now - Duration::from_secs(605);

        let mut waiting = run(&path, "wait", "Wait", RunState::Waiting, "review@01");
        waiting.updated = Some(waiting_at);
        let mut running = run(&path, "run", "Run", RunState::Running, "code");
        running.updated = Some(running_at);
        let mut landed = run(&path, "land", "Land", RunState::Merged, "");
        landed.updated = Some(landed_at);
        let snap = snapshot(vec![repo("alpha", vec![waiting, running, landed])]);

        let all = board_lens(&snap, None, RunFilter::All, false, "", &[]);
        let row = &all.rows[0];
        assert_eq!(row.matching, 3);
        assert_eq!(row.total, None);
        assert_eq!(row.latest_age, age_words(Some(running_at)));

        let needs = board_lens(&snap, None, RunFilter::Need, false, "", &[]);
        let row = &needs.rows[0];
        assert_eq!(row.matching, 1);
        assert_eq!(row.total, Some(3));
        assert_eq!(
            row.latest_age,
            age_words(Some(running_at)),
            "the repository's latest age ignores the narrowing, like the Runs list row"
        );

        let searched = board_lens(&snap, None, RunFilter::All, false, "land", &[]);
        let row = &searched.rows[0];
        assert_eq!(row.matching, 1);
        assert_eq!(row.total, Some(3));
        assert_eq!(row.latest_age, age_words(Some(running_at)));

        let matched_all = board_lens(&snap, None, RunFilter::All, false, "alpha", &[]);
        assert_eq!(matched_all.rows[0].matching, 3);
        assert_eq!(
            matched_all.rows[0].total,
            Some(3),
            "a narrowing that still matches every run still reports the total"
        );
    }

    #[test]
    fn a_row_without_a_readable_timestamp_has_no_latest_age() {
        let path = repo_path("alpha");
        let snap = snapshot(vec![repo(
            "alpha",
            vec![run(&path, "a1", "No stamp", RunState::Running, "code")],
        )]);
        let model = board_lens(&snap, None, RunFilter::All, false, "", &[]);
        assert_eq!(model.rows[0].latest_age, None);
    }

    #[test]
    fn summary_counts_only_visible_cards_in_summary_order() {
        let alpha = repo_path("alpha");
        let beta = repo_path("beta");
        let snap = snapshot(vec![
            repo(
                "alpha",
                vec![
                    run(&alpha, "w1", "Wait 1", RunState::Waiting, ""),
                    run(&alpha, "w2", "Wait 2", RunState::Waiting, ""),
                    run(&alpha, "b1", "Blocked 1", RunState::Blocked, ""),
                    run(&alpha, "r1", "Run 1", RunState::Running, ""),
                    run(&alpha, "r2", "Run 2", RunState::Running, ""),
                    run(&alpha, "p1", "Paused 1", RunState::Paused, ""),
                    run(&alpha, "l1", "Landed 1", RunState::Merged, ""),
                ],
            ),
            repo(
                "beta",
                vec![run(&beta, "l2", "Landed 2", RunState::Merged, "")],
            ),
        ]);

        let all = board_lens(&snap, None, RunFilter::All, false, "", &[]);
        assert_eq!(all.visible, 8);
        assert_eq!(
            all.summary,
            vec![
                (Column::Waiting, 2),
                (Column::Blocked, 1),
                (Column::Running, 2),
                (Column::Paused, 1),
                (Column::Merged, 2),
            ],
            "summary order, non-zero lanes only: ready and triage are omitted"
        );

        let needs = board_lens(&snap, None, RunFilter::Need, false, "", &[]);
        assert_eq!(needs.visible, 3, "paused is not a needs-you lane");
        assert_eq!(
            needs.summary,
            vec![(Column::Waiting, 2), (Column::Blocked, 1)]
        );

        let landed = board_lens(&snap, None, RunFilter::All, false, "landed", &[]);
        assert_eq!(landed.visible, 2);
        assert_eq!(landed.summary, vec![(Column::Merged, 2)]);

        let all_runs: Vec<&Run> = snap.runs().collect();
        assert_eq!(state_summary(all_runs), all.summary);
        assert!(state_summary(std::iter::empty::<&Run>()).is_empty());
    }

    #[test]
    fn empty_reason_names_the_narrowing_that_removed_the_last_card() {
        let primary = repo_path("primary");
        let empty = repo_path("empty");
        let snap = snapshot(vec![
            repo(
                "primary",
                vec![
                    run(&primary, "wait", "Wait", RunState::Waiting, ""),
                    run(&primary, "run", "Run", RunState::Running, ""),
                ],
            ),
            repo("empty", vec![]),
        ]);

        let no_runs = board_lens(
            &snap,
            Some(empty.as_path()),
            RunFilter::Landed,
            false,
            "zzz",
            &[],
        );
        assert!(no_runs.rows.is_empty());
        assert_eq!(no_runs.visible, 0);
        assert_eq!(no_runs.empty, Some(EmptyReason::NoRuns));
        assert_eq!(
            EmptyReason::NoRuns.message(),
            "No runs yet. A new run starts in Triage."
        );

        let filtered = board_lens(
            &snap,
            Some(primary.as_path()),
            RunFilter::Landed,
            false,
            "waiting",
            &[],
        );
        assert_eq!(filtered.empty, Some(EmptyReason::Filter));
        assert_eq!(EmptyReason::Filter.message(), "No runs match this filter.");

        let filtered_all = board_lens(&snap, None, RunFilter::Landed, false, "", &[]);
        assert_eq!(filtered_all.empty, Some(EmptyReason::Filter));

        let searched = board_lens(&snap, None, RunFilter::All, false, "zzz", &[]);
        assert_eq!(searched.empty, Some(EmptyReason::Search));
        assert_eq!(EmptyReason::Search.message(), "No run matches this search.");

        let searched_narrowed = board_lens(&snap, None, RunFilter::Running, false, "wait", &[]);
        assert_eq!(searched_narrowed.empty, Some(EmptyReason::Search));

        let blank = board_lens(&snap, None, RunFilter::All, false, "   ", &[]);
        assert_eq!(blank.empty, None);
        assert_eq!(blank.visible, 2);

        let empty_snapshot = snapshot(vec![repo("empty", vec![])]);
        assert_eq!(
            board_lens(&empty_snapshot, None, RunFilter::All, false, "", &[]).empty,
            Some(EmptyReason::NoRuns)
        );
    }

    #[test]
    fn query_matches_title_id_repository_lane_state_current_step_and_task() {
        let path = repo_path("payments");
        let checkout = run(
            &path,
            "07-checkout-retry",
            "Fix checkout retry",
            RunState::NeedsInfo,
            "code@02, review@01",
        );
        let waiting = run(
            &path,
            "11-awaiting",
            "Awaiting customer",
            RunState::Waiting,
            "review@1",
        );
        let blocked = run(
            &path,
            "08-stuck",
            "Stuck import",
            RunState::Abandoned,
            "analyze",
        );
        let landed = run(&path, "09-ship", "Ship ledger", RunState::Merged, "—");
        let snap = snapshot(vec![repo(
            "payments",
            vec![checkout, waiting, blocked, landed],
        )]);
        let hits = |query: &str| -> Vec<String> {
            board_lens(&snap, None, RunFilter::All, false, query, &[])
                .rows
                .iter()
                .flat_map(|row| row.cells.iter().flatten())
                .map(|card| card.run.key.id.clone())
                .collect()
        };

        assert_eq!(hits("CHECKOUT"), strings(&["07-checkout-retry"]));
        assert_eq!(hits("07-check"), strings(&["07-checkout-retry"]));
        assert_eq!(
            hits("payments"),
            strings(&["07-checkout-retry", "11-awaiting", "08-stuck", "09-ship"])
        );
        assert_eq!(hits("triage"), strings(&["07-checkout-retry"]));
        assert_eq!(hits("waiting on you"), strings(&["11-awaiting"]));
        assert_eq!(hits("waiting"), strings(&["11-awaiting"]));
        assert_eq!(hits("blocked"), strings(&["08-stuck"]));
        assert_eq!(hits("abandoned"), strings(&["08-stuck"]));
        assert_eq!(hits("landed"), strings(&["09-ship"]));
        assert_eq!(hits("merged"), strings(&["09-ship"]));
        assert_eq!(hits("code"), strings(&["07-checkout-retry"]));
        assert_eq!(hits("task 02"), strings(&["07-checkout-retry"]));
        assert_eq!(hits("code 2"), strings(&["07-checkout-retry"]));
        assert_eq!(hits("task 01"), strings(&["11-awaiting"]));
        assert_eq!(
            hits("review"),
            strings(&["11-awaiting"]),
            "only the current step/task matches, not every name in the running list"
        );
        assert_eq!(hits("analyze"), strings(&["08-stuck"]));
        assert_eq!(hits("checkout code"), strings(&["07-checkout-retry"]));
        assert_eq!(hits("payments triage"), strings(&["07-checkout-retry"]));
        assert_eq!(hits("zzz"), strings(&[]));
        assert_eq!(
            hits("   "),
            strings(&["07-checkout-retry", "11-awaiting", "08-stuck", "09-ship"])
        );
        assert_eq!(hits("  checkout  "), strings(&["07-checkout-retry"]));
    }

    #[test]
    fn card_meta_uses_the_current_step_and_task_with_an_honest_state_fallback() {
        let path = repo_path("alpha");
        let in_flight = run(
            &path,
            "inflight",
            "Inflight",
            RunState::Running,
            "code@02, review@01",
        );
        let meta = card_meta(&in_flight);
        assert_eq!(meta.text, "code · task 02");

        let mut logged = run(&path, "logged", "Logged", RunState::Blocked, "");
        logged.rows = vec![
            RunRow {
                step: "analyze".to_owned(),
                task: "-".to_owned(),
                attempt: "1".to_owned(),
                outcome: "done".to_owned(),
                at: String::new(),
            },
            RunRow {
                step: "review".to_owned(),
                task: "03".to_owned(),
                attempt: "1".to_owned(),
                outcome: "done".to_owned(),
                at: String::new(),
            },
        ];
        let meta = card_meta(&logged);
        assert_eq!(meta.text, "review · task 03");

        let bare = run(&path, "bare", "Bare", RunState::Running, "analyze");
        let meta = card_meta(&bare);
        assert_eq!(meta.text, "analyze");

        let paused = run(&path, "paused", "Paused", RunState::Paused, "—");
        let meta = card_meta(&paused);
        assert_eq!(meta.text, "paused");

        let merged = run(&path, "merged", "Merged", RunState::Merged, "");
        assert_eq!(card_meta(&merged).text, "merged");
        let triage = run(&path, "triage", "Triage", RunState::NeedsTriage, "");
        assert_eq!(card_meta(&triage).text, "triage");
        let abandoned = run(&path, "abandoned", "Abandoned", RunState::Abandoned, "");
        assert_eq!(card_meta(&abandoned).text, "abandoned");

        let snap = snapshot(vec![repo("alpha", vec![in_flight])]);
        let model = board_lens(&snap, None, RunFilter::All, false, "", &[]);
        let card = &model.rows[0].cell(Column::Running)[0];
        assert_eq!(card.meta, card_meta(card.run));
        assert_eq!(
            card.run.step, "code@02, review@01",
            "the model reads the raw step through the store helper and leaves it untouched"
        );
    }

    #[test]
    fn scope_filter_and_query_combine_on_cards_rows_summary_and_counts() {
        let alpha = repo_path("alpha");
        let beta = repo_path("beta");
        let now = SystemTime::now();
        let alpha_wait_at = now - Duration::from_secs(195);
        let alpha_run_at = now - Duration::from_secs(75);
        let beta_run_at = now - Duration::from_secs(15);

        let mut a_wait = run(
            &alpha,
            "a-wait",
            "Fix checkout flow",
            RunState::Waiting,
            "review@01",
        );
        a_wait.updated = Some(alpha_wait_at);
        let mut a_run = run(&alpha, "a-run", "Build pipeline", RunState::Running, "code");
        a_run.updated = Some(alpha_run_at);
        let a_land = run(&alpha, "a-land", "Ship release", RunState::Merged, "merge");
        let mut b_wait = run(&beta, "b-wait", "Review docs", RunState::Waiting, "analyze");
        b_wait.updated = Some(now - Duration::from_secs(605));
        let mut b_run = run(
            &beta,
            "b-run",
            "Checkout tests",
            RunState::Running,
            "code@03",
        );
        b_run.updated = Some(beta_run_at);
        let snap = snapshot(vec![
            repo("alpha", vec![a_wait, a_run, a_land]),
            repo("beta", vec![b_wait, b_run]),
        ]);

        let combined = board_lens(
            &snap,
            Some(alpha.as_path()),
            RunFilter::Need,
            false,
            "checkout",
            &[],
        );
        assert_eq!(combined.rows.len(), 1);
        let row = &combined.rows[0];
        assert_eq!(row.repo.name, "alpha");
        assert_eq!(row.matching, 1);
        assert_eq!(row.total, Some(3));
        assert_eq!(row.latest_age, age_words(Some(alpha_run_at)));
        assert_eq!(cell_ids(row, Column::Waiting), vec!["a-wait"]);
        assert!(row.cell(Column::Running).is_empty());
        assert!(row.cell(Column::Merged).is_empty());
        assert_eq!(combined.visible, 1);
        assert_eq!(combined.summary, vec![(Column::Waiting, 1)]);
        assert_eq!(combined.empty, None);

        let across = board_lens(&snap, None, RunFilter::Need, false, "checkout", &[]);
        assert_eq!(across.rows.len(), 1);
        assert_eq!(across.rows[0].repo.name, "alpha");
        assert_eq!(across.visible, 1);

        let running = board_lens(&snap, None, RunFilter::Running, false, "checkout", &[]);
        assert_eq!(running.rows.len(), 1);
        let row = &running.rows[0];
        assert_eq!(row.repo.name, "beta");
        assert_eq!(row.matching, 1);
        assert_eq!(row.total, Some(2));
        assert_eq!(row.latest_age, age_words(Some(beta_run_at)));
        assert_eq!(running.visible, 1);
        assert_eq!(running.summary, vec![(Column::Running, 1)]);

        let searched = board_lens(&snap, None, RunFilter::All, false, "checkout", &[]);
        assert_eq!(
            searched
                .rows
                .iter()
                .map(|row| row.repo.name.as_str())
                .collect::<Vec<_>>(),
            vec!["alpha", "beta"]
        );
        assert_eq!(searched.visible, 2);
        assert_eq!(
            searched.summary,
            vec![(Column::Waiting, 1), (Column::Running, 1)]
        );
        assert!(
            searched.rows.iter().all(|row| row.total.is_some()),
            "every narrowed row carries its repository total"
        );

        let scoped = board_lens(&snap, Some(beta.as_path()), RunFilter::All, false, "", &[]);
        assert_eq!(scoped.rows[0].matching, 2);
        assert_eq!(scoped.rows[0].total, None);
        assert_eq!(scoped.visible, 2);
        assert_eq!(
            scoped.summary,
            vec![(Column::Waiting, 1), (Column::Running, 1)]
        );

        let contradictory = board_lens(
            &snap,
            Some(beta.as_path()),
            RunFilter::Need,
            false,
            "checkout",
            &[],
        );
        assert_eq!(
            contradictory.empty,
            Some(EmptyReason::Search),
            "the filter leaves a run, then the query removes it"
        );
    }

    #[test]
    fn archived_repositories_leave_all_repos_but_remain_reachable_by_scope() {
        let alpha = repo_path("alpha");
        let beta = repo_path("beta");
        let snap = snapshot(vec![
            repo(
                "alpha",
                vec![run(&alpha, "a", "Alpha run", RunState::Running, "")],
            ),
            repo(
                "beta",
                vec![run(&beta, "b", "Beta run", RunState::Waiting, "")],
            ),
        ]);
        let archived = [beta.clone()];

        let all = board_lens(&snap, None, RunFilter::All, false, "", &archived);
        assert_eq!(all.rows.len(), 1);
        assert_eq!(all_ids(&all), vec!["a"]);
        assert_eq!(all.visible, 1);
        assert_eq!(all.summary, vec![(Column::Running, 1)]);

        let scoped = board_lens(
            &snap,
            Some(beta.as_path()),
            RunFilter::All,
            false,
            "",
            &archived,
        );
        assert_eq!(all_ids(&scoped), vec!["b"]);
        assert_eq!(scoped.visible, 1);
        assert_eq!(scoped.summary, vec![(Column::Waiting, 1)]);
    }

    #[test]
    fn archived_runs_leave_the_ordinary_board_and_counts_for_the_archived_lens() {
        let alpha = repo_path("alpha");
        let mut archived = run(&alpha, "old", "Old run", RunState::Done, "");
        archived.archived = true;
        let active = run(&alpha, "new", "New run", RunState::Running, "");
        let snap = snapshot(vec![repo("alpha", vec![active, archived])]);

        let all = board_lens(&snap, None, RunFilter::All, false, "", &[]);
        assert_eq!(all.visible, 1, "All leaves the archived run out");
        assert_eq!(all_ids(&all), vec!["new"]);
        assert_eq!(all.summary, vec![(Column::Running, 1)]);

        let archived_lens = board_lens(&snap, None, RunFilter::Archived, false, "", &[]);
        assert_eq!(archived_lens.visible, 1);
        assert_eq!(all_ids(&archived_lens), vec!["old"]);
        assert_eq!(archived_lens.summary, vec![(Column::Merged, 1)]);
        assert_eq!(
            archived_lens.rows[0].total,
            Some(1),
            "the archived lens names its own one run, not the two on disk"
        );

        let merged = snap
            .lane_counts()
            .into_iter()
            .find(|(column, _)| *column == Column::Merged)
            .expect("merged lane")
            .1;
        assert_eq!(merged, 0, "global counts leave the archived run out");
        assert_eq!(snap.active_runs().count(), 1);
        assert_eq!(snap.scope_counts(None).total, 1);
        assert_eq!(snap.repo(&alpha).expect("repo").active_runs().count(), 1);
        assert_eq!(
            snap.repo(&alpha).expect("repo").state_counts(),
            vec![(Column::Running, 1)]
        );

        let no_archive = snapshot(vec![repo(
            "alpha",
            vec![run(&alpha, "new", "New run", RunState::Running, "")],
        )]);
        assert_eq!(
            board_lens(&no_archive, None, RunFilter::Archived, false, "", &[]).empty,
            Some(EmptyReason::NoArchived)
        );

        // The helper's run is active; mark a fresh one archived for this case.
        let mut only_archived = snapshot(vec![repo(
            "alpha",
            vec![run(&alpha, "old", "Old run", RunState::Done, "")],
        )]);
        only_archived.repos[0].runs[0].archived = true;
        assert_eq!(
            board_lens(&only_archived, None, RunFilter::All, false, "", &[]).empty,
            Some(EmptyReason::NoActiveRuns)
        );
    }

    #[test]
    fn attention_first_lens_narrows_cards_lanes_and_empty_reason() {
        let alpha = repo_path("alpha");
        let mut archived_wait = run(&alpha, "aw", "Archived wait", RunState::Waiting, "");
        archived_wait.archived = true;
        let snap = snapshot(vec![repo(
            "alpha",
            vec![
                run(&alpha, "r1", "Ready", RunState::ReadyForAgent, ""),
                run(&alpha, "run1", "Running", RunState::Running, ""),
                run(&alpha, "w1", "Waiting", RunState::Waiting, ""),
                run(&alpha, "b1", "Blocked", RunState::Blocked, ""),
                archived_wait,
            ],
        )]);

        let lens = board_lens(&snap, None, RunFilter::All, true, "", &[]);
        assert_eq!(lens.visible, 2);
        assert_eq!(all_ids(&lens), vec!["w1", "b1"]);
        assert_eq!(
            lens.summary,
            vec![(Column::Waiting, 1), (Column::Blocked, 1)]
        );
        assert_eq!(lens.empty, None);
        let row = &lens.rows[0];
        for column in Column::ALL {
            let expected: &[&str] = match column {
                Column::Waiting => &["w1"],
                Column::Blocked => &["b1"],
                _ => &[],
            };
            assert_eq!(cell_ids(row, column), expected.to_vec());
        }

        let overriding = board_lens(&snap, None, RunFilter::Running, true, "", &[]);
        assert_eq!(
            overriding.visible, 2,
            "attention_first wins over an ordinary non-attention filter"
        );
        assert_eq!(all_ids(&overriding), vec!["w1", "b1"]);

        let no_attention = snapshot(vec![repo(
            "alpha",
            vec![run(&alpha, "r1", "Running", RunState::Running, "")],
        )]);
        let empty = board_lens(&no_attention, None, RunFilter::All, true, "", &[]);
        assert_eq!(empty.empty, Some(EmptyReason::NoAttention));
        assert_eq!(
            empty.empty.map(|reason| reason.message()),
            Some("Nothing needs you right now.".to_owned())
        );
    }
}
