//! What a run may be asked to do, decided once.
//!
//! The run's head row, its ⋯ menu and its state cards all ask the same
//! question: given the record's state, the host's phase and an open question,
//! which verbs are honest right now? The answer used to be spread over a
//! render function, a menu helper and three `run.status == "…"` chains, so the
//! three surfaces could disagree — a finished run parked a disabled **Start**,
//! a blocked harness step offered **Retry gate**, and a run whose record said
//! `running` looked like this window was driving it.
//!
//! This module is the one answer. It has no gpui types and no render path, so
//! its tests are ordinary unit tests, and the surfaces only choose how to draw
//! a [`Plan`].

use crate::host::Phase;
use crate::store::{Run, RunState, StepState};
use warp_flow_core::graph::StepKind;

/// The run's one filled verb, when its state earns one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Primary {
    /// No record yet: write `run.md` and dispatch the first step.
    Start,
    /// Continue from the record: a paused run, a failed worker, an answered
    /// question, or a record this window is not driving.
    Resume,
    /// Re-enter the blocked step with a fresh attempt budget. `gate` is what
    /// the step is: a gate is the only kind whose word may be the button's.
    Retry { gate: bool },
}

impl Primary {
    /// The head button's word.
    pub fn word(self) -> &'static str {
        match self {
            Self::Start => "Start run",
            Self::Resume => "Resume",
            Self::Retry { gate: true } => "Retry gate",
            Self::Retry { gate: false } => "Retry step",
        }
    }

    /// The ⋯ menu row's word: a sentence about the action, not the button.
    pub fn menu_word(self) -> &'static str {
        match self {
            Self::Start => "Start the run",
            Self::Resume => "Continue the run",
            Self::Retry { gate: true } => "Retry the failed gate",
            Self::Retry { gate: false } => "Retry the failed step",
        }
    }

    /// The debug selector the button carries.
    pub fn id(self) -> &'static str {
        match self {
            Self::Start => "flow-run-start",
            Self::Resume => "flow-run-resume",
            Self::Retry { .. } => "flow-run-retry",
        }
    }

    /// The button's glyph.
    pub fn icon(self) -> &'static str {
        match self {
            Self::Start | Self::Resume => "icons/icon-play.svg",
            Self::Retry { .. } => "icons/icon-refresh.svg",
        }
    }

    /// Whether the action is the row's filled primary. Resume stays plain: the
    /// surface already says why the run stopped, and two filled buttons would
    /// compete beside Abandon.
    pub fn filled(self) -> bool {
        !matches!(self, Self::Resume)
    }
}

/// One secondary verb and whether it may be pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flag {
    pub enabled: bool,
    /// Why it is parked, in the tooltip, when it is.
    pub reason: Option<&'static str>,
}

impl Flag {
    fn live() -> Self {
        Self {
            enabled: true,
            reason: None,
        }
    }

    fn parked(reason: &'static str) -> Self {
        Self {
            enabled: false,
            reason: Some(reason),
        }
    }
}

/// The verbs a run's state offers, and why.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Plan {
    /// The one filled verb, or `None` for a run that is driving, waiting on a
    /// question (its card owns Answer) or finished.
    pub primary: Option<Primary>,
    /// The tooltip that explains the primary, when it needs one.
    pub primary_reason: Option<&'static str>,
    /// Another run is driving this run's repository right now, named in the
    /// reason the primary is disabled with. One run per repository at a time:
    /// the Start/Resume/Retry press would be refused by the host, so the plan
    /// says why before the click instead of offering a verb that cannot run.
    pub repo_busy: Option<String>,
    /// Pause, only while this window's worker is driving.
    pub pause: Option<Flag>,
    /// Abandon, when there is a record or a worker to stop.
    pub abandon: Option<Flag>,
    /// Whether this window's worker is driving: the one input that decides
    /// whether a spinner is honest.
    pub driving: bool,
}

impl Plan {
    /// Nothing is offered: a terminal run has no verb that would not lie.
    fn finished() -> Self {
        Self::default()
    }

