//! Who is on call in one schedule over a window, as the policies that page it see it: worked out
//! here for the schedule timeline, the calendar feeds, `/my-shifts` and the shift reminders alike
//! (Node's `OnCallDutyPolicyScheduleService.getResolvedShiftSegmentsForSchedules` and
//! `OnCallShiftMaterializer.diffPolicyVariant`).

use crate::schedule_math::{
    group_events_into_timeline_shifts, LayerInput, OverrideContext, ScheduleEvent,
    ScheduleResolution, SimulationCaps, TimelineShift, UserOverrideRecord,
};
use crate::setup_health::schedule::expansion_window;
use crate::state::StoredUserOverride;
use chrono::{DateTime, Utc};
use std::collections::HashSet;

/// The shifts of one schedule that overlap a window, each with its true start and end.
pub(crate) struct ResolvedShifts {
    /// The roster's: with the schedule's own overrides, those of the policy that pages it when it is
    /// the only one, and the global ones.
    pub(crate) roster: Vec<TimelineShift>,
    /// Those of each of several policies with overrides of its own, in the order they were given.
    pub(crate) by_policy: Vec<PolicyShifts>,
    /// The people the layers, the shifts and the overrides that took part name, in lower case.
    pub(crate) user_ids: HashSet<String>,
    /// The overrides that took part: the roster's, then each policy's own.
    pub(crate) participating: Vec<StoredUserOverride>,
    /// Whether working it out hit the engine's cap, so shifts may be missing.
    pub(crate) truncated: bool,
}

/// The shifts as one policy pages them.
pub(crate) struct PolicyShifts {
    /// The policy.
    pub(crate) policy_id: String,
    /// Every one.
    pub(crate) all: Vec<TimelineShift>,
    /// Those during which it pages somebody else than the roster has on call, each with who that is
    /// ([`differing_shifts`]).
    pub(crate) shifts: Vec<(TimelineShift, String)>,
}

/// Works out who is on call in the schedule `schedule_id` with `layers`, paged by the policies
/// `policy_ids`, over `[window_start, window_end)`. `overrides` are the project's.
pub(crate) fn resolve_shifts(
    schedule_id: &str,
    layers: &[LayerInput],
    overrides: &[StoredUserOverride],
    policy_ids: &[String],
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
) -> ResolvedShifts {
    let schedule_users: HashSet<String> = layers
        .iter()
        .flat_map(|layer| &layer.users)
        .map(|user| user.to_ascii_lowercase())
        .collect();
    // The roster's context: the schedule, and the one policy it is attached to, when there is one.
    let only_policy = match policy_ids {
        [only] => Some(only.as_str()),
        _ => None,
    };
    let (expansion_start, expansion_end) = if layers.is_empty() {
        (window_start, window_end)
    } else {
        expansion_window(layers, window_start, window_end)
    };
    let context = OverrideContext::in_schedule(schedule_id);
    let in_context = |policy: Option<&str>| {
        overrides_in_context(
            overrides,
            &schedule_users,
            expansion_start,
            expansion_end,
            context.for_policy(policy),
        )
    };
    let resolve = |overrides: &[UserOverrideRecord], policy: Option<&str>| {
        ScheduleResolution::resolve(
            layers,
            overrides,
            context.for_policy(policy),
            expansion_start,
            expansion_end,
            SimulationCaps::calendar_feed(),
        )
    };

    let roster_rows = in_context(only_policy);
    let roster_overrides = records_of(&roster_rows);
    let mut participating: Vec<StoredUserOverride> = roster_rows.into_iter().cloned().collect();
    let resolution = resolve(&roster_overrides, only_policy);
    let mut truncated = resolution.truncated;
    let segments = overlapping(resolution.events, window_start, window_end);
    let mut user_ids = schedule_users.clone();
    note_people(&mut user_ids, &segments, &roster_overrides);
    let mut roster = group_events_into_timeline_shifts(&segments);

    let mut by_policy = Vec::new();
    if policy_ids.len() >= 2 {
        for policy in policy_ids {
            let own_rows: Vec<&StoredUserOverride> = in_context(Some(policy))
                .into_iter()
                .filter(|item| item.record.policy_id().is_some())
                .collect();
            if own_rows.is_empty() {
                continue;
            }
            let own = records_of(&own_rows);
            participating.extend(own_rows.into_iter().cloned());
            let with_own: Vec<UserOverrideRecord> =
                own.iter().chain(&roster_overrides).cloned().collect();
            let resolution = resolve(&with_own, Some(policy));
            truncated = truncated || resolution.truncated;
            let segments = overlapping(resolution.events, window_start, window_end);
            note_people(&mut user_ids, &segments, &own);
            let all = group_events_into_timeline_shifts(&segments);
            by_policy.push(PolicyShifts {
                policy_id: policy.clone(),
                shifts: differing_shifts(&roster, all.clone()),
                all,
            });
        }
    }

    for shift in &mut roster {
        name_override_policy(shift, &participating, None);
    }
    for policy in &mut by_policy {
        let differing = policy.shifts.iter_mut().map(|(shift, _)| shift);
        for shift in differing.chain(&mut policy.all) {
            name_override_policy(shift, &participating, Some(&policy.policy_id));
        }
    }
    ResolvedShifts {
        roster,
        by_policy,
        user_ids,
        participating,
        truncated,
    }
}

