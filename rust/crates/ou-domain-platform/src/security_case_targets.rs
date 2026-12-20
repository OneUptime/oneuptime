//! A security case's response targets, and the every-minute check of them, as Node's
//! `Utils/SecurityCase/SecurityCaseTargets.ts` and `SecurityCase/SecurityCaseTargetCheck.ts`
//! read and write them (`SecurityCases:CheckResponseTargets`).
//!
//! A project's case priorities each say how fast a case at them must be taken on and contained
//! (`acknowledgeWithinInMinutes`, `containWithinInMinutes`); a case keeps the two due times
//! (`acknowledgeDueAt`, `containDueAt`). Acknowledge is met when the case is acknowledged;
//! contain when it is contained, or closed. In the last fifth of a target's time the case is at
//! risk and its people are told once; when the due time passes it has missed the target, and
//! they are told again.
//!
//! The check reads only the cases whose moment has come (`nextTargetCheckAt`), the oldest first,
//! and records what is due in one compare-and-set with the case's next check time: of two
//! workers handed the same case, one says it and the other finds the moment moved. Then the
//! case's timeline says it (`ResponseTarget`), and a `TargetAlert` notification is queued for
//! the people on it (`security_case_notifications`). A closed case, and the setup test's, has
//! nothing left to say: its check time is cleared.

use crate::security_case_notifications::{is_setup_test_grouping_key, target_alert_job};
use crate::security_case_values::{read_target_minutes, CaseValues, StateRow};
use crate::security_data_hooks::common::enqueue;
use crate::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem,
};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::PgService;
use ou_markdown::FeedMarkdown;
use ou_model_hooks::feed::{RED_500, YELLOW_500};
use sqlx::{PgPool, Row};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// At risk for the last fifth of a target's time (`SECURITY_CASE_TARGET_AT_RISK_FRACTION`).
pub const AT_RISK_FRACTION: f64 = 0.2;

/// Cases read at once, and the most batches read in one run: 2,000 a minute
/// (`SECURITY_CASE_TARGET_CHECK_BATCH_SIZE`, `SECURITY_CASE_TARGET_CHECK_MAX_BATCHES`).
pub const CHECK_BATCH_SIZE: i64 = 100;
/// See [`CHECK_BATCH_SIZE`].
pub const CHECK_MAX_BATCHES: usize = 20;

/// `SecurityCaseFeedEventType.ResponseTarget`.
pub const EVENT_RESPONSE_TARGET: &str = "ResponseTarget";

const MINUTE_IN_MS: i64 = 60 * 1000;

/// One of a case's two response targets (`SecurityCaseTarget`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaseTarget {
    /// Taken on: acknowledged.
    Acknowledge,
    /// Contained, or closed.
    Contain,
}

impl CaseTarget {
    /// Both, in the order a case meets them (`SECURITY_CASE_TARGETS`).
    pub const ALL: [Self; 2] = [Self::Acknowledge, Self::Contain];

    /// As a job carries it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Acknowledge => "Acknowledge",
            Self::Contain => "Contain",
        }
    }

    /// The target `value` names, as a job carries it.
    pub fn from_value(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|target| target.as_str() == value)
    }

    /// Its verb, in the server's messages (`getTargetVerb`).
    pub fn verb(self) -> &'static str {
        match self {
            Self::Acknowledge => "acknowledge",
            Self::Contain => "contain",
        }
    }
}

/// What the every-minute check says of a target (`SecurityCaseTargetAlertKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TargetAlertKind {
    /// In its last fifth, not met yet.
    AtRisk,
    /// Past its due time, not met yet.
    Missed,
}

impl TargetAlertKind {
    /// As a job carries it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AtRisk => "AtRisk",
            Self::Missed => "Missed",
        }
    }

    /// The kind `value` names, as a job carries it.
    pub fn from_value(value: &str) -> Option<Self> {
        [Self::AtRisk, Self::Missed]
            .into_iter()
            .find(|kind| kind.as_str() == value)
    }
}

/// Where a case stands against one target (`SecurityCaseTargetState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetState {
    /// No due time.
    None,
    /// Due, with time to spare.
    OnTrack,
    /// In its last fifth, not met yet.
    AtRisk,
    /// Past its due time, not met yet.
    Missed,
    /// Met by its due time.
    Met,
    /// Met, after its due time.
    MetLate,
}

/// What a case holds that its targets are read from (`SecurityCaseTargetMoments`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TargetMoments {
    /// When it opened.
    pub created_at: Option<DateTime<Utc>>,
    /// When it was acknowledged.
    pub acknowledged_at: Option<DateTime<Utc>>,
    /// When it was contained.
    pub contained_at: Option<DateTime<Utc>>,
    /// When it was closed.
    pub closed_at: Option<DateTime<Utc>>,
    /// Its acknowledge due time.
    pub acknowledge_due_at: Option<DateTime<Utc>>,
    /// Its contain due time.
    pub contain_due_at: Option<DateTime<Utc>>,
    /// When it was told about to miss its acknowledge target.
    pub acknowledge_warned_at: Option<DateTime<Utc>>,
    /// When it missed its acknowledge target.
    pub acknowledge_missed_at: Option<DateTime<Utc>>,
    /// When it was told about to miss its contain target.
    pub contain_warned_at: Option<DateTime<Utc>>,
    /// When it missed its contain target.
    pub contain_missed_at: Option<DateTime<Utc>>,
}

impl TargetMoments {
    fn due_at(&self, target: CaseTarget) -> Option<DateTime<Utc>> {
        match target {
            CaseTarget::Acknowledge => self.acknowledge_due_at,
            CaseTarget::Contain => self.contain_due_at,
        }
    }

    fn warned_at(&self, target: CaseTarget) -> Option<DateTime<Utc>> {
        match target {
            CaseTarget::Acknowledge => self.acknowledge_warned_at,
            CaseTarget::Contain => self.contain_warned_at,
        }
    }