    /// Whether the primary is offered but cannot be pressed because another
    /// run drives this repository. Surfaces disable the button with the
    /// reason instead of hiding the verb the run's state earns.
    pub fn primary_blocked(&self) -> bool {
        self.primary.is_some() && self.repo_busy.is_some()
    }
}

/// The run that holds a repository's run lock while this window wants to
/// start or continue another run there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepoBusy {
    /// Another run this window's host is driving, by issue id.
    Run(String),
    /// Another warp-flow process holds the repository's run lock. `run` is
    /// the record that names itself running there, when the scan has one.
    Process { owner: String, run: Option<String> },
}

impl RepoBusy {
    /// The sentence a disabled Start/Resume/Retry carries, naming the active
    /// run (or the process that drives this repository) before the click.
    pub fn reason(&self) -> String {
        match self {
            Self::Run(id) => {
                format!("Waiting for run `{id}` to finish; one run per repository at a time.")
            }
            Self::Process {
                owner,
                run: Some(id),
            } => format!(
                "Waiting for run `{id}` to stop; another warp-flow process is driving this \
                 repository ({owner})."
            ),
            Self::Process { owner, run: None } => format!(
                "Waiting for another warp-flow process to stop driving this repository \
                 ({owner}); one run per repository at a time."
            ),
        }
    }
}

/// The plan for `run`, reading the host's phase first because a driven run is
/// the host's to describe and its record second.
pub fn plan(run: &Run, phase: Option<Phase>) -> Plan {
    plan_with_busy(run, phase, None, None)
}

