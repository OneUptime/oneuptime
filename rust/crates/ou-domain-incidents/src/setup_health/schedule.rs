//! Whether somebody is on call in a schedule a policy pages, now and over the week ahead, as
//! Setup Health asks it (`SetupHealthService.readSchedules`): the schedule's segments over
//! the week (`OnCallDutyPolicyScheduleService.getResolvedShiftSegmentsForSchedules`), grouped
//! into shifts (`ScheduleShiftUtil.groupEventsIntoShifts`), read for coverage
//! (`ScheduleShiftUtil.getCoverageState`, against the schedule's on-call hours when it covers
//! only those, `ScheduleOnCallHours`), and said as a reason (`getScheduleReason`).
//!
//! The comparisons of moments are Moment's at second granularity, as `OneUptimeDate` makes
//! them, so a shift that ends within the second `now` falls in is read as Node reads it.

use super::model::{iso, ScheduleReason, SCHEDULE_GAP_LOOKAHEAD_IN_DAYS};
use crate::schedule_math::{
    off_hours_among, on_call_hours_around, step_rotation, LayerInput, OverrideContext,
    ScheduleEvent, ScheduleResolution, SimulationCaps, UserOverrideRecord, UtcInterval,
};
use chrono::{DateTime, Duration, Utc};

/// Seconds a hole between shifts may last and still be no gap (`CONTIGUITY_TOLERANCE_SECONDS`).
pub const CONTIGUITY_TOLERANCE_SECONDS: i64 = 5;

// ============================================================================
// Moment's comparisons at second granularity (`OneUptimeDate`)
// ============================================================================

fn millis(at: DateTime<Utc>) -> i64 {
    at.timestamp_millis()
}

fn start_of_second(at: DateTime<Utc>) -> i64 {
    millis(at).div_euclid(1000) * 1000
}

fn end_of_second(at: DateTime<Utc>) -> i64 {
    start_of_second(at) + 999
}

/// `OneUptimeDate.isAfter(a, b)`: `b` is before the second `a` falls in.
pub(super) fn is_after(a: DateTime<Utc>, b: DateTime<Utc>) -> bool {
    millis(b) < start_of_second(a)
}

/// `OneUptimeDate.isBefore(a, b)`: `b` is after the second `a` falls in.
pub(super) fn is_before(a: DateTime<Utc>, b: DateTime<Utc>) -> bool {
    end_of_second(a) < millis(b)
}

fn is_same_second(a: DateTime<Utc>, b: DateTime<Utc>) -> bool {
    start_of_second(a) <= millis(b) && millis(b) <= end_of_second(a)
}

/// `OneUptimeDate.isOnOrBefore(a, b)`.
fn is_on_or_before(a: DateTime<Utc>, b: DateTime<Utc>) -> bool {
    is_same_second(a, b) || is_before(a, b)
}

/// `OneUptimeDate.isOnOrAfter(a, b)`.
fn is_on_or_after(a: DateTime<Utc>, b: DateTime<Utc>) -> bool {
    is_same_second(a, b) || is_after(a, b)
}

/// `OneUptimeDate.getDifferenceInSeconds(a, b)`: whole seconds between them, either way.
fn difference_in_seconds(a: DateTime<Utc>, b: DateTime<Utc>) -> i64 {
    ((millis(a) - millis(b)) / 1000).abs()
}

// ============================================================================
// Shifts (`ScheduleShiftUtil`)
// ============================================================================

/// A stretch one person is on call (`OnCallShift`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shift {
    /// Who.
    pub user_id: String,
    /// From.
    pub start: DateTime<Utc>,
    /// Until.
    pub end: DateTime<Utc>,
}