    fn missed_at(&self, target: CaseTarget) -> Option<DateTime<Utc>> {
        match target {
            CaseTarget::Acknowledge => self.acknowledge_missed_at,
            CaseTarget::Contain => self.contain_missed_at,
        }
    }

    /// When a target was met: acknowledged; contained, or closed (`getTargetMetAt`).
    pub fn met_at(&self, target: CaseTarget) -> Option<DateTime<Utc>> {
        match target {
            CaseTarget::Acknowledge => self.acknowledged_at,
            CaseTarget::Contain => match (self.contained_at, self.closed_at) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            },
        }
    }
}

/// A priority's targets, in minutes, as it holds them (`SecurityCasePriorityTargets`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PriorityTargets {
    /// `acknowledgeWithinInMinutes`.
    pub acknowledge_within_in_minutes: Option<i64>,
    /// `containWithinInMinutes`.
    pub contain_within_in_minutes: Option<i64>,
}

impl PriorityTargets {
    pub(crate) fn of(priority: Option<&StateRow>) -> Self {
        priority.map_or_else(Self::default, |row| Self {
            acknowledge_within_in_minutes: row.acknowledge_within_in_minutes,
            contain_within_in_minutes: row.contain_within_in_minutes,
        })
    }

    /// One target, in minutes; none when the priority has none (`getTargetMinutes`).
    pub fn minutes(&self, target: CaseTarget) -> Option<i64> {
        read_target_minutes(match target {
            CaseTarget::Acknowledge => self.acknowledge_within_in_minutes,
            CaseTarget::Contain => self.contain_within_in_minutes,
        })
    }
}

/// One target of a case, read at a moment (`SecurityCaseTargetReading`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TargetReading {
    /// The target.
    pub target: CaseTarget,
    /// Where it stands.
    pub state: TargetState,
    /// Its due time.
    pub due_at: Option<DateTime<Utc>>,
    /// When it is at risk from.
    pub at_risk_at: Option<DateTime<Utc>>,
    /// When it was met.
    pub met_at: Option<DateTime<Utc>>,
    /// The priority's target now, in minutes.
    pub target_in_minutes: Option<i64>,
    /// Minutes between the due time and the moment that matters.
    pub minutes: Option<f64>,
}

/// When a target is at risk from: its due time less the last fifth of the priority's target,
/// never before the case opened (`getAtRiskAt`).
pub fn at_risk_at(
    due_at: Option<DateTime<Utc>>,
    target_in_minutes: Option<i64>,
    opened_at: Option<DateTime<Utc>>,
) -> Option<DateTime<Utc>> {
    let (due_at, minutes) = (due_at?, target_in_minutes?);
    // Node's `Math.round` of a fifth of the target, in milliseconds.
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    let fifth_ms = ((minutes as f64) * AT_RISK_FRACTION * (MINUTE_IN_MS as f64)).round() as i64;
    let at = due_at - Duration::milliseconds(fifth_ms);
    Some(match opened_at {
        Some(opened) if at < opened => opened,
        _ => at,
    })
}

fn minutes_between(from: DateTime<Utc>, to: DateTime<Utc>) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let minutes = (to - from).num_milliseconds() as f64 / MINUTE_IN_MS as f64;
    minutes.max(0.0)
}

/// Where a case stands against one target at `now` (`readSecurityCaseTarget`).
pub fn read_target(
    moments: &TargetMoments,
    target: CaseTarget,
    priority: &PriorityTargets,
    now: DateTime<Utc>,
) -> TargetReading {
    let due_at = moments.due_at(target);
    let met_at = moments.met_at(target);
    let target_in_minutes = priority.minutes(target);
    let at_risk = at_risk_at(due_at, target_in_minutes, moments.created_at);
    let reading = TargetReading {
        target,
        state: TargetState::None,
        due_at,
        at_risk_at: at_risk,
        met_at,
        target_in_minutes,
        minutes: None,
    };
    let Some(due) = due_at else {
        return reading;
    };
    if let Some(met) = met_at {
        let is_late = met > due;
        return TargetReading {
            state: if is_late {
                TargetState::MetLate
            } else {
                TargetState::Met
            },
            minutes: Some(if is_late {
                minutes_between(due, met)
            } else {
                minutes_between(met, due)
            }),
            ..reading
        };
    }
    if now >= due || moments.missed_at(target).is_some() {
        return TargetReading {
            state: TargetState::Missed,
            minutes: Some(minutes_between(due, now)),
            ..reading
        };
    }
    TargetReading {
        state: if at_risk.is_some_and(|at| now >= at) {
            TargetState::AtRisk
        } else {
            TargetState::OnTrack
        },
        minutes: Some(minutes_between(now, due)),
        ..reading
    }
}

/// What the check says of a case's target at a moment (`SecurityCaseTargetAlert`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetAlert {
    /// The target.
    pub target: CaseTarget,
    /// At risk, or missed.
    pub kind: TargetAlertKind,
    /// Its due time.
    pub due_at: DateTime<Utc>,
    /// The priority's target, in minutes.
    pub target_in_minutes: Option<i64>,
}

/// What is to be said about a case at `now`: a target past its due time and not missed yet,
/// missed; one in its last fifth and not warned about yet, at risk. A target already past its
/// due time is only ever missed (`getTargetAlertsDue`).
pub fn alerts_due(
    moments: &TargetMoments,
    priority: &PriorityTargets,
    now: DateTime<Utc>,
) -> Vec<TargetAlert> {
    let mut alerts = Vec::new();
    for target in CaseTarget::ALL {
        let Some(due_at) = moments.due_at(target) else {
            continue;
        };
        if moments.met_at(target).is_some() || moments.missed_at(target).is_some() {
            continue;
        }
        let target_in_minutes = priority.minutes(target);
        if now >= due_at {
            alerts.push(TargetAlert {
                target,
                kind: TargetAlertKind::Missed,
                due_at,
                target_in_minutes,
            });
            continue;
        }
        let at_risk = at_risk_at(Some(due_at), target_in_minutes, moments.created_at);
        if at_risk.is_some_and(|at| now >= at) && moments.warned_at(target).is_none() {
            alerts.push(TargetAlert {
                target,
                kind: TargetAlertKind::AtRisk,
                due_at,
                target_in_minutes,
            });
        }
    }
    alerts
}