/// Adds the people that `segments` and `overrides` name to `user_ids`.
fn note_people(
    user_ids: &mut HashSet<String>,
    segments: &[ScheduleEvent],
    overrides: &[UserOverrideRecord],
) {
    for segment in segments {
        user_ids.insert(segment.user_id.to_ascii_lowercase());
    }
    for item in overrides {
        user_ids.insert(item.override_user_id.to_ascii_lowercase());
        if let Some(substitute) = item.route_alerts_to_user_id.as_deref() {
            user_ids.insert(substitute.to_ascii_lowercase());
        }
    }
}

/// The overrides that bear on a schedule over its expansion (`selectOverridesForSchedule`):
/// of its people, overlapping it, and counting in `context`.
fn overrides_in_context<'a>(
    overrides: &'a [StoredUserOverride],
    schedule_users: &HashSet<String>,
    expansion_start: DateTime<Utc>,
    expansion_end: DateTime<Utc>,
    context: OverrideContext<'_>,
) -> Vec<&'a StoredUserOverride> {
    overrides
        .iter()
        .filter(|item| {
            item.record.starts_at <= expansion_end && item.record.ends_at >= expansion_start
        })
        .filter(|item| schedule_users.contains(&item.record.override_user_id.to_ascii_lowercase()))
        .filter(|item| item.record.applies_in(context))
        .collect()
}

/// The records of `rows`, as the resolution reads them.
fn records_of(rows: &[&StoredUserOverride]) -> Vec<UserOverrideRecord> {
    rows.iter().map(|item| item.record.clone()).collect()
}

/// The segments of a resolution that overlap `[window_start, window_end)`, unclipped
/// (`filterEventsOverlappingWindow`).
fn overlapping(
    events: Vec<ScheduleEvent>,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
) -> Vec<ScheduleEvent> {
    events
        .into_iter()
        .filter(|event| event.starts_at < window_end && event.ends_at > window_start)
        .collect()
}

