//! The run head's one timing summary: how long the run has taken, when it
//! started and where it stands now, and the phase composition beside it.
//!
//! The total is wall clock — `started:` in `run.md` to now, or to the
//! terminal record's last write. The phase bar sums the durations the step
//! evidence actually recorded, including a question's wait; it never invents
//! a span between unrelated promises. The rail's own per-step durations and
//! phase groups are untouched.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::store::{Run, StepEvidence};
use crate::ui::run::duration_ms_words;
use crate::ui::run::run_rail;

/// One phase's recorded work, in the order the rail draws its groups.
pub(crate) struct PhaseTime {
    pub(crate) name: String,
    pub(crate) ms: u64,
}

/// The run head's timing facts, derived from the scan and never persisted.
pub(crate) struct RunTiming {
    /// Whether the total is still moving (`Now`) rather than fixed (`Ended`).
    pub(crate) live: bool,
    pub(crate) total_ms: u64,
    pub(crate) phases: Vec<PhaseTime>,
    pub(crate) started_clock: String,
    pub(crate) ended_clock: String,
}

impl RunTiming {
    /// The header's timing facts, or `None` when the record carries no
    /// readable `started:` (an older or unstarted run keeps its old head).
    pub(crate) fn read(run: &Run, now: SystemTime) -> Option<Self> {
        let started = run.started?;
        let live = !run.status.is_terminal();
        let ended_at = if live {
            now
        } else {
            run.updated.unwrap_or(now)
        };
        let elapsed = ended_at.duration_since(started).unwrap_or_default();
        Some(Self {
            live,
            total_ms: u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
            phases: phase_times(run),
            started_clock: local_clock(started),
            ended_clock: local_clock(ended_at),
        })
    }

    pub(crate) fn total_words(&self) -> String {
        duration_ms_words(self.total_ms)
    }

    /// `Started 02:24:51 · Now 02:44:40` while the run is moving, and
    /// `Started 02:24:51 · Ended 02:44:40` once the record is terminal.
    pub(crate) fn span_words(&self) -> String {
        let end = if self.live { "Now" } else { "Ended" };
        format!(
            "Started {} · {end} {}",
            self.started_clock, self.ended_clock
        )
    }

    pub(crate) fn aria_label(&self) -> String {
        let phases = self
            .phases
            .iter()
            .map(|phase| format!("{} {}", phase.name, duration_ms_words(phase.ms)))
            .collect::<Vec<_>>()
            .join(", ");
        if phases.is_empty() {
            format!("Run total {}; {}", self.total_words(), self.span_words())
        } else {
            format!(
                "Run total {}; {}; phases {}",
                self.total_words(),
                self.span_words(),
                phases
            )
        }
    }
}

/// The phase groups the rail already derives, each carrying the durations
/// every recorded attempt in that group reported. A question's wait is part
/// of the run's elapsed time, so it is part of its phase too.
fn phase_times(run: &Run) -> Vec<PhaseTime> {
    let mut phases = Vec::new();
    for group in run_rail::groups(run) {
        let ms = phase_ms(&run.evidence, &group.step_ids);
        if ms > 0 {
            phases.push(PhaseTime {
                name: group.name,
                ms,
            });
        }
    }
    phases
}

fn phase_ms(evidence: &[StepEvidence], step_ids: &[String]) -> u64 {
    evidence
        .iter()
        .filter(|evidence| step_ids.iter().any(|id| id == &evidence.step))
        .map(|evidence| {
            evidence
                .duration_ms
                .saturating_add(evidence.waited_ms.unwrap_or(0))
        })
        .fold(0, u64::saturating_add)
}

/// A UTC instant in the desktop's local time, `HH:MM:SS`.
///
/// `run.md` stores UTC; the clock a person reads in the run head is local, the
/// same time their desktop shows. A platform that cannot name its zone keeps
/// the UTC reading rather than hiding the clock.
pub(crate) fn local_clock(at: SystemTime) -> String {
    let seconds = at
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as libc::time_t)
        .unwrap_or(0);
    let mut local = std::mem::MaybeUninit::<libc::tm>::uninit();
    // SAFETY: `localtime_r` writes into the caller's `tm` and only reads
    // `seconds`; the pointer stays valid for the call.
    let filled = unsafe { libc::localtime_r(&seconds, local.as_mut_ptr()) };
    if filled.is_null() {
        let utc = utc_clock(seconds);
        let (_, rest) = utc.split_once('T').unwrap_or(("", ""));
        return rest.trim_end_matches('Z').to_owned();
    }
    // SAFETY: a non-null return means `localtime_r` filled the struct.
    let local = unsafe { local.assume_init() };
    format!(
        "{:02}:{:02}:{:02}",
        local.tm_hour, local.tm_min, local.tm_sec
    )
}

/// A UTC fallback for [`local_clock`] when the platform has no local zone.
fn utc_clock(seconds: libc::time_t) -> String {
    #[allow(
        clippy::useless_conversion,
        reason = "libc::time_t is not i64 on every target"
    )]
    let seconds = i64::try_from(seconds).unwrap_or(0);
    let days = seconds.div_euclid(86_400);
    let of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        of_day / 3_600,
        (of_day % 3_600) / 60,
        of_day % 60
    )
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + i64::from(m <= 2), m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_started_stamp_is_an_instant_and_a_bad_one_is_none() {
        assert_eq!(
            crate::store::parse_stamp("2026-12-24T23:24:51Z"),
            Some(UNIX_EPOCH + Duration::from_secs(1_798_154_691))
        );
        assert_eq!(crate::store::parse_stamp("2026-12-24 23:24:51"), None);
        assert_eq!(crate::store::parse_stamp("2026-13-24T23:24:51Z"), None);
    }

    #[test]
    fn local_clock_names_the_same_utc_instant() {
        let at = UNIX_EPOCH + Duration::from_secs(1_798_154_691);
        let clock = local_clock(at);
        assert!(
            clock.len() == 8 && clock.as_bytes()[2] == b':' && clock.as_bytes()[5] == b':',
            "HH:MM:SS, got {clock:?}"
        );
        let utc = utc_clock(1_798_154_691);
        assert!(utc.ends_with("T23:24:51Z"), "UTC fallback was {utc}");
    }

    #[test]
    fn a_phase_sums_every_task_and_includes_a_questions_wait() {
        let evidence = vec![
            StepEvidence {
                step: "code".to_owned(),
                task: Some(1),
                duration_ms: 155_000,
                ..StepEvidence::default()
            },
            StepEvidence {
                step: "code".to_owned(),
                task: Some(2),
                duration_ms: 226_000,
                ..StepEvidence::default()
            },
            StepEvidence {
                step: "approve-plan".to_owned(),
                duration_ms: 0,
                waited_ms: Some(29_000),
                ..StepEvidence::default()
            },
            StepEvidence {
                step: "review".to_owned(),
                task: Some(1),
                duration_ms: 504_000,
                ..StepEvidence::default()
            },
        ];
        assert_eq!(phase_ms(&evidence, &["code".to_owned()]), 381_000);
        assert_eq!(phase_ms(&evidence, &["approve-plan".to_owned()]), 29_000);
        assert_eq!(phase_ms(&evidence, &["review".to_owned()]), 504_000);
    }
}