/// The stamps that record `alerts` said at `now` (`getAlertStamps`), on `moments`.
pub fn with_alert_stamps(
    moments: &TargetMoments,
    alerts: &[TargetAlert],
    now: DateTime<Utc>,
) -> TargetMoments {
    let mut stamped = *moments;
    for alert in alerts {
        let column = match (alert.target, alert.kind) {
            (CaseTarget::Acknowledge, TargetAlertKind::Missed) => {
                &mut stamped.acknowledge_missed_at
            }
            (CaseTarget::Acknowledge, TargetAlertKind::AtRisk) => {
                &mut stamped.acknowledge_warned_at
            }
            (CaseTarget::Contain, TargetAlertKind::Missed) => &mut stamped.contain_missed_at,
            (CaseTarget::Contain, TargetAlertKind::AtRisk) => &mut stamped.contain_warned_at,
        };
        *column = Some(now);
    }
    stamped
}

/// What a change writes to a case's target columns (`SecurityCaseTargetWrite`):
/// `None` leaves the column alone; `Some(None)` clears it to NULL; `Some(Some(at))` sets it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TargetWrite {
    /// `acknowledgeDueAt`.
    pub acknowledge_due_at: Option<Option<DateTime<Utc>>>,
    /// `containDueAt`.
    pub contain_due_at: Option<Option<DateTime<Utc>>>,
    /// `acknowledgeWarnedAt`.
    pub acknowledge_warned_at: Option<Option<DateTime<Utc>>>,
    /// `containWarnedAt`.
    pub contain_warned_at: Option<Option<DateTime<Utc>>>,
    /// `containMissedAt`.
    pub contain_missed_at: Option<Option<DateTime<Utc>>>,
    /// `nextDueAt`.
    pub next_due_at: Option<Option<DateTime<Utc>>>,
    /// `nextTargetCheckAt`.
    pub next_target_check_at: Option<Option<DateTime<Utc>>>,
}

impl TargetWrite {
    /// Whether no column is written.
    pub fn is_empty(&self) -> bool {
        self.acknowledge_due_at.is_none()
            && self.contain_due_at.is_none()
            && self.acknowledge_warned_at.is_none()
            && self.contain_warned_at.is_none()
            && self.contain_missed_at.is_none()
            && self.next_due_at.is_none()
            && self.next_target_check_at.is_none()
    }
}

/// Whether two optional timestamps represent the same millisecond (`sameMoment`).
pub fn same_moment(a: Option<DateTime<Utc>>, b: Option<DateTime<Utc>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.timestamp_millis() == b.timestamp_millis(),
        _ => false,
    }
}

/// Due times for a newly opened case (`getDueTimesForNewCase`): null for any target already met or
/// absent from the priority.
pub fn due_times_for_new_case(
    priority: &PriorityTargets,
    opened_at: DateTime<Utc>,
    acknowledged_at: Option<DateTime<Utc>>,
    contained_at: Option<DateTime<Utc>>,
    closed_at: Option<DateTime<Utc>>,
) -> (Option<DateTime<Utc>>, Option<DateTime<Utc>>) {
    let moments = TargetMoments {
        created_at: Some(opened_at),
        acknowledged_at,
        contained_at,
        closed_at,
        ..TargetMoments::default()
    };
    let due_for = |target: CaseTarget| {
        let minutes = priority.minutes(target)?;
        if moments.met_at(target).is_some() {
            return None;
        }
        Some(opened_at + Duration::minutes(minutes))
    };
    (
        due_for(CaseTarget::Acknowledge),
        due_for(CaseTarget::Contain),
    )
}