/// The segments as shifts, one person's touching segments as one
/// (`ScheduleShiftUtil.groupEventsIntoShifts` with its defaults: grouped by person, never
/// across a gap).
pub fn group_events_into_shifts(events: &[ScheduleEvent]) -> Vec<Shift> {
    let mut sorted: Vec<&ScheduleEvent> = events
        .iter()
        .filter(|event| !event.user_id.is_empty())
        .collect();
    sorted.sort_by(|a, b| {
        if is_before(a.starts_at, b.starts_at) {
            std::cmp::Ordering::Less
        } else if is_after(a.starts_at, b.starts_at) {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    });
    let mut shifts: Vec<Shift> = Vec::new();
    for event in sorted {
        if let Some(last) = shifts.last_mut() {
            let is_same_person = last.user_id == event.user_id;
            let is_contiguous = difference_in_seconds(last.end, event.starts_at)
                <= CONTIGUITY_TOLERANCE_SECONDS
                && is_on_or_before(last.end, event.ends_at);
            if is_same_person && is_contiguous {
                if is_after(event.ends_at, last.end) {
                    last.end = event.ends_at;
                }
                continue;
            }
        }
        shifts.push(Shift {
            user_id: event.user_id.clone(),
            start: event.starts_at,
            end: event.ends_at,
        });
    }
    shifts
}

/// Whether a shift covers `now` (`ScheduleShiftUtil.getCurrentAndNextShift`'s current).
fn has_current_shift(shifts: &[Shift], now: DateTime<Utc>) -> bool {
    shifts
        .iter()
        .any(|shift| is_on_or_before(shift.start, now) && is_after(shift.end, now))
}

/// Where nobody is on call within `[window_start, window_end]`: before the first shift and
/// between shifts, never after the last, each hole longer than `minimum_gap_seconds`
/// ([`CONTIGUITY_TOLERANCE_SECONDS`] where the caller has no other) (`ScheduleShiftUtil.getCoverageGaps`).
/// `shifts` are by start.
pub fn coverage_gaps(
    shifts: &[Shift],
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
    minimum_gap_seconds: i64,
) -> Vec<UtcInterval> {
    let mut gaps = Vec::new();
    if is_on_or_after(window_start, window_end) {
        return gaps;
    }
    let is_real_gap = |start: DateTime<Utc>, end: DateTime<Utc>| {
        is_after(end, start) && difference_in_seconds(end, start) > minimum_gap_seconds
    };
    let Some(first) = shifts.first() else {
        if is_real_gap(window_start, window_end) {
            gaps.push((window_start, window_end));
        }
        return gaps;
    };
    if is_after(first.start, window_start) && is_real_gap(window_start, first.start) {
        gaps.push((window_start, first.start));
    }
    let mut covered_until = first.end;
    for shift in &shifts[1..] {
        if is_after(shift.start, covered_until) && is_real_gap(covered_until, shift.start) {
            gaps.push((covered_until, shift.start));
        }
        if is_after(shift.end, covered_until) {
            covered_until = shift.end;
        }
    }
    gaps
}

// ============================================================================
// On-call hours (`ScheduleOnCallHours`)
// ============================================================================

/// The windows that are not empty, by start (`ScheduleOnCallHours.sort`).
fn sort_windows(windows: &[UtcInterval]) -> Vec<UtcInterval> {
    let mut kept: Vec<UtcInterval> = windows
        .iter()
        .copied()
        .filter(|(start, end)| millis(*end) > millis(*start))
        .collect();
    kept.sort_by_key(|(start, _)| millis(*start));
    kept
}

/// The windows, touching ones as one (`ScheduleOnCallHours.join` with no slack).
fn join_windows(windows: &[UtcInterval]) -> Vec<UtcInterval> {
    let mut joined: Vec<UtcInterval> = Vec::new();
    for (start, end) in sort_windows(windows) {
        if let Some(last) = joined.last_mut() {
            if millis(start) <= millis(last.1) {
                if millis(end) > millis(last.1) {
                    last.1 = end;
                }
                continue;
            }
        }
        joined.push((start, end));
    }
    joined
}

/// The parts of `intervals` within `windows` (`ScheduleOnCallHours.clip`).
fn clip(intervals: &[UtcInterval], windows: &[UtcInterval]) -> Vec<UtcInterval> {
    let joined = join_windows(windows);
    let mut parts = Vec::new();
    for (start, end) in sort_windows(intervals) {
        for (window_start, window_end) in &joined {
            let part_start = start.max(*window_start);
            let part_end = end.min(*window_end);
            if millis(part_end) > millis(part_start) {
                parts.push((part_start, part_end));
            }
        }
    }
    sort_windows(&parts)
}

// ============================================================================
// Coverage (`ScheduleShiftUtil.getCoverageState`)
// ============================================================================

/// How a schedule is covered (`ScheduleCoverageStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverageStatus {
    /// It has no rotations.
    NoLayers,
    /// Nobody is in its rotations.
    NoUsers,
    /// Nobody is on call now.
    UncoveredNow,
    /// Nobody is on call now, outside its on-call hours.
    OffHours,
    /// Somebody is on call now.
    Covered,
}