/// [`plan`] with the repository's live run-lock holder (`elsewhere`), when
/// another warp-flow process is driving a run in the same repository right
/// now, and with the other run currently driving this run's repository
/// (`repo_busy`), when there is one. A Start/Resume/Retry that would drive
/// this run is offered disabled with a reason naming that run; a held result
/// still has no primary and its Abandon waits for the repository to be free.
pub fn plan_with_busy(
    run: &Run,
    phase: Option<Phase>,
    elsewhere: Option<&str>,
    repo_busy: Option<&RepoBusy>,
) -> Plan {
    let driving = phase.is_some_and(Phase::is_driving);
    let starting = phase == Some(Phase::Starting);
    // The host's status is the engine's last word; the record is the folder's
    // own. Either can be terminal first, so the plan takes the stronger one.
    let terminal =
        run.status.is_terminal() || matches!(phase, Some(Phase::Done) | Some(Phase::Abandoned));
    if terminal {
        return Plan::finished();
    }

    let busy_reason = repo_busy.map(RepoBusy::reason);

    // A driven run has a record even when this frame's scan has not seen
    // `run.md` yet: the worker may have just written it. Either fact is enough
    // to stop it.
    let has_record = run.has_run || driving;
    let abandon = has_record.then(|| {
        if starting {
            Flag::parked("The engine is starting.")
        } else if repo_busy.is_some() {
            Flag::parked("Another run is driving this repository; wait for it to finish.")
        } else if elsewhere.is_some() {
            Flag::parked("Another warp-flow process is driving this run; wait for it to stop.")
        } else {
            Flag::live()
        }
    });

    if driving {
        let pause = match phase {
            Some(Phase::Pausing) => Flag::parked("The run is pausing at the next step boundary."),
            Some(Phase::Starting) => Flag::parked("The engine is starting."),
            _ => Flag::live(),
        };
        return Plan {
            primary: None,
            primary_reason: None,
            repo_busy: None,
            pause: Some(pause),
            abandon,
            driving: true,
        };
    }

    // A held result is its own state: the engine recorded `held_result: true`
    // and awaits a fresh Approve result, not a resume. The held card owns that
    // one verb; offering Resume would loop into the same refusal, and the
    // result gate is not done.
    if run.is_held() {
        return Plan {
            primary: None,
            primary_reason: None,
            repo_busy: busy_reason,
            pause: None,
            abandon,
            driving: false,
        };
    }

    // A paused run is the pause's to describe, even while a question is open:
    // the answer is recorded, not answered into motion, so Resume is the verb
    // that continues the run. The question card stays visible beside it.
    let paused = phase == Some(Phase::Paused) || run.status.is_paused();

    // A question card is the run's one primary: a head button would compete
    // with its Answer. Abandon is still the person's.
    if run.question.is_some() && !paused {
        return Plan {
            repo_busy: busy_reason,
            abandon,
            ..Plan::default()
        };
    }

    let blocked = phase == Some(Phase::Blocked) || run.status.is_blocked();
    if blocked {
        if let Some(step) = failed_step(run) {
            let gate = step.kind == Some(StepKind::Gate);
            return Plan {
                primary: Some(Primary::Retry { gate }),
                primary_reason: Some(if gate {
                    "Run the blocked gate again from its record."
                } else {
                    "Run the blocked step again from its record."
                }),
                repo_busy: busy_reason,
                abandon,
                ..Plan::default()
            };
        }
        // A blocked run with no failing step (a stop reason the record wrote)
        // is continued, not retried: there is no step to name.
        return Plan {
            primary: Some(Primary::Resume),
            primary_reason: Some("Continue the blocked run from its record."),
            repo_busy: busy_reason,
            abandon,
            ..Plan::default()
        };
    }

    if paused {
        return Plan {
            primary: Some(Primary::Resume),
            primary_reason: Some("Continue the paused run from its record."),
            repo_busy: busy_reason,
            abandon,
            ..Plan::default()
        };
    }

    if phase == Some(Phase::Failed) && has_record {
        return Plan {
            primary: Some(Primary::Resume),
            primary_reason: Some("The engine stopped; resume to try again."),
            repo_busy: busy_reason,
            abandon,
            ..Plan::default()
        };
    }

    if run.waiting_for_door {
        return Plan {
            primary: Some(Primary::Resume),
            primary_reason: Some(
                "The headless Warp Agent runtime is unavailable; Resume starts the registered \
                 `warp-agent-cli` on demand; if the runtime is stopped, run `warp-agent-cli \
                 start`, or update/reinstall Warp Agent if the companion is missing or old.",
            ),
            repo_busy: busy_reason,
            abandon,
            ..Plan::default()
        };
    }

    if phase == Some(Phase::Waiting) || run.status == RunState::Waiting {
        return Plan {
            primary: Some(Primary::Resume),
            primary_reason: Some("The question is answered; continue the run."),
            repo_busy: busy_reason,
            abandon,
            ..Plan::default()
        };
    }

    if run.status.is_running() {
        if elsewhere.is_some() || repo_busy.is_some() {
            // Another process holds the repository's run lock: nothing here
            // may resume or stop its live work, so Abandon stays visible but
            // parked with the reason instead of disappearing.
            return Plan {
                primary: None,
                primary_reason: None,
                repo_busy: busy_reason,
                abandon,
                driving: false,
                ..Plan::default()
            };
        }
        // The record says a worker is on it, but this window's host has no
        // worker and no other process holds the lock: resume is the takeover,
        // and the head must not spin.
        return Plan {
            primary: Some(Primary::Resume),
            primary_reason: Some("Not driven by this window; Resume takes it over."),
            repo_busy: busy_reason,
            abandon,
            ..Plan::default()
        };
    }

    Plan {
        primary: Some(Primary::Start),
        primary_reason: None,
        repo_busy: busy_reason,
        abandon,
        ..Plan::default()
    }
}

/// [`plan_with_busy`]'s secondary Abandon for the run head's visible button
/// row. A live question card already carries its own Abandon button, so the
/// head stays quiet there and never puts two Abandons on one screen.
pub fn head_abandon(run: &Run, plan: &Plan) -> Option<Flag> {
    if run.question.is_some() {
        return None;
    }
    plan.abandon
}