/// One target's due time after a priority change (`getDueTimeAfterPriorityChange`):
/// `None` leaves it unchanged, `Some(None)` clears it, `Some(Some(at))` moves it.
pub fn due_time_after_priority_change(
    due_at: Option<DateTime<Utc>>,
    is_settled: bool,
    is_rising: bool,
    new_target_in_minutes: Option<i64>,
    opened_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Option<Option<DateTime<Utc>>> {
    if is_settled {
        return None;
    }
    let Some(due_at) = due_at else {
        return new_target_in_minutes.map(|minutes| Some(now + Duration::minutes(minutes)));
    };
    let Some(new_minutes) = new_target_in_minutes else {
        return if is_rising { None } else { Some(None) };
    };
    if is_rising {
        let from_now = now + Duration::minutes(new_minutes);
        if from_now < due_at {
            Some(Some(from_now))
        } else {
            None
        }
    } else {
        let from_opening = opened_at + Duration::minutes(new_minutes);
        if from_opening > due_at {
            Some(Some(from_opening))
        } else {
            None
        }
    }
}

/// Both targets' due times after a priority change (`getDueTimesAfterPriorityChange`); any moved
/// due time clears its `*WarnedAt`.
pub fn due_times_after_priority_change(
    moments: &TargetMoments,
    new_priority: &PriorityTargets,
    is_rising: bool,
    now: DateTime<Utc>,
) -> TargetWrite {
    let mut write = TargetWrite::default();
    let opened_at = moments.created_at.unwrap_or(now);
    for target in CaseTarget::ALL {
        let is_settled = moments.met_at(target).is_some() || moments.missed_at(target).is_some();
        let next = due_time_after_priority_change(
            moments.due_at(target),
            is_settled,
            is_rising,
            new_priority.minutes(target),
            opened_at,
            now,
        );
        let Some(next) = next else {
            continue;
        };
        match target {
            CaseTarget::Acknowledge => {
                write.acknowledge_due_at = Some(next);
                write.acknowledge_warned_at = Some(None);
            }
            CaseTarget::Contain => {
                write.contain_due_at = Some(next);
                write.contain_warned_at = Some(None);
            }
        }
    }
    write
}

/// A reopened case's contain target, started again from `now` (`getContainTargetAfterReopen`).
pub fn contain_target_after_reopen(priority: &PriorityTargets, now: DateTime<Utc>) -> TargetWrite {
    let contain_due_at = priority
        .minutes(CaseTarget::Contain)
        .map(|minutes| now + Duration::minutes(minutes));
    TargetWrite {
        contain_due_at: Some(contain_due_at),
        contain_warned_at: Some(None),
        contain_missed_at: Some(None),
        ..TargetWrite::default()
    }
}

/// The case's two bookkeeping columns (`getTargetBookkeeping`): `(nextDueAt, nextTargetCheckAt)`.
pub fn target_bookkeeping(
    moments: &TargetMoments,
    priority: &PriorityTargets,
) -> (Option<DateTime<Utc>>, Option<DateTime<Utc>>) {
    (
        next_due_at(moments),
        next_target_check_at(moments, priority),
    )
}

/// What a change to a case writes to its response-target columns (`SecurityCaseService.getTargetChanges`),
/// returning only columns whose value actually changes.
#[allow(clippy::too_many_arguments)]
pub fn target_changes_after_update(
    held: &TargetMoments,
    old_next_due_at: Option<DateTime<Utc>>,
    old_next_target_check_at: Option<DateTime<Utc>>,
    stamped_acknowledged_at: Option<Option<DateTime<Utc>>>,
    stamped_contained_at: Option<Option<DateTime<Utc>>>,
    stamped_closed_at: Option<Option<DateTime<Utc>>>,
    priority_changed: Option<bool>, // Some(is_rising) when priority changed
    effective_priority: &PriorityTargets,
    is_setup_test: bool,
    now: DateTime<Utc>,
) -> TargetWrite {
    if is_setup_test {
        return TargetWrite::default();
    }
    let mut after = *held;
    if let Some(ack) = stamped_acknowledged_at {
        after.acknowledged_at = ack;
    }
    if let Some(contain) = stamped_contained_at {
        after.contained_at = contain;
    }
    if let Some(close) = stamped_closed_at {
        after.closed_at = close;
    }
    let mut write = TargetWrite::default();
    if let Some(is_rising) = priority_changed {
        let moved = due_times_after_priority_change(&after, effective_priority, is_rising, now);
        if moved.acknowledge_due_at.is_some() {
            write.acknowledge_due_at = moved.acknowledge_due_at;
        }
        if moved.acknowledge_warned_at.is_some() {
            write.acknowledge_warned_at = moved.acknowledge_warned_at;
        }
        if moved.contain_due_at.is_some() {
            write.contain_due_at = moved.contain_due_at;
        }
        if moved.contain_warned_at.is_some() {
            write.contain_warned_at = moved.contain_warned_at;
        }
    }
    // Reopened, and never contained: the contain target starts again.
    if matches!(stamped_closed_at, Some(None))
        && held.closed_at.is_some()
        && held.contained_at.is_none()
    {
        let reopened = contain_target_after_reopen(effective_priority, now);
        write.contain_due_at = reopened.contain_due_at;
        write.contain_warned_at = reopened.contain_warned_at;
        write.contain_missed_at = reopened.contain_missed_at;
    }
    if let Some(v) = write.acknowledge_due_at {
        after.acknowledge_due_at = v;
    }
    if let Some(v) = write.acknowledge_warned_at {
        after.acknowledge_warned_at = v;
    }
    if let Some(v) = write.contain_due_at {
        after.contain_due_at = v;
    }
    if let Some(v) = write.contain_warned_at {
        after.contain_warned_at = v;
    }
    if let Some(v) = write.contain_missed_at {
        after.contain_missed_at = v;
    }
    let (book_due, book_check) = target_bookkeeping(&after, effective_priority);
    if !same_moment(book_due, old_next_due_at) {
        write.next_due_at = Some(book_due);
    }
    if !same_moment(book_check, old_next_target_check_at) {
        write.next_target_check_at = Some(book_check);
    }
    // Leave out target columns whose value did not change.
    if write
        .acknowledge_due_at
        .is_some_and(|v| same_moment(v, held.acknowledge_due_at))
    {
        write.acknowledge_due_at = None;
    }
    if write
        .acknowledge_warned_at
        .is_some_and(|v| same_moment(v, held.acknowledge_warned_at))
    {
        write.acknowledge_warned_at = None;
    }
    if write
        .contain_due_at
        .is_some_and(|v| same_moment(v, held.contain_due_at))
    {
        write.contain_due_at = None;
    }
    if write
        .contain_warned_at
        .is_some_and(|v| same_moment(v, held.contain_warned_at))
    {
        write.contain_warned_at = None;
    }
    if write
        .contain_missed_at
        .is_some_and(|v| same_moment(v, held.contain_missed_at))
    {
        write.contain_missed_at = None;
    }
    write
}

/// The earliest due time of a target the case has not met, a missed one among them
/// (`getNextDueAt`).
pub fn next_due_at(moments: &TargetMoments) -> Option<DateTime<Utc>> {
    CaseTarget::ALL
        .into_iter()
        .filter(|target| moments.met_at(*target).is_none())
        .filter_map(|target| moments.due_at(target))
        .min()
}

/// Target due/warned updates produced by a priority change (`SecurityCaseTargetWrite`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PriorityChangeTargetWrite {
    /// New `acknowledgeDueAt`, if changed (`Some(None)` clears it).
    pub acknowledge_due_at: Option<Option<DateTime<Utc>>>,
    /// New `acknowledgeWarnedAt`, if changed (`Some(None)` clears it).
    pub acknowledge_warned_at: Option<Option<DateTime<Utc>>>,
    /// New `containDueAt`, if changed (`Some(None)` clears it).
    pub contain_due_at: Option<Option<DateTime<Utc>>>,
    /// New `containWarnedAt`, if changed (`Some(None)` clears it).
    pub contain_warned_at: Option<Option<DateTime<Utc>>>,
}