/// The shifts of a policy during which it pages somebody else than the roster has on call
/// (`diffPolicyVariant`), each with who that is (`globalUserId`): the first roster shift
/// overlapping it of somebody else, else the person its override puts aside, else its own. A
/// shift the same person holds throughout in the roster is dropped.
fn differing_shifts(
    roster: &[TimelineShift],
    of_policy: Vec<TimelineShift>,
) -> Vec<(TimelineShift, String)> {
    of_policy
        .into_iter()
        .filter_map(|shift| {
            let mut overlapping = roster
                .iter()
                .filter(|other| other.start < shift.end && other.end > shift.start)
                .peekable();
            let overlaps = overlapping.peek().is_some();
            let differing = overlapping
                .find(|other| !other.user_id.eq_ignore_ascii_case(&shift.user_id))
                .map(|other| other.user_id.clone());
            if overlaps && differing.is_none() {
                return None;
            }
            let roster_user_id = differing
                .filter(|user| !user.is_empty())
                .or_else(|| {
                    shift
                        .override_meta
                        .as_ref()
                        .map(|meta| meta.original_user_id.clone())
                        .filter(|user| !user.is_empty())
                })
                .unwrap_or_else(|| shift.user_id.clone())
                .to_ascii_lowercase();
            Some((shift, roster_user_id))
        })
        .collect()
}