/// Whether Delete is offered, and whether it can be pressed right now:
/// only an `abandoned` record or a folder that has never started (`run.md`
/// absent) may be deleted. A still-moving host phase parks it with a reason
/// rather than hiding it.
pub fn delete_flag(run: &Run, phase: Option<Phase>) -> Option<Flag> {
    let deletable_state = run.status == RunState::Abandoned
        || (!run.has_run && !run.status.is_terminal() && run.status != RunState::Running);
    if !deletable_state {
        return None;
    }
    let moving = phase.is_some_and(|phase| {
        matches!(
            phase,
            Phase::Starting | Phase::Running | Phase::Pausing | Phase::Finishing
        )
    });
    if moving {
        Some(Flag::parked(
            "The run is still stopping; wait for it to settle.",
        ))
    } else {
        Some(Flag::live())
    }
}

/// The failing step a blocked run stopped on: a failed gate first, then any
/// failed step. The gate preference is what lets the button say **Retry gate**
/// without ever saying it about a harness step.
pub fn failed_step(run: &Run) -> Option<&crate::store::StepView> {
    run.steps
        .iter()
        .find(|step| step.state == StepState::Failed && step.kind == Some(StepKind::Gate))
        .or_else(|| {
            run.steps
                .iter()
                .find(|step| step.state == StepState::Failed)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Column, RunKey, StepView};

    fn run(state: RunState) -> Run {
        Run {
            key: RunKey {
                repo: std::path::PathBuf::from("/tmp/repo"),
                id: "demo".to_owned(),
            },
            dir: std::path::PathBuf::from("/tmp/repo/.scratch/demo"),
            has_run: true,
            title: "Demo".to_owned(),
            column: state.column(false),
            status: state,
            held_result: false,
            waiting_for_door: false,
            step: "analyze".to_owned(),
            workflow: "implement@1".to_owned(),
            attempts: 1,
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

    fn failed(kind: StepKind) -> StepView {
        StepView {
            id: "test".to_owned(),
            kind: Some(kind),
            detail: String::new(),
            per_task: false,
            state: StepState::Failed,
            note: None,
            lanes: Vec::new(),
        }
    }

    fn open_question() -> crate::store::Question {
        crate::store::Question {
            path: std::path::PathBuf::from("/tmp/repo/.scratch/demo/questions/01.md"),
            kind: "text".to_owned(),
            title: "Where?".to_owned(),
            body: String::new(),
            asked_by: "analyze".to_owned(),
            task: None,
            options: Vec::new(),
        }
    }

    #[test]
    fn an_external_driver_parks_abandon_instead_of_hiding_it() {
        let plan = plan_with_busy(
            &run(RunState::Running),
            None,
            Some("pid 4242 · warp-flow"),
            None,
        );
        let abandon = plan.abandon.expect("external driver keeps Abandon visible");
        assert!(!abandon.enabled, "external driver's Abandon is locked");
        assert!(
            abandon
                .reason
                .is_some_and(|reason| reason.contains("process")),
            "reason names the external process: {abandon:?}"
        );
    }

    #[test]
    fn head_abandon_follows_the_plan_but_leaves_the_question_card_alone() {
        let driving = plan(&run(RunState::Running), Some(Phase::Running));
        assert!(head_abandon(&run(RunState::Running), &driving).is_some());

        let mut asking = run(RunState::Waiting);
        asking.question = Some(open_question());
        let asking_plan = plan(&asking, Some(Phase::Waiting));
        assert!(
            head_abandon(&asking, &asking_plan).is_none(),
            "the question card already carries Abandon"
        );

        let done = run(RunState::Done);
        let done_plan = plan(&done, Some(Phase::Done));
        assert!(head_abandon(&done, &done_plan).is_none());
    }

    #[test]
    fn delete_is_offered_for_abandoned_and_unstarted_runs_only() {
        assert_eq!(
            delete_flag(&run(RunState::Abandoned), None),
            Some(Flag::live())
        );
        let moving = delete_flag(&run(RunState::Abandoned), Some(Phase::Running))
            .expect("abandoned record keeps Delete visible while host settles");
        assert!(!moving.enabled, "a still-moving host parks Delete");

        let mut unstarted = run(RunState::ReadyForAgent);
        unstarted.has_run = false;
        assert_eq!(delete_flag(&unstarted, None), Some(Flag::live()));
        let starting = delete_flag(&unstarted, Some(Phase::Starting))
            .expect("starting host parks Delete on an unstarted record");
        assert!(!starting.enabled);

        for state in [
            RunState::Done,
            RunState::Merged,
            RunState::Wontfix,
            RunState::Blocked,
            RunState::Running,
        ] {
            assert_eq!(
                delete_flag(&run(state), None),
                None,
                "{state} is not deletable"
            );
        }
    }

    #[test]
    fn a_finished_run_offers_nothing_not_a_disabled_start() {
        for state in [
            RunState::Done,
            RunState::Merged,
            RunState::Abandoned,
            RunState::Wontfix,
        ] {
            let plan = plan(&run(state), None);
            assert_eq!(plan.primary, None, "{state} must not offer Start");
            assert_eq!(plan.pause, None);
            assert_eq!(plan.abandon, None, "{state} has nothing to abandon");
        }
    }

    #[test]
    fn a_fresh_ready_run_starts_and_has_nothing_to_abandon() {
        let mut run = run(RunState::ReadyForAgent);
        run.has_run = false;
        let plan = plan(&run, None);
        assert_eq!(plan.primary, Some(Primary::Start));
        assert_eq!(plan.abandon, None);
    }

    #[test]
    fn a_driven_run_pauses_and_offers_no_primary() {
        let plan = plan(&run(RunState::Running), Some(Phase::Running));
        assert_eq!(plan.primary, None);
        assert!(plan.driving);
        assert_eq!(plan.pause, Some(Flag::live()));
        assert!(plan.abandon.is_some_and(|flag| flag.enabled));
    }

    #[test]
    fn a_starting_run_parks_pause_and_abandon() {
        let plan = plan(&run(RunState::Running), Some(Phase::Starting));
        assert_eq!(plan.primary, None);
        assert!(plan.pause.is_some_and(|flag| !flag.enabled));
        assert!(plan.abandon.is_some_and(|flag| !flag.enabled));
    }

    #[test]
    fn a_blocked_gate_retries_as_a_gate() {
        let mut run = run(RunState::Blocked);
        run.steps = vec![failed(StepKind::Gate)];
        let plan = plan(&run, None);
        assert_eq!(plan.primary, Some(Primary::Retry { gate: true }));
        assert_eq!(plan.primary.unwrap().word(), "Retry gate");
    }

    #[test]
    fn a_blocked_harness_step_says_retry_step_not_retry_gate() {
        let mut run = run(RunState::Blocked);
        run.steps = vec![failed(StepKind::Harness)];
        let plan = plan(&run, None);
        assert_eq!(plan.primary, Some(Primary::Retry { gate: false }));
        assert_eq!(plan.primary.unwrap().word(), "Retry step");
        assert_eq!(
            plan.primary.unwrap().menu_word(),
            "Retry the failed step",
            "the menu follows the same plan"
        );
    }

    #[test]
    fn a_blocked_run_with_no_failed_step_resumes() {
        let plan = plan(&run(RunState::Blocked), None);
        assert_eq!(plan.primary, Some(Primary::Resume));
    }

    #[test]
    fn a_paused_run_resumes() {
        let plan = plan(&run(RunState::Paused), None);
        assert_eq!(plan.primary, Some(Primary::Resume));
        assert!(!plan.driving);
    }

    #[test]
    fn a_question_owns_the_primary_and_abandon_stays() {
        let mut run = run(RunState::Waiting);
        run.question = Some(open_question());
        let plan = plan(&run, Some(Phase::Waiting));
        assert_eq!(plan.primary, None);
        assert!(plan.pause.is_none(), "a waiting run has no worker to pause");
        assert!(plan.abandon.is_some_and(|flag| flag.enabled));
    }

    #[test]
    fn a_door_wait_resumes_with_a_warp_agent_reason() {
        let mut run = run(RunState::Waiting);
        run.waiting_for_door = true;
        run.column = Column::Running;
        let plan = plan(&run, Some(Phase::Waiting));
        assert_eq!(plan.primary, Some(Primary::Resume));
        let reason = plan.primary_reason.expect("the reason is shown");
        assert!(
            reason.contains("headless Warp Agent runtime"),
            "the warning names the headless runtime, not a GUI: {reason}"
        );
        assert!(
            reason.contains("warp-agent-cli start"),
            "the warning names the headless CLI command: {reason}"
        );
        assert!(
            reason.contains("update") || reason.contains("reinstall"),
            "the warning names the companion repair path: {reason}"
        );
        assert!(
            reason.contains("Resume") && reason.contains("on demand"),
            "the warning keeps Flow's auto-start on Resume clear: {reason}"
        );
        assert!(
            !reason.contains("Warp Agent is not running"),
            "a run no longer waits for the Warp Agent GUI: {reason}"
        );
        assert!(
            !reason.contains("question"),
            "a door wait is not a person's answer: {reason}"
        );
    }

    /// A pause asked while the run waited on a question is visible in the plan:
    /// the answer is only recorded, so the head offers Resume (and Abandon)
    /// rather than leaving the pause hidden behind the question card.
    #[test]
    fn a_paused_question_offers_resume_and_abandon() {
        let mut run = run(RunState::Waiting);
        run.question = Some(open_question());
        for (state, phase) in [
            (RunState::Waiting, Some(Phase::Paused)),
            (RunState::Paused, Some(Phase::Paused)),
            (RunState::Paused, None),
        ] {
            run.status = state;
            let plan = plan(&run, phase);
            assert_eq!(
                plan.primary,
                Some(Primary::Resume),
                "{state}/{phase:?} with a question must offer Resume"
            );
            assert!(
                plan.abandon.is_some_and(|flag| flag.enabled),
                "{state}/{phase:?} must still offer Abandon"
            );
            assert!(
                !plan.driving,
                "{state}/{phase:?} is paused, not driven by this window"
            );
        }
    }

    #[test]
    fn a_record_that_says_running_is_a_takeover_not_a_spinner() {
        let plan = plan(&run(RunState::Running), None);
        assert_eq!(plan.primary, Some(Primary::Resume));
        assert!(!plan.driving);
        assert!(
            plan.pause.is_none(),
            "a run with no worker cannot be paused"
        );
    }

    #[test]
    fn a_failed_worker_resumes_from_its_record() {
        let plan = plan(&run(RunState::Running), Some(Phase::Failed));
        assert_eq!(plan.primary, Some(Primary::Resume));
    }

    #[test]
    fn a_waiting_phase_with_the_question_answered_resumes() {
        let plan = plan(&run(RunState::Running), Some(Phase::Waiting));
        assert_eq!(plan.primary, Some(Primary::Resume));
    }

    #[test]
    fn the_columns_and_the_plan_agree_about_terminal_states() {
        let mut run = run(RunState::Done);
        run.column = Column::Merged;
        assert!(plan(&run, Some(Phase::Done)).primary.is_none());
    }

    #[test]
    fn a_held_result_offers_no_resume_and_keeps_abandon() {
        let mut run = run(RunState::Blocked);
        run.held_result = true;
        for phase in [None, Some(Phase::Blocked)] {
            let plan = plan(&run, phase);
            assert_eq!(
                plan.primary, None,
                "a held result has no Resume or Retry verb: {phase:?}"
            );
            assert_eq!(
                plan.primary_reason, None,
                "there is no primary to explain: {phase:?}"
            );
            assert!(
                plan.abandon.is_some_and(|flag| flag.enabled),
                "Abandon remains eligible on a held result: {phase:?}"
            );
            assert!(!plan.driving, "a held result is not driven");
        }
    }

    #[test]
    fn a_held_result_with_an_open_question_keeps_the_question_primary() {
        let mut run = run(RunState::Blocked);
        run.held_result = true;
        run.question = Some(open_question());
        let plan = plan(&run, Some(Phase::Blocked));
        assert_eq!(plan.primary, None);
        assert!(plan.abandon.is_some_and(|flag| flag.enabled));
    }

    #[test]
    fn a_held_result_is_not_a_failed_step_to_retry() {
        let mut run = run(RunState::Blocked);
        run.held_result = true;
        run.steps = vec![failed(StepKind::Question)];
        let plan = plan(&run, None);
        assert_eq!(plan.primary, None, "a held result never offers Retry");
    }

    #[test]
    fn another_run_in_the_repository_disables_start_with_its_name() {
        let busy = RepoBusy::Run("run-a".to_owned());
        let plan = plan_with_busy(&run(RunState::ReadyForAgent), None, None, Some(&busy));
        assert_eq!(plan.primary, Some(Primary::Start));
        assert!(plan.primary_blocked());
        let reason = plan.repo_busy.expect("the busy reason is passed through");
        assert!(
            reason.contains("run-a"),
            "the reason names the active run: {reason}"
        );
        assert!(
            reason.contains("one run per repository"),
            "the reason states the limit: {reason}"
        );
        assert!(!reason.contains("Resume"), "the reason is about Start");
        assert!(plan.abandon.is_some_and(|flag| !flag.enabled));
    }

    #[test]
    fn a_busy_repository_disables_resume_and_retry_too() {
        let busy = RepoBusy::Run("run-b".to_owned());
        for (state, phase, expected) in [
            (RunState::Paused, Some(Phase::Paused), Primary::Resume),
            (RunState::Blocked, Some(Phase::Blocked), Primary::Resume),
            (
                RunState::Blocked,
                Some(Phase::Blocked),
                Primary::Retry { gate: false },
            ),
        ] {
            let mut run = run(state);
            if matches!(expected, Primary::Retry { .. }) {
                run.steps = vec![failed(StepKind::Harness)];
            }
            let plan = plan_with_busy(&run, phase, None, Some(&busy));
            assert_eq!(plan.primary, Some(expected), "{state}/{phase:?}");
            assert!(
                plan.primary_blocked(),
                "{state}/{phase:?} is offered disabled while the repo is busy"
            );
            assert!(
                plan.repo_busy
                    .as_deref()
                    .is_some_and(|r| r.contains("run-b"))
            );
        }
    }

    #[test]
    fn another_process_holding_the_run_lock_names_the_run_or_the_owner() {
        let named = RepoBusy::Process {
            owner: "pid 42 · warp-flow 0.1.0".to_owned(),
            run: Some("run-a".to_owned()),
        };
        let reason = named.reason();
        assert!(reason.contains("run-a"), "{reason}");
        assert!(reason.contains("another warp-flow process"), "{reason}");
        let unnamed = RepoBusy::Process {
            owner: "pid 42 · warp-flow 0.1.0".to_owned(),
            run: None,
        };
        let reason = unnamed.reason();
        assert!(reason.contains("pid 42"), "{reason}");
        assert!(reason.contains("one run per repository"), "{reason}");
    }

    #[test]
    fn a_running_record_while_another_run_drives_the_repo_offers_no_takeover() {
        let busy = RepoBusy::Run("run-a".to_owned());
        let plan = plan_with_busy(&run(RunState::Running), None, None, Some(&busy));
        assert_eq!(plan.primary, None, "no Resume over another run's lock");
        assert!(plan.abandon.is_some_and(|flag| !flag.enabled));
        assert!(plan.repo_busy.is_some());
        assert!(!plan.driving);
    }

    #[test]
    fn a_held_result_parks_abandon_while_another_run_drives_the_repo() {
        let mut run = run(RunState::Blocked);
        run.held_result = true;
        let busy = RepoBusy::Run("run-a".to_owned());
        let plan = plan_with_busy(&run, None, None, Some(&busy));
        assert_eq!(plan.primary, None);
        assert!(plan.abandon.is_some_and(|flag| !flag.enabled));
        assert!(
            plan.repo_busy
                .as_deref()
                .is_some_and(|r| r.contains("run-a")),
            "the held screen can name what the repository waits for"
        );
    }
}
