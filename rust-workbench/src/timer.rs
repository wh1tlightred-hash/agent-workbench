//! Pure planning for bounded, user-approved local follow-up schedules.
//!
//! Time is **UTC Unix seconds**, with fixed elapsed-second intervals. There
//! is no local-time/calendar/DST conversion, real timer, thread, provider
//! call, command execution, notification, or external side effect here.
//! A "planned occurrence" is only a proposal for a local follow-up.
//!
//! Callers must provide current approval, project status, and quota from
//! trusted host state, not from model output or this serialized schedule.
//! The host must durably and atomically save both the updated schedule and
//! the proposed occurrence (unique key) before any future dispatch. One
//! serialized schedule per stable ID must be updated under a transaction
//! or compare-and-swap; independent stale copies cannot safely dispatch.

use serde::{Deserialize, Serialize};
use std::fmt;

pub const MAX_RUNS: u32 = 10_000;
pub const MAX_ID_BYTES: usize = 128;
pub const MAX_TASK_BYTES: usize = 4_096;

/// Immutable configuration for one schedule identity. A change to its
/// timing/task/identity requires a new unique ID and fresh host approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleSpec {
    pub project_id: String,
    pub schedule_id: String,
    /// Human-readable local follow-up description, never an executable command.
    pub task: String,
    pub start_utc: u64,
    /// Inclusive stop timestamp; no planning is allowed after this instant.
    pub end_utc: u64,
    pub interval_secs: u64,
    /// Inclusive grace for the newest elapsed window. Must be less than
    /// interval_secs. Older missed windows are always coalesced, never replayed.
    pub max_lateness_secs: u64,
    /// Maximum number of planned occurrences, not successful executions.
    pub max_runs: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Lifecycle {
    Active,
    Paused,
    Disabled,
    Archived,
}