impl PriorityChangeTargetWrite {
    /// Applies these writes onto `moments`, returning the updated moments.
    pub fn apply_to(&self, moments: &TargetMoments) -> TargetMoments {
        let mut next = *moments;
        if let Some(due) = self.acknowledge_due_at {
            next.acknowledge_due_at = due;
        }
        if let Some(warned) = self.acknowledge_warned_at {
            next.acknowledge_warned_at = warned;
        }
        if let Some(due) = self.contain_due_at {
            next.contain_due_at = due;
        }
        if let Some(warned) = self.contain_warned_at {
            next.contain_warned_at = warned;
        }
        next
    }
}

/// One target's due time after the case's priority changed (`getDueTimeAfterPriorityChange`):
/// `None` when it stays as it is, `Some(None)` when taken away, `Some(Some(at))` when moved.
pub fn due_time_after_priority_change(
    due_at: Option<DateTime<Utc>>,
    is_settled: bool,
    is_rising: bool,
    new_target_in_minutes: Option<i64>,
    opened_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Option<Option<DateTime<Utc>>> {
    if is_settled {
        return None;
    }
    let Some(due_at) = due_at else {
        return new_target_in_minutes.map(|mins| Some(now + Duration::minutes(mins)));
    };
    let Some(new_mins) = new_target_in_minutes else {
        return if is_rising { None } else { Some(None) };
    };
    if is_rising {
        let from_now = now + Duration::minutes(new_mins);
        if from_now < due_at {
            Some(Some(from_now))
        } else {
            None
        }
    } else {
        let from_opening = opened_at + Duration::minutes(new_mins);
        if from_opening > due_at {
            Some(Some(from_opening))
        } else {
            None
        }
    }
}

/// Both targets' due times after a priority change (`getDueTimesAfterPriorityChange`); only what
/// changes, clearing the warned stamp for any due time that moved.
pub fn due_times_after_priority_change(
    moments: &TargetMoments,
    new_priority: &PriorityTargets,
    is_rising: bool,
    now: DateTime<Utc>,
) -> PriorityChangeTargetWrite {
    let mut write = PriorityChangeTargetWrite::default();
    let opened_at = moments.created_at.unwrap_or(now);
    for target in CaseTarget::ALL {
        let is_settled = moments.met_at(target).is_some() || moments.missed_at(target).is_some();
        let next = due_time_after_priority_change(
            moments.due_at(target),
            is_settled,
            is_rising,
            new_priority.minutes(target),
            opened_at,
            now,
        );
        let Some(next) = next else {
            continue;
        };
        match target {
            CaseTarget::Acknowledge => {
                write.acknowledge_due_at = Some(next);
                write.acknowledge_warned_at = Some(None);
            }
            CaseTarget::Contain => {
                write.contain_due_at = Some(next);
                write.contain_warned_at = Some(None);
            }
        }
    }
    write
}

/// When the check must next look at the case: for each target not met and not missed, its
/// at-risk moment until it has been warned about, then its due time (`getNextTargetCheckAt`).
pub fn next_target_check_at(
    moments: &TargetMoments,
    priority: &PriorityTargets,
) -> Option<DateTime<Utc>> {
    CaseTarget::ALL
        .into_iter()
        .filter_map(|target| {
            let due_at = moments.due_at(target)?;
            if moments.met_at(target).is_some() || moments.missed_at(target).is_some() {
                return None;
            }
            let at_risk = at_risk_at(Some(due_at), priority.minutes(target), moments.created_at);
            Some(match at_risk {
                Some(at) if moments.warned_at(target).is_none() => at,
                _ => due_at,
            })
        })
        .min()
}

/// A duration in English, by its two largest units: "15 minutes", "1 hour 30 minutes", "3
/// days", "1 day 4 hours" (`describeTargetDuration`).
pub fn describe_target_duration(minutes: i64) -> String {
    let total = minutes.max(0);
    let unit =
        |count: i64, word: &str| format!("{count} {word}{}", if count == 1 { "" } else { "s" });
    if total < 60 {
        return unit(total, "minute");
    }
    let hours = total / 60;
    let rest_minutes = total % 60;
    if hours < 24 {
        return if rest_minutes > 0 {
            format!("{} {}", unit(hours, "hour"), unit(rest_minutes, "minute"))
        } else {
            unit(hours, "hour")
        };
    }
    let days = hours / 24;
    let rest_hours = hours % 24;
    if rest_hours > 0 {
        format!("{} {}", unit(days, "day"), unit(rest_hours, "hour"))
    } else {
        unit(days, "day")
    }
}

/// The time left before `due_at` at `now`, in whole minutes, at least one: "0 minutes left"
/// says nothing to act on (`Math.max(1, Math.ceil(...))`).
pub fn minutes_left(due_at: DateTime<Utc>, now: DateTime<Utc>) -> i64 {
    let ms = (due_at - now).num_milliseconds();
    let ceil = ms.div_euclid(MINUTE_IN_MS) + i64::from(ms.rem_euclid(MINUTE_IN_MS) != 0);
    ceil.max(1)
}

/// `⏰ About to miss its **<target>** target of <duration>: <left> left.`
/// (`targetAtRiskMarkdown`).
pub fn target_at_risk_markdown(
    target: &str,
    time_left: &str,
    target_duration: Option<&str>,
) -> String {
    let builder = FeedMarkdown::builder()
        .lit("⏰ About to miss its **")
        .text(target);
    match target_duration {
        Some(duration) => builder
            .lit("** target of ")
            .text(duration)
            .lit(": ")
            .text(time_left)
            .lit(" left."),
        None => builder.lit("** target: ").text(time_left).lit(" left."),
    }
    .build()
    .into_string()
}

/// `🚨 Missed its **<target>** target of <duration>.` (`targetMissedMarkdown`).
pub fn target_missed_markdown(target: &str, target_duration: Option<&str>) -> String {
    let builder = FeedMarkdown::builder().lit("🚨 Missed its **").text(target);
    match target_duration {
        Some(duration) => builder.lit("** target of ").text(duration).lit("."),
        None => builder.lit("** target."),
    }
    .build()
    .into_string()
}

/// A case as the check reads it (`CASE_SELECT`).
#[derive(Debug, Clone)]
struct CheckedCase {
    id: Uuid,
    project_id: Uuid,
    grouping_key: Option<String>,
    status_id: Option<Uuid>,
    priority_id: Option<Uuid>,
    moments: TargetMoments,
    next_target_check_at: Option<DateTime<Utc>>,
}

/// What one look at a case found: what to say, and what to write (`SecurityCaseTargetCheckResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct TargetCheckResult {
    /// The alerts due.
    pub alerts: Vec<TargetAlert>,
    /// The case's moments with their stamps.
    pub stamped: TargetMoments,
    /// Its next due time.
    pub next_due_at: Option<DateTime<Utc>>,
    /// Its next check time.
    pub next_target_check_at: Option<DateTime<Utc>>,
}