/// A schedule's coverage from `now` to `window_end`: its status and its gaps
/// (`ScheduleShiftUtil.getCoverageState`'s `status` and `gaps`).
pub fn coverage_state(
    layer_count: usize,
    assigned_user_count: usize,
    shifts: &[Shift],
    now: DateTime<Utc>,
    window_end: DateTime<Utc>,
    on_call_hours: Option<&[UtcInterval]>,
) -> (CoverageStatus, Vec<UtcInterval>) {
    let on_call_hours = on_call_hours.map(join_windows);
    let gaps = match &on_call_hours {
        Some(hours) => clip(&coverage_gaps(shifts, now, window_end, 0), hours)
            .into_iter()
            .filter(|(start, end)| {
                difference_in_seconds(*end, *start) > CONTIGUITY_TOLERANCE_SECONDS
            })
            .collect(),
        None => coverage_gaps(shifts, now, window_end, CONTIGUITY_TOLERANCE_SECONDS),
    };
    let status = if layer_count == 0 {
        CoverageStatus::NoLayers
    } else if assigned_user_count == 0 {
        CoverageStatus::NoUsers
    } else if has_current_shift(shifts, now) {
        CoverageStatus::Covered
    } else if on_call_hours.is_some_and(|hours| off_hours_among(&hours, now).is_some()) {
        CoverageStatus::OffHours
    } else {
        CoverageStatus::UncoveredNow
    };
    (status, gaps)
}

/// Why nobody is on call in a schedule, and when its first gap starts for a gap ahead
/// (`getScheduleReason`): no gap is said of a schedule whose simulation was cut short.
pub fn schedule_reason(
    status: CoverageStatus,
    gaps: &[UtcInterval],
    is_truncated: bool,
) -> (Option<ScheduleReason>, Option<String>) {
    match status {
        CoverageStatus::NoLayers => (Some(ScheduleReason::NoRotations), None),
        CoverageStatus::NoUsers => (Some(ScheduleReason::NobodyInRotations), None),
        CoverageStatus::UncoveredNow => (Some(ScheduleReason::NobodyNow), None),
        CoverageStatus::OffHours | CoverageStatus::Covered => match gaps.first() {
            Some((start, _)) if !is_truncated => {
                (Some(ScheduleReason::GapAhead), Some(iso(*start)))
            }
            _ => (None, None),
        },
    }
}

// ============================================================================
// A schedule over the week ahead
// ============================================================================

/// What a schedule is read from: its layers as the engine takes them, how many it has, and
/// the people in them.
#[derive(Debug, Clone)]
pub struct ScheduleInputs {
    /// The schedule.
    pub schedule_id: String,
    /// Its layers.
    pub layers: Vec<LayerInput>,
    /// How many layers it has.
    pub layer_count: usize,
    /// How many people are in its rotations.
    pub assigned_user_count: usize,
    /// The people in its rotations.
    pub user_ids: Vec<String>,
    /// Whether it covers only its layers' active hours.
    pub covers_only_active_hours: bool,
    /// The one policy it is attached to, when it is attached to exactly one.
    pub base_policy_id: Option<String>,
}

impl ScheduleInputs {
    /// What its turns are asked about for: itself, and the one policy it is attached to.
    fn context(&self) -> OverrideContext<'_> {
        OverrideContext::in_schedule(&self.schedule_id).for_policy(self.base_policy_id.as_deref())
    }
}