/// Only trusted host code should construct this from current authorization.
/// Deliberately not serializable: saved schedule state is never approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PollAuthority {
    pub user_approved: bool,
    pub project_active: bool,
    /// Remaining host quota, checked at every poll. No reservation is made
    /// here; the host must reserve it in the same transaction as the result.
    pub quota_remaining: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OccurrenceKey {
    pub project_id: String,
    pub schedule_id: String,
    pub ordinal: u64,
    pub scheduled_utc: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Occurrence {
    pub key: OccurrenceKey,
    pub task: String,
    pub planned_at_utc: u64,
    /// Count of older newly considered windows skipped by coalescing.
    pub skipped_windows: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoRunReason {
    NotStarted,
    AlreadyConsidered,
    TooLate,
    Paused,
    Disabled,
    Archived,
    ProjectInactive,
    ApprovalMissing,
    QuotaExhausted,
    MaxRunsReached,
    Ended,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PollDecision {
    Planned(Occurrence),
    NoRun {
        reason: NoRunReason,
        /// Newly consumed windows that will not be retried automatically.
        skipped_windows: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleError {
    InvalidSpec(&'static str),
    InvalidState(&'static str),
    InvalidTransition { from: Lifecycle, to: Lifecycle },
}

impl fmt::Display for ScheduleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSpec(reason) => write!(f, "invalid schedule spec: {reason}"),
            Self::InvalidState(reason) => write!(f, "invalid schedule state: {reason}"),
            Self::InvalidTransition { from, to } => {
                write!(f, "invalid schedule transition: {from:?} to {to:?}")
            }
        }
    }
}

impl std::error::Error for ScheduleError {}

/// Persistable planning state. Its high-water cursor records each considered
/// window, even when approval, quota, or pause prevented a proposal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    spec: ScheduleSpec,
    lifecycle: Lifecycle,
    // A genuine null is the initial cursor; an omitted field is corrupt state.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    last_considered: Option<u64>,
    planned_runs: u32,
}

impl ScheduleSpec {
    pub fn validate(&self) -> Result<(), ScheduleError> {
        let valid_id = |s: &str| {
            !s.is_empty()
                && s.len() <= MAX_ID_BYTES
                && s == s.trim()
                && !s.chars().any(char::is_control)
        };
        if !valid_id(&self.project_id) || !valid_id(&self.schedule_id) {
            return Err(ScheduleError::InvalidSpec("invalid project or schedule ID"));
        }
        if self.task.trim().is_empty()
            || self.task.len() > MAX_TASK_BYTES
            || self.task.contains('\0')
        {
            return Err(ScheduleError::InvalidSpec(
                "invalid local follow-up description",
            ));
        }
        if self.interval_secs == 0 {
            return Err(ScheduleError::InvalidSpec("interval must be positive"));
        }
        if self.end_utc < self.start_utc {
            return Err(ScheduleError::InvalidSpec("stop precedes start"));
        }
        if self.max_lateness_secs >= self.interval_secs {
            return Err(ScheduleError::InvalidSpec(
                "lateness must be shorter than interval",
            ));
        }
        if self.max_runs == 0 || self.max_runs > MAX_RUNS {
            return Err(ScheduleError::InvalidSpec("max runs outside bounds"));
        }
        self.window_count()?;
        Ok(())
    }

    fn window_count(&self) -> Result<u64, ScheduleError> {
        let span = self
            .end_utc
            .checked_sub(self.start_utc)
            .ok_or(ScheduleError::InvalidSpec("stop precedes start"))?;
        span.checked_div(self.interval_secs)
            .and_then(|n| n.checked_add(1))
            .ok_or(ScheduleError::InvalidSpec(
                "window count overflow or zero interval",
            ))
    }
}

/// Internal snapshot of a single newly considered window and the total
/// number of windows consumed in arriving there.
#[derive(Debug, Clone, Copy)]
struct DueWindow {
    ordinal: u64,
    scheduled_utc: u64,
    newly_considered: u64,
}

impl Schedule {
    pub fn new(spec: ScheduleSpec) -> Result<Self, ScheduleError> {
        spec.validate()?;
        Ok(Self {
            spec,
            lifecycle: Lifecycle::Active,
            last_considered: None,
            planned_runs: 0,
        })
    }

    pub fn spec(&self) -> &ScheduleSpec {
        &self.spec
    }

    pub fn lifecycle(&self) -> Lifecycle {
        self.lifecycle
    }

    pub fn planned_runs(&self) -> u32 {
        self.planned_runs
    }

    pub fn last_considered(&self) -> Option<u64> {
        self.last_considered
    }

    /// Check persisted state on every operation, including after serde decode.
    /// Storage is still a trusted integrity boundary; validation is not a
    /// signature or authorization mechanism.
    pub fn validate(&self) -> Result<(), ScheduleError> {
        self.spec.validate()?;
        let windows = self.spec.window_count()?;
        if self.last_considered.is_some_and(|cursor| cursor >= windows) {
            return Err(ScheduleError::InvalidState(
                "cursor outside schedule windows",
            ));
        }
        let considered = self.last_considered.map_or(0, |cursor| cursor + 1);
        if self.planned_runs > self.spec.max_runs || u64::from(self.planned_runs) > considered {
            return Err(ScheduleError::InvalidState("invalid planned run count"));
        }
        Ok(())
    }

    fn due_window(&self, now_utc: u64) -> Result<Option<DueWindow>, ScheduleError> {
        if now_utc < self.spec.start_utc {
            return Ok(None);
        }
        // Once the stop time has passed, consume only up to the last real
        // window. This also avoids arithmetic overflow and clock-rollback replay.
        let bounded_now = now_utc.min(self.spec.end_utc);
        let ordinal = (bounded_now - self.spec.start_utc) / self.spec.interval_secs;
        let newly_considered = match self.last_considered {
            Some(previous) if ordinal <= previous => return Ok(None),
            Some(previous) => ordinal - previous,
            None => ordinal
                .checked_add(1)
                .ok_or(ScheduleError::InvalidState("considered count overflow"))?,
        };
        let scheduled_utc = ordinal
            .checked_mul(self.spec.interval_secs)
            .and_then(|offset| self.spec.start_utc.checked_add(offset))
            .ok_or(ScheduleError::InvalidState("occurrence timestamp overflow"))?;
        Ok(Some(DueWindow {
            ordinal,
            scheduled_utc,
            newly_considered,
        }))
    }

    fn consume(&mut self, due: Option<DueWindow>) -> u64 {
        if let Some(window) = due {
            self.last_considered = Some(window.ordinal);
            window.newly_considered
        } else {
            0
        }
    }

    /// Dry run: exactly the decision poll would make with the supplied
    /// authority. Neither cursor nor planned count changes. A preview (even
    /// one with hypothetical approval in trusted UI code) is never a dispatch.
    pub fn preview(
        &self,
        now_utc: u64,
        authority: PollAuthority,
    ) -> Result<PollDecision, ScheduleError> {
        self.clone().poll(now_utc, authority)
    }

    /// Consider only the newest eligible elapsed window. Every newly
    /// considered window advances the persisted high-water mark: pause,
    /// revoked approval, project inactivity, quota exhaustion and expiry
    /// consume missed windows without later replay. The newest window can
    /// produce at most one proposal, provided its age is within the grace.
    pub fn poll(
        &mut self,
        now_utc: u64,
        authority: PollAuthority,
    ) -> Result<PollDecision, ScheduleError> {
        self.validate()?;
        let due = self.due_window(now_utc)?;
        let blocked = match self.lifecycle {
            Lifecycle::Disabled => Some(NoRunReason::Disabled),
            Lifecycle::Archived => Some(NoRunReason::Archived),
            Lifecycle::Paused => Some(NoRunReason::Paused),
            Lifecycle::Active if !authority.project_active => Some(NoRunReason::ProjectInactive),
            Lifecycle::Active if now_utc > self.spec.end_utc => Some(NoRunReason::Ended),
            Lifecycle::Active if self.planned_runs >= self.spec.max_runs => {
                Some(NoRunReason::MaxRunsReached)
            }
            Lifecycle::Active if !authority.user_approved => Some(NoRunReason::ApprovalMissing),
            Lifecycle::Active if authority.quota_remaining == 0 => {
                Some(NoRunReason::QuotaExhausted)
            }
            Lifecycle::Active if now_utc < self.spec.start_utc => Some(NoRunReason::NotStarted),
            Lifecycle::Active => None,
        };
        if let Some(reason) = blocked {
            return Ok(PollDecision::NoRun {
                reason,
                skipped_windows: self.consume(due),
            });
        }
        let Some(window) = due else {
            return Ok(PollDecision::NoRun {
                reason: NoRunReason::AlreadyConsidered,
                skipped_windows: 0,
            });
        };
        if now_utc - window.scheduled_utc > self.spec.max_lateness_secs {
            return Ok(PollDecision::NoRun {
                reason: NoRunReason::TooLate,
                skipped_windows: self.consume(Some(window)),
            });
        }
        let occurrence = Occurrence {
            key: OccurrenceKey {
                project_id: self.spec.project_id.clone(),
                schedule_id: self.spec.schedule_id.clone(),
                ordinal: window.ordinal,
                scheduled_utc: window.scheduled_utc,
            },
            task: self.spec.task.clone(),
            planned_at_utc: now_utc,
            skipped_windows: window.newly_considered - 1,
        };
        self.consume(Some(window));
        // Validated state and max_runs gate make this addition bounded.
        self.planned_runs += 1;
        Ok(PollDecision::Planned(occurrence))
    }

    /// Pause consumes the current due window, without creating a proposal.
    /// Paused schedules do not accumulate a backlog for resume.
    pub fn pause(&mut self, now_utc: u64) -> Result<(), ScheduleError> {
        self.transition_timed(Lifecycle::Active, Lifecycle::Paused, now_utc)
    }

    /// Resume consumes all elapsed paused windows, including the current
    /// window. The first new proposal, if authorized, is at a future window.
    pub fn resume(&mut self, now_utc: u64) -> Result<(), ScheduleError> {
        self.transition_timed(Lifecycle::Paused, Lifecycle::Active, now_utc)
    }

    fn transition_timed(
        &mut self,
        from: Lifecycle,
        to: Lifecycle,
        now_utc: u64,
    ) -> Result<(), ScheduleError> {
        self.validate()?;
        if self.lifecycle != from {
            return Err(ScheduleError::InvalidTransition {
                from: self.lifecycle,
                to,
            });
        }
        let due = self.due_window(now_utc)?;
        self.consume(due);
        self.lifecycle = to;
        Ok(())
    }

    /// Disable is terminal for this identity; create a fresh identity with
    /// fresh approval to set a new schedule. Repeated disable is idempotent.
    pub fn disable(&mut self) -> Result<(), ScheduleError> {
        self.validate()?;
        if self.lifecycle == Lifecycle::Archived {
            return Err(ScheduleError::InvalidTransition {
                from: self.lifecycle,
                to: Lifecycle::Disabled,
            });
        }
        self.lifecycle = Lifecycle::Disabled;
        Ok(())
    }

    /// Archive is terminal and idempotent. Hosts should archive schedules
    /// with archived projects and also check current project status on poll.
    pub fn archive(&mut self) -> Result<(), ScheduleError> {
        self.validate()?;
        self.lifecycle = Lifecycle::Archived;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approved() -> PollAuthority {
        PollAuthority {
            user_approved: true,
            project_active: true,
            quota_remaining: 1,
        }
    }

    fn spec() -> ScheduleSpec {
        ScheduleSpec {
            project_id: "项目 A".into(),
            schedule_id: "followup-1".into(),
            task: "Review pending milestones".into(),
            start_utc: 100,
            end_utc: 140,
            interval_secs: 10,
            max_lateness_secs: 3,
            max_runs: 5,
        }
    }

    fn schedule() -> Schedule {
        Schedule::new(spec()).unwrap()
    }

    fn expect_skip(decision: PollDecision, reason: NoRunReason, skipped: u64) {
        assert_eq!(
            decision,
            PollDecision::NoRun {
                reason,
                skipped_windows: skipped
            }
        );
    }

    fn occurrence(decision: PollDecision) -> Occurrence {
        match decision {
            PollDecision::Planned(occurrence) => occurrence,
            other => panic!("expected planned occurrence, got {other:?}"),
        }
    }

    #[test]
    fn utc_start_end_inclusive_and_no_late_replay() {
        let mut schedule = schedule();
        expect_skip(
            schedule.poll(99, approved()).unwrap(),
            NoRunReason::NotStarted,
            0,
        );
        assert_eq!(
            occurrence(schedule.poll(100, approved()).unwrap())
                .key
                .scheduled_utc,
            100
        );
        let last = occurrence(schedule.poll(140, approved()).unwrap());
        assert_eq!(last.key.ordinal, 4);
        assert_eq!(last.skipped_windows, 3);
        expect_skip(
            schedule.poll(141, approved()).unwrap(),
            NoRunReason::Ended,
            0,
        );
        expect_skip(
            schedule.poll(130, approved()).unwrap(),
            NoRunReason::AlreadyConsidered,
            0,
        );
    }

    #[test]
    fn elapsed_windows_coalesce_in_constant_space() {
        let mut schedule = Schedule::new(ScheduleSpec {
            start_utc: 0,
            end_utc: 1_000_000_000,
            interval_secs: 1,
            max_lateness_secs: 0,
            ..spec()
        })
        .unwrap();
        let latest = occurrence(schedule.poll(999_999_999, approved()).unwrap());
        assert_eq!(latest.key.ordinal, 999_999_999);
        assert_eq!(latest.skipped_windows, 999_999_999);
        assert_eq!(schedule.planned_runs(), 1);
        expect_skip(
            schedule.poll(999_999_999, approved()).unwrap(),
            NoRunReason::AlreadyConsidered,
            0,
        );
    }

    #[test]
    fn grace_boundary_and_expired_window() {
        let mut schedule = schedule();
        let run = occurrence(schedule.poll(103, approved()).unwrap());
        assert_eq!(run.planned_at_utc, 103);
        assert_eq!(run.key.scheduled_utc, 100);
        expect_skip(
            schedule.poll(114, approved()).unwrap(),
            NoRunReason::TooLate,
            1,
        );
        // Clock rollback cannot revive an expired/considered window.
        expect_skip(
            schedule.poll(113, approved()).unwrap(),
            NoRunReason::AlreadyConsidered,
            0,
        );
        assert_eq!(
            occurrence(schedule.poll(120, approved()).unwrap())
                .key
                .ordinal,
            2
        );
    }

    #[test]
    fn missed_final_window_is_not_dispatched_after_end() {
        let mut schedule = schedule();
        expect_skip(
            schedule.poll(141, approved()).unwrap(),
            NoRunReason::Ended,
            5,
        );
        assert_eq!(schedule.last_considered(), Some(4));
        assert_eq!(schedule.planned_runs(), 0);
        expect_skip(
            schedule.poll(140, approved()).unwrap(),
            NoRunReason::AlreadyConsidered,
            0,
        );
    }

    #[test]
    fn preview_is_repeatable_and_not_a_reservation() {
        let mut schedule = schedule();
        let snapshot = schedule.clone();
        let preview = schedule.preview(120, approved()).unwrap();
        assert_eq!(preview, schedule.preview(120, approved()).unwrap());
        assert_eq!(schedule, snapshot);
        assert_eq!(preview, schedule.poll(120, approved()).unwrap());
        assert_eq!(schedule.planned_runs(), 1);
        expect_skip(
            schedule.poll(120, approved()).unwrap(),
            NoRunReason::AlreadyConsidered,
            0,
        );
    }

    #[test]
    fn restart_preserves_cursor_and_occurrence_identity() {
        let mut first = schedule();
        let proposed = occurrence(first.poll(100, approved()).unwrap());
        let state = serde_json::to_string(&first).unwrap();
        let mut restarted: Schedule = serde_json::from_str(&state).unwrap();
        assert_eq!(first, restarted);
        expect_skip(
            restarted.poll(101, approved()).unwrap(),
            NoRunReason::AlreadyConsidered,
            0,
        );
        let next = occurrence(restarted.poll(110, approved()).unwrap());
        assert_ne!(proposed.key, next.key);
        assert_eq!(next.key.project_id, proposed.key.project_id);
        assert_eq!(next.key.schedule_id, proposed.key.schedule_id);
        assert_eq!(next.key.ordinal, 1);
    }

    #[test]
    fn restart_requires_cursor_key_and_accepts_an_explicit_initial_null() {
        let initial = serde_json::to_value(schedule()).unwrap();
        assert_eq!(
            initial.get("last_considered"),
            Some(&serde_json::Value::Null)
        );
        let mut restored: Schedule = serde_json::from_value(initial).unwrap();
        assert_eq!(restored, schedule());
        let blocked = PollAuthority {
            user_approved: false,
            ..approved()
        };
        expect_skip(
            restored.poll(100, blocked).unwrap(),
            NoRunReason::ApprovalMissing,
            1,
        );
        let mut state = serde_json::to_value(restored).unwrap();
        assert_eq!(state["planned_runs"], 0);
        let mut intact: Schedule = serde_json::from_value(state.clone()).unwrap();
        expect_skip(
            intact.poll(100, approved()).unwrap(),
            NoRunReason::AlreadyConsidered,
            0,
        );
        assert_eq!(
            state.as_object_mut().unwrap().remove("last_considered"),
            Some(serde_json::json!(0))
        );
        assert!(
            serde_json::from_value::<Schedule>(state)
                .unwrap_err()
                .to_string()
                .contains("last_considered")
        );
    }

    #[test]
    fn project_and_schedule_id_are_distinct_namespaces() {
        let mut a = schedule();
        let mut b = Schedule::new(ScheduleSpec {
            project_id: "项目 B".into(),
            ..spec()
        })
        .unwrap();
        let mut c = Schedule::new(ScheduleSpec {
            schedule_id: "followup-2".into(),
            ..spec()
        })
        .unwrap();
        let a = occurrence(a.poll(100, approved()).unwrap()).key;
        let b = occurrence(b.poll(100, approved()).unwrap()).key;
        let c = occurrence(c.poll(100, approved()).unwrap()).key;
        assert_ne!(a, b);
        assert_ne!(a, c);
        assert_ne!(b, c);
    }

    #[test]
    fn current_authority_blocks_even_when_schedule_is_active() {
        let mut schedule = schedule();
        expect_skip(
            schedule
                .poll(
                    100,
                    PollAuthority {
                        user_approved: false,
                        ..approved()
                    },
                )
                .unwrap(),
            NoRunReason::ApprovalMissing,
            1,
        );
        expect_skip(
            schedule.poll(101, approved()).unwrap(),
            NoRunReason::AlreadyConsidered,
            0,
        );
        expect_skip(
            schedule
                .poll(
                    110,
                    PollAuthority {
                        project_active: false,
                        ..approved()
                    },
                )
                .unwrap(),
            NoRunReason::ProjectInactive,
            1,
        );
        expect_skip(
            schedule
                .poll(
                    120,
                    PollAuthority {
                        quota_remaining: 0,
                        ..approved()
                    },
                )
                .unwrap(),
            NoRunReason::QuotaExhausted,
            1,
        );
        let run = occurrence(schedule.poll(130, approved()).unwrap());
        assert_eq!(run.key.ordinal, 3);
        assert_eq!(schedule.planned_runs(), 1);
    }

    #[test]
    fn pause_and_resume_drop_backlog_including_current_window() {
        let mut schedule = schedule();
        schedule.pause(100).unwrap();
        expect_skip(
            schedule.poll(110, approved()).unwrap(),
            NoRunReason::Paused,
            1,
        );
        schedule.resume(123).unwrap();
        assert_eq!(schedule.last_considered(), Some(2));
        expect_skip(
            schedule.poll(123, approved()).unwrap(),
            NoRunReason::AlreadyConsidered,
            0,
        );
        assert_eq!(
            occurrence(schedule.poll(130, approved()).unwrap())
                .key
                .ordinal,
            3
        );
    }

    #[test]
    fn resume_without_poll_drops_paused_windows_and_handles_clock_rollback() {
        let mut schedule = schedule();
        schedule.pause(110).unwrap();
        schedule.resume(130).unwrap();
        assert_eq!(schedule.last_considered(), Some(3));
        expect_skip(
            schedule.poll(120, approved()).unwrap(),
            NoRunReason::AlreadyConsidered,
            0,
        );
        assert_eq!(
            occurrence(schedule.poll(140, approved()).unwrap())
                .key
                .ordinal,
            4
        );
    }

    #[test]
    fn disabling_and_archiving_are_terminal_and_idempotent() {
        let mut schedule = schedule();
        schedule.disable().unwrap();
        schedule.disable().unwrap();
        expect_skip(
            schedule.poll(100, approved()).unwrap(),
            NoRunReason::Disabled,
            1,
        );
        assert!(schedule.resume(101).is_err());
        assert!(schedule.pause(101).is_err());
        schedule.archive().unwrap();
        schedule.archive().unwrap();
        expect_skip(
            schedule.poll(110, approved()).unwrap(),
            NoRunReason::Archived,
            1,
        );
        assert!(schedule.disable().is_err());
        assert!(schedule.resume(111).is_err());
    }

    #[test]
    fn planned_count_budget_caps_future_occurrences() {
        let mut schedule = Schedule::new(ScheduleSpec {
            max_runs: 1,
            ..spec()
        })
        .unwrap();
        occurrence(schedule.poll(100, approved()).unwrap());
        expect_skip(
            schedule.poll(110, approved()).unwrap(),
            NoRunReason::MaxRunsReached,
            1,
        );
        assert_eq!(schedule.planned_runs(), 1);
    }

    #[test]
    fn rejects_invalid_specs() {
        for invalid in [
            ScheduleSpec {
                interval_secs: 0,
                ..spec()
            },
            ScheduleSpec {
                end_utc: 99,
                ..spec()
            },
            ScheduleSpec {
                max_lateness_secs: 10,
                ..spec()
            },
            ScheduleSpec {
                max_runs: 0,
                ..spec()
            },
            ScheduleSpec {
                max_runs: MAX_RUNS + 1,
                ..spec()
            },
            ScheduleSpec {
                project_id: " ".into(),
                ..spec()
            },
            ScheduleSpec {
                schedule_id: "bad\n".into(),
                ..spec()
            },
            ScheduleSpec {
                task: "\0".into(),
                ..spec()
            },
            ScheduleSpec {
                task: "x".repeat(MAX_TASK_BYTES + 1),
                ..spec()
            },
        ] {
            assert!(Schedule::new(invalid).is_err());
        }
    }

    #[test]
    fn overflow_is_rejected_and_valid_u64_boundary_works() {
        assert!(
            Schedule::new(ScheduleSpec {
                start_utc: 0,
                end_utc: u64::MAX,
                interval_secs: 1,
                max_lateness_secs: 0,
                ..spec()
            })
            .is_err()
        );
        let mut schedule = Schedule::new(ScheduleSpec {
            start_utc: u64::MAX - 10,
            end_utc: u64::MAX,
            ..spec()
        })
        .unwrap();
        let run = occurrence(schedule.poll(u64::MAX, approved()).unwrap());
        assert_eq!(run.key.scheduled_utc, u64::MAX);
        assert_eq!(run.key.ordinal, 1);
        expect_skip(
            schedule.poll(u64::MAX, approved()).unwrap(),
            NoRunReason::AlreadyConsidered,
            0,
        );
    }

    #[test]
    fn corrupted_deserialized_state_is_not_executed_or_mutated() {
        let mut value = serde_json::to_value(schedule()).unwrap();
        value["last_considered"] = serde_json::json!(500);
        let mut bad: Schedule = serde_json::from_value(value).unwrap();
        let original = bad.clone();
        assert!(bad.poll(100, approved()).is_err());
        assert_eq!(bad, original);
        let mut value = serde_json::to_value(schedule()).unwrap();
        value["planned_runs"] = serde_json::json!(1);
        let mut bad: Schedule = serde_json::from_value(value).unwrap();
        assert!(bad.poll(100, approved()).is_err());
    }

    #[test]
    fn local_approval_is_not_in_serialized_state() {
        let schedule = schedule();
        let json = serde_json::to_string(&schedule).unwrap();
        assert!(!json.contains("approved"));
        let mut restarted: Schedule = serde_json::from_str(&json).unwrap();
        expect_skip(
            restarted
                .poll(
                    100,
                    PollAuthority {
                        user_approved: false,
                        ..approved()
                    },
                )
                .unwrap(),
            NoRunReason::ApprovalMissing,
            1,
        );
    }
}