/// One case at `now`, worked out without touching anything: the alerts due, their stamps, and
/// its next due and check times. A closed case, and the setup test's, say nothing and are
/// checked no more. A check time that would not move past `now` is put a minute on
/// (`getTargetCheckResult`).
pub fn target_check_result(
    moments: &TargetMoments,
    priority: &PriorityTargets,
    is_closed_or_setup_test: bool,
    now: DateTime<Utc>,
) -> TargetCheckResult {
    if is_closed_or_setup_test {
        return TargetCheckResult {
            alerts: Vec::new(),
            stamped: *moments,
            next_due_at: None,
            next_target_check_at: None,
        };
    }
    let alerts = alerts_due(moments, priority, now);
    let stamped = with_alert_stamps(moments, &alerts, now);
    let next_check = next_target_check_at(&stamped, priority).map(|at| {
        if at <= now {
            now + Duration::minutes(1)
        } else {
            at
        }
    });
    TargetCheckResult {
        alerts,
        next_due_at: next_due_at(&stamped),
        next_target_check_at: next_check,
        stamped,
    }
}

/// What a run of the check did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TargetCheckSummary {
    /// The cases looked at.
    pub checked: u64,
    /// The alerts said.
    pub alerts: u64,
}

fn read_case(row: &sqlx::postgres::PgRow) -> Option<CheckedCase> {
    let at = |column: &str| {
        row.try_get::<Option<DateTime<Utc>>, _>(column)
            .ok()
            .flatten()
    };
    Some(CheckedCase {
        id: row.try_get("_id").ok()?,
        project_id: row.try_get("projectId").ok()?,
        grouping_key: row.try_get("groupingKey").ok().flatten(),
        status_id: row.try_get("securityCaseStatusId").ok().flatten(),
        priority_id: row.try_get("securityCasePriorityId").ok().flatten(),
        moments: TargetMoments {
            created_at: at("createdAt"),
            acknowledged_at: at("acknowledgedAt"),
            contained_at: at("containedAt"),
            closed_at: at("closedAt"),
            acknowledge_due_at: at("acknowledgeDueAt"),
            contain_due_at: at("containDueAt"),
            acknowledge_warned_at: at("acknowledgeWarnedAt"),
            acknowledge_missed_at: at("acknowledgeMissedAt"),
            contain_warned_at: at("containWarnedAt"),
            contain_missed_at: at("containMissedAt"),
        },
        next_target_check_at: at("nextTargetCheckAt"),
    })
}

/// Every case whose moment has come, at most a run's worth, the oldest first
/// (`SecurityCaseTargetCheck.checkDueCases`).
pub async fn check_due_cases(
    pool: &PgPool,
    service: &PgService,
    now: DateTime<Utc>,
) -> Result<TargetCheckSummary, String> {
    let mut values_by_project: HashMap<Uuid, CaseValues> = HashMap::new();
    let mut seen: HashSet<Uuid> = HashSet::new();
    let mut summary = TargetCheckSummary::default();
    for _ in 0..CHECK_MAX_BATCHES {
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "groupingKey", "securityCaseStatusId",
                      "securityCasePriorityId", "createdAt", "acknowledgedAt", "containedAt",
                      "closedAt", "acknowledgeDueAt", "containDueAt", "acknowledgeWarnedAt",
                      "acknowledgeMissedAt", "containWarnedAt", "containMissedAt",
                      "nextTargetCheckAt"
               FROM "SecurityCase"
               WHERE "deletedAt" IS NULL AND "nextTargetCheckAt" <= $1
               ORDER BY "nextTargetCheckAt" ASC
               LIMIT $2"#,
        )
        .bind(now)
        .bind(CHECK_BATCH_SIZE)
        .fetch_all(pool)
        .await
        .map_err(|e| format!("The cases due a target check could not be read: {e}"))?;
        let read = rows.len();
        // A case another worker holds may come back: each is looked at once a run.
        let fresh: Vec<CheckedCase> = rows
            .iter()
            .filter_map(read_case)
            .filter(|case| !seen.contains(&case.id))
            .collect();
        if fresh.is_empty() {
            break;
        }
        for case in fresh {
            seen.insert(case.id);
            match check_case(pool, service, &case, now, &mut values_by_project).await {
                Ok(alerts) => summary.alerts += alerts,
                Err(error) => tracing::error!(
                    case_id = %case.id,
                    error = %error,
                    "SecurityCaseTargetCheck: could not check the targets of a case"
                ),
            }
            summary.checked += 1;
        }
        if i64::try_from(read).unwrap_or(i64::MAX) < CHECK_BATCH_SIZE {
            break;
        }
    }
    Ok(summary)
}