/// The engine's expansion of `[window_start, window_end]`: a day, or two rotation periods,
/// either side, whichever is more (`computeResolutionWindowStart`,
/// `computeResolutionWindowEndByPeriods`).
pub(crate) fn expansion_window(
    layers: &[LayerInput],
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
) -> (DateTime<Utc>, DateTime<Utc>) {
    let day = Duration::days(1);
    let mut start = window_start
        .checked_sub_signed(day)
        .unwrap_or(DateTime::<Utc>::MIN_UTC);
    let mut end = window_end
        .checked_add_signed(day)
        .unwrap_or(DateTime::<Utc>::MAX_UTC);
    for layer in layers {
        let rotation = layer.config.rotation;
        let back = step_rotation(
            step_rotation(window_start, rotation, ou_tz::UTC, -1),
            rotation,
            ou_tz::UTC,
            -1,
        );
        if is_before(back, start) {
            start = back;
        }
        let forward = step_rotation(
            step_rotation(window_end, rotation, ou_tz::UTC, 1),
            rotation,
            ou_tz::UTC,
            1,
        );
        if is_after(forward, end) {
            end = forward;
        }
    }
    (start, end)
}

/// The overrides that bear on the schedule over the expansion: of its people, overlapping it, and
/// the schedule's own, global or of its one policy (`selectOverridesForSchedule`).
fn overrides_for_schedule(
    overrides: &[UserOverrideRecord],
    inputs: &ScheduleInputs,
    expansion_start: DateTime<Utc>,
    expansion_end: DateTime<Utc>,
) -> Vec<UserOverrideRecord> {
    overrides
        .iter()
        .filter(|item| {
            !(is_after(item.starts_at, expansion_end) || is_before(item.ends_at, expansion_start))
        })
        .filter(|item| {
            inputs
                .user_ids
                .iter()
                .any(|user| user.eq_ignore_ascii_case(&item.override_user_id))
        })
        .filter(|item| item.applies_in(inputs.context()))
        .cloned()
        .collect()
}