/// Has a shift that covers for somebody name the policy its override is for
/// (`findOverridePolicyId`): of the overrides that took part with the same two people and the
/// same times, the one for `preferred` (the policy whose shift it is), else none when one of them
/// is global, else the first one's. A skip names nobody to match its override by: its shift names
/// the policy already. One on the schedule comes before all of these, and its shift names it.
fn name_override_policy(
    shift: &mut TimelineShift,
    participating: &[StoredUserOverride],
    preferred: Option<&str>,
) {
    let (start, end) = (shift.start, shift.end);
    let Some(meta) = shift
        .override_meta
        .as_mut()
        .filter(|meta| !meta.is_skip && meta.on_call_duty_policy_schedule_id.is_none())
    else {
        return;
    };
    let starts_at = meta.override_starts_at.unwrap_or(start);
    let ends_at = meta.override_ends_at.unwrap_or(end);
    let matches: Vec<&UserOverrideRecord> = participating
        .iter()
        .map(|item| &item.record)
        .filter(|record| {
            record.schedule_id().is_none()
                && record
                    .override_user_id
                    .eq_ignore_ascii_case(&meta.original_user_id)
                && record
                    .route_alerts_to_user_id
                    .as_deref()
                    .is_some_and(|substitute| substitute.eq_ignore_ascii_case(&shift.user_id))
                && record.starts_at == starts_at
                && record.ends_at == ends_at
        })
        .collect();
    let of_preferred = preferred.and_then(|policy| {
        matches
            .iter()
            .filter_map(|record| record.policy_id())
            .find(|scope| scope.eq_ignore_ascii_case(policy))
    });
    let is_global = matches.iter().any(|record| record.policy_id().is_none());
    meta.on_call_duty_policy_id = of_preferred
        .or_else(|| {
            matches
                .first()
                .filter(|_| !is_global)
                .and_then(|record| record.policy_id())
        })
        .map(str::to_string);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schedule_math::{LayerConfig, RestrictionTimes, RotationInterval, RotationUnit};
    use chrono::Duration;

    fn day(day: i64) -> DateTime<Utc> {
        DateTime::UNIX_EPOCH + Duration::days(day)
    }

    /// The layer in which Ana takes every turn.
    fn ana_alone() -> LayerInput {
        LayerInput {
            layer_id: "layer".to_string(),
            priority: 1,
            users: vec!["ana".to_string()],
            config: LayerConfig {
                start_date_time_of_layer: day(100),
                hand_off_time: day(100),
                rotation: RotationInterval::new(RotationUnit::Day, 1),
                restriction_times: RestrictionTimes::default(),
                timezone: Some("UTC".to_string()),
            },
            holidays: Vec::new(),
        }
    }

    /// Ana away for the year, on `schedule` or on `policy` or, naming neither, everywhere.
    fn away(
        (schedule, policy): (Option<&str>, Option<&str>),
        cover: Option<&str>,
    ) -> StoredUserOverride {
        StoredUserOverride {
            id: schedule.or(policy).unwrap_or("project").to_string(),
            project_id: "project".to_string(),
            record: UserOverrideRecord {
                override_user_id: "ana".to_string(),
                route_alerts_to_user_id: cover.map(str::to_string),
                on_call_duty_policy_id: policy.map(str::to_string),
                on_call_duty_policy_schedule_id: schedule.map(str::to_string),
                starts_at: day(0),
                ends_at: day(365),
                cover_is_no_member: false,
            },
        }
    }

    /// Who is on call through each policy that has shifts of its own.
    fn on_call_by_policy(resolved: &ResolvedShifts) -> Vec<(&str, Vec<&str>)> {
        let on_call = resolved.by_policy.iter().map(|of_policy| {
            let people = of_policy.all.iter().map(|shift| shift.user_id.as_str());
            let mut people: Vec<&str> = people.collect();
            people.dedup();
            (of_policy.policy_id.as_str(), people)
        });
        on_call.collect()
    }

    /// Ana takes every turn, and is away for the year. On Payments alone Ben covers for her.
    #[test]
    fn a_policy_has_its_cover_on_call_in_a_schedule_that_has_nobody() {
        let on_payments = (None, Some("payments"));
        let overrides = [away((None, None), None), away(on_payments, Some("ben"))];
        let policies = ["payments", "search"].map(str::to_string);
        let resolved = resolve_shifts(
            "nights",
            &[ana_alone()],
            &overrides,
            &policies,
            day(120),
            day(122),
        );
        assert!(resolved.roster.is_empty());
        assert_eq!(on_call_by_policy(&resolved), [("payments", vec!["ben"])]);
        // The calendars and the schedule show all of these beside the schedule's own.
        let shown = resolved.by_policy.iter().flat_map(|of| &of.shifts);
        let shown: Vec<&TimelineShift> = shown.map(|(shift, _)| shift).collect();
        let all = resolved.by_policy.iter().flat_map(|of| &of.all);
        assert_eq!(shown, all.collect::<Vec<_>>());
    }

    /// An override on the schedule is the schedule's own: whoever covers has its shifts for every
    /// policy that pages through it, before what a policy or the whole project says, and not one
    /// of another schedule's.
    #[test]
    fn a_schedules_override_is_on_call_for_every_policy_that_pages_it() {
        let overrides = [
            away((None, None), Some("dan")),
            away((None, Some("payments")), Some("ben")),
            away((Some("nights"), None), Some("cat")),
        ];
        let policies = ["payments", "search"].map(str::to_string);
        let of = |schedule: &str| {
            resolve_shifts(
                schedule,
                &[ana_alone()],
                &overrides,
                &policies,
                day(120),
                day(122),
            )
        };
        let on_roster = |resolved: &ResolvedShifts| {
            let mut people: Vec<String> = resolved
                .roster
                .iter()
                .map(|shift| shift.user_id.clone())
                .collect();
            people.dedup();
            people
        };
        let nights = of("nights");
        assert_eq!(on_roster(&nights), ["cat"]);
        // Payments has an override of its own, and pages Cat all the same: nothing to tell apart.
        assert_eq!(on_call_by_policy(&nights), [("payments", vec!["cat"])]);
        assert!(nights.by_policy.iter().all(|of| of.shifts.is_empty()));
        // What put Ana aside is the schedule's, not Payments' nor the project's.
        for shift in &nights.roster {
            let meta = shift.override_meta.as_ref();
            assert_eq!(
                meta.map(|meta| (
                    meta.on_call_duty_policy_schedule_id.as_deref(),
                    meta.on_call_duty_policy_id.as_deref()
                )),
                Some((Some("nights"), None))
            );
        }
        // On another schedule it is not there, and Payments' own is used before the project's.
        let days = of("days");
        assert_eq!(on_roster(&days), ["dan"]);
        assert_eq!(on_call_by_policy(&days), [("payments", vec!["ben"])]);
        assert!(days.by_policy.iter().all(|of| !of.shifts.is_empty()));
    }
}
