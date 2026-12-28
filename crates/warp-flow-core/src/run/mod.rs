//! The engine loop: ready steps, attempts, repairs, questions and `run.md`.
//!
//! The loop is a scheduler. Each pass collects the enabled steps whose
//! dependencies are done, expands a `per_task` step across the ready tasks it
//! has not run for yet, and dispatches up to the workflow's `max_parallel` on
//! their own threads; every write to the issue folder stays on this thread,
//! which is what keeps `run.md` single-writer and `questions/` numbering
//! collision-free. Every report is applied before the next pass, and a step
//! that fails without its attempt budget left stops the run only after the
//! reports of the steps that finished beside it are recorded.
//!
//! Three rules shape a pass, and none of them is a tie-break. A disabled step
//! never runs, and its dependents wait for what it waited for instead
//! ([`Workflow::resolve`]); `run.md` records it once, as `skipped`. A question
//! stops only its own dependents: independent work keeps being dispatched while
//! its file is open, and the run reports `waiting` only once nothing else can
//! make progress. A merge step is a barrier — it waits for everything in flight
//! and starts nothing while it runs, because the merge queue refuses a checkout
//! with uncommitted work.
//!
//! A rework edge is the one loop the graph allows (ADR-0016). A step that
//! declares `rework_to` is judged by the artifact it produces, after it reports
//! `done`: `verdict: changes` sends the work back to the step it waits for,
//! `ready` — or no verdict at all — lets the run walk on, and anything else is
//! a failed attempt whose repair names the file. Every round is a `sent-back`
//! row in `run.md`, so the round number is the record's and a resumed run
//! continues the budget instead of starting it over.
//!
//! When the config names a repository, a `per_task` step runs in that task's
//! worktree and a `merge` step runs the merge queue. The merge step is the only
//! place the engine writes `**Status:** resolved`; a task is otherwise finished
//! only when its artifact says so, because the engine reads the folder at every
//! step boundary (ADR-0009).

// The split follows the loop's own seams. Every file is a move of one contiguous
// region of the old `run.rs`; this module keeps the doc, the module declarations
// and the re-exports `lib.rs` and the app already name. `Runner` stays one type:
// its `impl` is spread across the siblings, which Rust allows inside one crate.
// No thread changes hands — the scheduler thread is still the only writer of a
// run's record (AGENTS.md).

pub(crate) mod graph;
pub(crate) mod merge;
pub(crate) mod pr;
pub(crate) mod session;
pub(crate) mod state;
pub(crate) mod steps;

use crate::artifact::{Document, FrontMatter, Issue, Status, Task};
use crate::control::{Control, KeepGoing, Signal};
use crate::gate::{Gate, GateOutcome};
use crate::graph::{Edge, OnExhausted, Step, StepKind, Trigger, Workflow};
use crate::harness::{
    Harness, HarnessFactory, SessionRecord, SharedHarness, StepOutcome, StepRequest,
};
use crate::isolation::Policy;
use crate::merge::{MergeOutcome, MergeRequest};
use crate::worktree::{Repo, TaskWorktree};
use crate::{Error, Result, skill};

pub(crate) use graph::*;
pub(crate) use merge::*;
pub use session::*;
pub use state::*;
pub(crate) use steps::*;