/// Why nobody is on call in the schedule now or within the week, and when its first gap
/// starts (`readSchedules` for one schedule).
pub fn schedule_reason_over_week(
    inputs: &ScheduleInputs,
    overrides: &[UserOverrideRecord],
    now: DateTime<Utc>,
) -> (Option<ScheduleReason>, Option<String>) {
    let window_end = now
        .checked_add_signed(Duration::days(SCHEDULE_GAP_LOOKAHEAD_IN_DAYS))
        .unwrap_or(DateTime::<Utc>::MAX_UTC);
    let (events, truncated) = if inputs.layers.is_empty() {
        (Vec::new(), false)
    } else {
        let (expansion_start, expansion_end) = expansion_window(&inputs.layers, now, window_end);
        let overrides = overrides_for_schedule(overrides, inputs, expansion_start, expansion_end);
        let resolved = ScheduleResolution::resolve(
            &inputs.layers,
            &overrides,
            inputs.context(),
            expansion_start,
            expansion_end,
            SimulationCaps::default(),
        );
        let segments: Vec<ScheduleEvent> = resolved
            .events
            .into_iter()
            .filter(|event| {
                millis(event.starts_at) < millis(window_end) && millis(event.ends_at) > millis(now)
            })
            .collect();
        (segments, resolved.truncated)
    };
    let shifts = group_events_into_shifts(&events);
    let on_call_hours = inputs
        .covers_only_active_hours
        .then(|| on_call_hours_around(&inputs.layers, now));
    let (status, gaps) = coverage_state(
        inputs.layer_count,
        inputs.assigned_user_count,
        &shifts,
        now,
        window_end,
        on_call_hours.as_deref(),
    );
    schedule_reason(status, &gaps, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schedule_math::{
        DailyRestriction, LayerConfig, RestrictionTimes, RestrictionType, RotationInterval,
        RotationUnit, WallClockTime,
    };
    use chrono::TimeZone;

    fn at(hour: u32, minute: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 14, hour, minute, 0)
            .single()
            .unwrap_or(DateTime::<Utc>::MIN_UTC)
    }

    fn event(user: &str, from: DateTime<Utc>, until: DateTime<Utc>) -> ScheduleEvent {
        ScheduleEvent {
            user_id: user.to_string(),
            starts_at: from,
            ends_at: until,
            priority: 1,
            layer_id: "layer".to_string(),
            rotation_turn_index: 0,
            rotation_period_starts_at_ms: 0,
            override_meta: None,
        }
    }

    #[test]
    fn one_persons_touching_segments_are_one_shift() {
        let shifts = group_events_into_shifts(&[
            event("a", at(0, 0), at(1, 0)),
            event("a", at(1, 0) + Duration::seconds(1), at(2, 0)),
            event("b", at(2, 0), at(3, 0)),
            event("a", at(3, 0), at(4, 0)),
        ]);
        assert_eq!(
            shifts
                .iter()
                .map(|shift| (shift.user_id.as_str(), shift.start, shift.end))
                .collect::<Vec<_>>(),
            vec![
                ("a", at(0, 0), at(2, 0)),
                ("b", at(2, 0), at(3, 0)),
                ("a", at(3, 0), at(4, 0)),
            ]
        );
    }

    #[test]
    fn a_gap_is_said_before_the_first_shift_and_between_shifts_but_not_after_the_last() {
        let shifts = group_events_into_shifts(&[
            event("a", at(1, 0), at(2, 0)),
            event("b", at(3, 0), at(4, 0)),
        ]);
        assert_eq!(
            coverage_gaps(&shifts, at(0, 0), at(6, 0), 5),
            vec![(at(0, 0), at(1, 0)), (at(2, 0), at(3, 0))]
        );
        // A hole of a second, as layers leave between segments, is no gap.
        let seam = group_events_into_shifts(&[
            event("a", at(0, 0), at(1, 0)),
            event("b", at(1, 0) + Duration::seconds(1), at(4, 0)),
        ]);
        assert!(coverage_gaps(&seam, at(0, 0), at(6, 0), 5).is_empty());
    }

    #[test]
    fn the_status_is_read_from_the_rotations_the_people_and_the_shift_now() {
        let covered = [Shift {
            user_id: "a".to_string(),
            start: at(0, 0),
            end: at(5, 0),
        }];
        assert_eq!(
            coverage_state(0, 0, &[], at(1, 0), at(6, 0), None).0,
            CoverageStatus::NoLayers
        );
        assert_eq!(
            coverage_state(1, 0, &[], at(1, 0), at(6, 0), None).0,
            CoverageStatus::NoUsers
        );
        assert_eq!(
            coverage_state(1, 1, &[], at(1, 0), at(6, 0), None).0,
            CoverageStatus::UncoveredNow
        );
        assert_eq!(
            coverage_state(1, 1, &covered, at(1, 0), at(6, 0), None).0,
            CoverageStatus::Covered
        );
        // Outside on-call hours that begin later, nobody on call is off hours.
        let hours = [(at(9, 0), at(17, 0))];
        assert_eq!(
            coverage_state(1, 1, &[], at(1, 0), at(6, 0), Some(&hours)).0,
            CoverageStatus::OffHours
        );
        // Inside them it is nobody now.
        assert_eq!(
            coverage_state(1, 1, &[], at(10, 0), at(12, 0), Some(&hours)).0,
            CoverageStatus::UncoveredNow
        );
    }

    #[test]
    fn gaps_of_a_schedule_of_on_call_hours_are_only_those_within_them() {
        let shifts = [Shift {
            user_id: "a".to_string(),
            start: at(9, 0),
            end: at(12, 0),
        }];
        let hours = [(at(9, 0), at(17, 0))];
        let (status, gaps) = coverage_state(1, 1, &shifts, at(8, 0), at(20, 0), Some(&hours));
        assert_eq!(status, CoverageStatus::OffHours);
        // The hole before nine is outside on-call hours; after noon nobody is on call until
        // the window ends, which is not a gap.
        assert!(gaps.is_empty());
        let later = [
            shifts[0].clone(),
            Shift {
                user_id: "b".to_string(),
                start: at(14, 0),
                end: at(17, 0),
            },
        ];
        let (_, gaps) = coverage_state(1, 1, &later, at(8, 0), at(20, 0), Some(&hours));
        assert_eq!(gaps, vec![(at(12, 0), at(14, 0))]);
    }

    /// Ana alone is on call from 08:00 to 16:00 each day, and away for two days from 09:00.
    #[test]
    fn nobody_on_call_is_said_while_the_hours_run_and_a_gap_ahead_outside_them() {
        let layer = LayerInput {
            layer_id: "office".to_string(),
            priority: 1,
            users: vec!["ana".to_string()],
            config: LayerConfig {
                start_date_time_of_layer: at(0, 0) - Duration::days(7),
                hand_off_time: at(0, 0) - Duration::days(7),
                rotation: RotationInterval::new(RotationUnit::Week, 1),
                restriction_times: RestrictionTimes {
                    restriction_type: RestrictionType::Daily,
                    day_restriction_times: Some(DailyRestriction {
                        start_time: WallClockTime::new(8, 0, 0),
                        end_time: WallClockTime::new(16, 0, 0),
                    }),
                    weekly_restriction_times: Vec::new(),
                },
                timezone: Some("UTC".to_string()),
            },
            holidays: Vec::new(),
        };
        let inputs = ScheduleInputs {
            schedule_id: "primary".to_string(),
            layers: vec![layer],
            layer_count: 1,
            assigned_user_count: 1,
            user_ids: vec!["ana".to_string()],
            covers_only_active_hours: true,
            base_policy_id: None,
        };
        let mut away = [UserOverrideRecord {
            override_user_id: "ana".to_string(),
            route_alerts_to_user_id: None,
            on_call_duty_policy_id: None,
            on_call_duty_policy_schedule_id: None,
            starts_at: at(9, 0),
            ends_at: at(9, 0) + Duration::days(2),
            cover_is_no_member: false,
        }];
        assert_eq!(
            schedule_reason_over_week(&inputs, &away, at(10, 0)),
            (Some(ScheduleReason::NobodyNow), None)
        );
        assert_eq!(
            schedule_reason_over_week(&inputs, &away, at(20, 0)),
            (
                Some(ScheduleReason::GapAhead),
                Some("2026-12-15T08:00:00.000Z".to_string())
            )
        );
        assert_eq!(
            schedule_reason_over_week(&inputs, &[], at(20, 0)),
            (None, None)
        );

        // Away from this schedule alone, there is nobody here; from another one, she is here.
        for (schedule, reason) in [
            ("primary", Some(ScheduleReason::NobodyNow)),
            ("secondary", None),
        ] {
            away[0].on_call_duty_policy_schedule_id = Some(schedule.to_string());
            assert_eq!(
                schedule_reason_over_week(&inputs, &away, at(10, 0)),
                (reason, None),
                "{schedule}"
            );
        }
    }

    #[test]
    fn a_reason_is_said_for_each_status() {
        assert_eq!(
            schedule_reason(CoverageStatus::NoLayers, &[], false),
            (Some(ScheduleReason::NoRotations), None)
        );
        assert_eq!(
            schedule_reason(CoverageStatus::NoUsers, &[], false),
            (Some(ScheduleReason::NobodyInRotations), None)
        );
        assert_eq!(
            schedule_reason(CoverageStatus::UncoveredNow, &[], false),
            (Some(ScheduleReason::NobodyNow), None)
        );
        assert_eq!(
            schedule_reason(CoverageStatus::Covered, &[], false),
            (None, None)
        );
        let gaps = [(at(2, 0), at(3, 0))];
        assert_eq!(
            schedule_reason(CoverageStatus::Covered, &gaps, false),
            (
                Some(ScheduleReason::GapAhead),
                Some("2026-12-14T02:00:00.000Z".to_string())
            )
        );
        // A simulation cut short says no gap.
        assert_eq!(
            schedule_reason(CoverageStatus::OffHours, &gaps, true),
            (None, None)
        );
    }
}