/// One case: what is due is stamped together with its next check time, in one compare-and-set
/// on the check time it was read with, then said on its timeline and to its people. Returns
/// the alerts said: none when another worker had it first (`checkCase`).
async fn check_case(
    pool: &PgPool,
    service: &PgService,
    case: &CheckedCase,
    now: DateTime<Utc>,
    values_by_project: &mut HashMap<Uuid, CaseValues>,
) -> Result<u64, String> {
    let values = match values_by_project.entry(case.project_id) {
        Entry::Occupied(read) => read.into_mut(),
        Entry::Vacant(unread) => unread.insert(CaseValues::read(pool, case.project_id).await?),
    };
    let priority = PriorityTargets::of(values.priority(case.priority_id));
    let is_closed = case.moments.closed_at.is_some() || values.is_closed(case.status_id);
    let is_setup_test = case
        .grouping_key
        .as_deref()
        .is_some_and(is_setup_test_grouping_key);
    let result = target_check_result(&case.moments, &priority, is_closed || is_setup_test, now);
    let stamp =
        |was: Option<DateTime<Utc>>, is: Option<DateTime<Utc>>| was.is_none() && is.is_some();
    let claimed = sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "acknowledgeWarnedAt" = CASE WHEN $3 THEN $2 ELSE "acknowledgeWarnedAt" END,
               "acknowledgeMissedAt" = CASE WHEN $4 THEN $2 ELSE "acknowledgeMissedAt" END,
               "containWarnedAt" = CASE WHEN $5 THEN $2 ELSE "containWarnedAt" END,
               "containMissedAt" = CASE WHEN $6 THEN $2 ELSE "containMissedAt" END,
               "nextDueAt" = $7,
               "nextTargetCheckAt" = $8
           WHERE "_id" = $1 AND "nextTargetCheckAt" IS NOT DISTINCT FROM $9"#,
    )
    .bind(case.id)
    .bind(now)
    .bind(stamp(
        case.moments.acknowledge_warned_at,
        result.stamped.acknowledge_warned_at,
    ))
    .bind(stamp(
        case.moments.acknowledge_missed_at,
        result.stamped.acknowledge_missed_at,
    ))
    .bind(stamp(
        case.moments.contain_warned_at,
        result.stamped.contain_warned_at,
    ))
    .bind(stamp(
        case.moments.contain_missed_at,
        result.stamped.contain_missed_at,
    ))
    .bind(result.next_due_at)
    .bind(result.next_target_check_at)
    .bind(case.next_target_check_at)
    .execute(pool)
    .await
    .map_err(|e| format!("The case's targets could not be stamped: {e}"))?;
    if claimed.rows_affected() == 0 {
        return Ok(0);
    }
    for alert in &result.alerts {
        say(pool, service, case, alert, now).await;
    }
    Ok(u64::try_from(result.alerts.len()).unwrap_or(u64::MAX))
}

/// An alert on the case's timeline, and to its people (`say`).
async fn say(
    pool: &PgPool,
    service: &PgService,
    case: &CheckedCase,
    alert: &TargetAlert,
    now: DateTime<Utc>,
) {
    let verb = alert.target.verb();
    let target_duration = alert.target_in_minutes.map(describe_target_duration);
    let is_missed = alert.kind == TargetAlertKind::Missed;
    let markdown = if is_missed {
        target_missed_markdown(verb, target_duration.as_deref())
    } else {
        target_at_risk_markdown(
            verb,
            &describe_target_duration(minutes_left(alert.due_at, now)),
            target_duration.as_deref(),
        )
    };
    let (project, case_id) = (case.project_id.to_string(), case.id.to_string());
    create_security_case_feed_item(
        service,
        &SecurityCaseFeedItem {
            project_id: &project,
            security_case_id: &case_id,
            feed_info_in_markdown: &markdown,
            event_type: EVENT_RESPONSE_TARGET,
            more_information_in_markdown: None,
            display_color: Some(if is_missed { RED_500 } else { YELLOW_500 }),
            user_id: None,
            posted_at: Some(now),
        },
    )
    .await;
    let job = target_alert_job(case.project_id, case.id, alert.target, alert.kind);
    enqueue(
        Some(pool),
        &job,
        &format!(
            "SecurityCaseNotifications: could not queue a TargetAlert notification for case {}:",
            case.id
        ),
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    /// A case opened at ten with a 15-minute acknowledge and a 4-hour contain target.
    fn opened() -> (TargetMoments, PriorityTargets) {
        let created = at("2026-12-16T10:00:00Z");
        (
            TargetMoments {
                created_at: Some(created),
                acknowledge_due_at: Some(created + Duration::minutes(15)),
                contain_due_at: Some(created + Duration::hours(4)),
                ..TargetMoments::default()
            },
            PriorityTargets {
                acknowledge_within_in_minutes: Some(15),
                contain_within_in_minutes: Some(240),
            },
        )
    }

    #[test]
    fn a_target_is_at_risk_in_its_last_fifth_and_missed_at_its_due_time() {
        let (moments, priority) = opened();
        let reading =
            |now: &str| read_target(&moments, CaseTarget::Acknowledge, &priority, at(now)).state;
        assert_eq!(reading("2026-12-16T10:11:59Z"), TargetState::OnTrack);
        assert_eq!(reading("2026-12-16T10:12:00Z"), TargetState::AtRisk);
        assert_eq!(reading("2026-12-16T10:15:00Z"), TargetState::Missed);
        let acknowledged = TargetMoments {
            acknowledged_at: Some(at("2026-12-16T10:20:00Z")),
            ..moments
        };
        let late = read_target(
            &acknowledged,
            CaseTarget::Acknowledge,
            &priority,
            at("2026-12-16T11:00:00Z"),
        );
        assert_eq!(late.state, TargetState::MetLate);
        assert_eq!(late.minutes, Some(5.0));
        // Closed without being contained: nothing left to contain.
        let closed = TargetMoments {
            closed_at: Some(at("2026-12-16T10:30:00Z")),
            ..moments
        };
        assert_eq!(
            read_target(
                &closed,
                CaseTarget::Contain,
                &priority,
                at("2026-12-16T11:00:00Z")
            )
            .state,
            TargetState::Met
        );
    }

    #[test]
    fn the_check_warns_once_then_says_missed_and_moves_its_next_look() {
        let (moments, priority) = opened();
        // Before the last fifth: nothing to say, next look at the at-risk moment.
        let early = target_check_result(&moments, &priority, false, at("2026-12-16T10:05:00Z"));
        assert!(early.alerts.is_empty());
        assert_eq!(early.next_target_check_at, Some(at("2026-12-16T10:12:00Z")));
        assert_eq!(early.next_due_at, Some(at("2026-12-16T10:15:00Z")));

        // In it: at risk, stamped, next look at the due time.
        let risky = target_check_result(&moments, &priority, false, at("2026-12-16T10:12:30Z"));
        assert_eq!(risky.alerts.len(), 1);
        assert_eq!(risky.alerts[0].kind, TargetAlertKind::AtRisk);
        assert_eq!(
            risky.stamped.acknowledge_warned_at,
            Some(at("2026-12-16T10:12:30Z"))
        );
        assert_eq!(risky.next_target_check_at, Some(at("2026-12-16T10:15:00Z")));

        // Warned already, and past due: missed, never warned again.
        let late =
            target_check_result(&risky.stamped, &priority, false, at("2026-12-16T10:16:00Z"));
        assert_eq!(
            late.alerts
                .iter()
                .map(|a| (a.target, a.kind))
                .collect::<Vec<_>>(),
            vec![(CaseTarget::Acknowledge, TargetAlertKind::Missed)]
        );
        // The contain target's at-risk moment is next: 4h less 48 minutes.
        assert_eq!(late.next_target_check_at, Some(at("2026-12-16T13:12:00Z")));

        // A warning that comes too late is not sent: straight to missed.
        let skipped = target_check_result(&moments, &priority, false, at("2026-12-16T10:20:00Z"));
        assert_eq!(skipped.alerts.len(), 1);
        assert_eq!(skipped.alerts[0].kind, TargetAlertKind::Missed);
        assert_eq!(skipped.stamped.acknowledge_warned_at, None);

        // A closed case says nothing and is checked no more.
        let closed = target_check_result(&moments, &priority, true, at("2026-12-16T10:20:00Z"));
        assert!(closed.alerts.is_empty());
        assert_eq!(closed.next_target_check_at, None);
        assert_eq!(closed.next_due_at, None);
    }

    #[test]
    fn a_target_without_minutes_is_never_at_risk_and_a_missed_one_is_not_looked_at_again() {
        // A due time and no target to take the fifth of: at risk is never; the due time is next.
        let now = at("2026-12-16T10:00:00Z");
        let moments = TargetMoments {
            created_at: Some(now - Duration::hours(1)),
            acknowledge_due_at: Some(now + Duration::minutes(5)),
            ..TargetMoments::default()
        };
        let result = target_check_result(&moments, &PriorityTargets::default(), false, now);
        assert!(result.alerts.is_empty());
        assert_eq!(
            result.next_target_check_at,
            Some(now + Duration::minutes(5))
        );
        let missed = TargetMoments {
            acknowledge_missed_at: Some(now),
            contain_due_at: Some(now - Duration::seconds(1)),
            ..moments
        };
        let result = target_check_result(&missed, &PriorityTargets::default(), false, now);
        assert_eq!(result.alerts.len(), 1);
        assert_eq!(result.next_target_check_at, None);
    }

    #[test]
    fn a_duration_reads_by_its_two_largest_units() {
        assert_eq!(describe_target_duration(1), "1 minute");
        assert_eq!(describe_target_duration(15), "15 minutes");
        assert_eq!(describe_target_duration(60), "1 hour");
        assert_eq!(describe_target_duration(90), "1 hour 30 minutes");
        assert_eq!(describe_target_duration(24 * 60), "1 day");
        assert_eq!(describe_target_duration(28 * 60), "1 day 4 hours");
        assert_eq!(describe_target_duration(3 * 24 * 60 + 5), "3 days");
        let now = at("2026-12-16T10:00:00Z");
        assert_eq!(minutes_left(now + Duration::seconds(61), now), 2);
        assert_eq!(minutes_left(now + Duration::seconds(60), now), 1);
        assert_eq!(minutes_left(now - Duration::seconds(5), now), 1);
    }

    #[test]
    fn the_timeline_says_what_the_target_is_and_how_long_is_left() {
        assert_eq!(
            target_at_risk_markdown("acknowledge", "3 minutes", Some("15 minutes")),
            "⏰ About to miss its **acknowledge** target of 15 minutes: 3 minutes left."
        );
        assert_eq!(
            target_at_risk_markdown("contain", "3 minutes", None),
            "⏰ About to miss its **contain** target: 3 minutes left."
        );
        assert_eq!(
            target_missed_markdown("contain", Some("4 hours")),
            "🚨 Missed its **contain** target of 4 hours."
        );
        assert_eq!(
            target_missed_markdown("acknowledge", None),
            "🚨 Missed its **acknowledge** target."
        );
        assert_eq!(CaseTarget::from_value("Contain"), Some(CaseTarget::Contain));
        assert_eq!(
            TargetAlertKind::from_value("AtRisk"),
            Some(TargetAlertKind::AtRisk)
        );
        assert_eq!(TargetAlertKind::from_value("Soon"), None);
    }
}
