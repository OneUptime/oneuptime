//! DST-safe recurring maintenance schedule calculation (`MaintenanceTemplateSchedule`,
//! `Recurring.getOccurrence`, `ScheduledMaintenanceService.getNextTimeToNotify`, `#14420`).
//!
//! Pure date/timezone arithmetic matching Node's `MaintenanceTemplateSchedule.ts` and
//! `Recurring.ts`:
//! - Days, weeks, months, and years step on whole calendar units of the template's IANA
//!   timezone wall clock (never drifting across DST transitions or short months).
//! - Month-end days clamp to the last day of shorter months (31 Jan -> 28/29 Feb -> 31 Mar).
//! - DST spring-forward skipped times move forward by the clock jump; fall-back ambiguous
//!   times take the first occurrence.
//! - Hours step as elapsed hours (`Duration::hours`).
//! - An occurrence whose times fall out of order due to a DST jump preserves the first
//!   event's lead time and duration from its `startsAt`.
//! - The schedule ends where the calendar does (`ou_tz::is_on_calendar`), however far its
//!   interval or its first event reaches: one job creates the events of every project, so no
//!   sum here may end in a panic.

use crate::schedule_math::local_time_in;
use chrono::{DateTime, Days, Duration, Months, NaiveDate, Utc};
use ou_tz::Tz;
use serde_json::Value;

/// Tolerance within which a stored `scheduleNextEventAt` matches a calendar occurrence (5 minutes).
pub const SAME_EVENT_TOLERANCE_MS: i64 = 5 * 60 * 1000;

/// Supported recurrence interval units matching `EventInterval.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecurrenceIntervalUnit {
    Hour,
    Day,
    Week,
    Month,
    Year,
}

/// Parsed `Recurring` interval (`intervalType` + `intervalCount >= 1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecurringInterval {
    pub unit: RecurrenceIntervalUnit,
    pub count: u32,
}

impl RecurringInterval {
    /// Parses a Node `Recurring` JSON object (either wrapped `{ "_type": "Recurring", "value": {...} }`
    /// or unwrapped `{ "intervalType": "Month", "intervalCount": 1 }`).
    pub fn from_json(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        let inner = if obj.get("_type").and_then(Value::as_str) == Some("Recurring") {
            obj.get("value")?.as_object()?
        } else {
            obj
        };
        let raw_unit = inner.get("intervalType")?.as_str()?.trim();
        let unit = match raw_unit.to_ascii_lowercase().as_str() {
            "hour" | "hours" => RecurrenceIntervalUnit::Hour,
            "day" | "days" => RecurrenceIntervalUnit::Day,
            "week" | "weeks" => RecurrenceIntervalUnit::Week,
            "month" | "months" => RecurrenceIntervalUnit::Month,
            "year" | "years" => RecurrenceIntervalUnit::Year,
            _ => return None,
        };
        let count_val = inner.get("intervalCount")?;
        let raw_count = extract_positive_int(count_val)?;
        let count = u32::try_from(raw_count.max(1)).ok()?;
        Some(Self { unit, count })
    }

    /// Steps `start` by `index` occurrences on `tz`'s wall clock (exact parity with
    /// `Recurring.getOccurrence`). None past the end of the calendar.
    pub fn occurrence(self, start: DateTime<Utc>, index: u32, tz: Tz) -> Option<DateTime<Utc>> {
        let total = u64::from(index).saturating_mul(u64::from(self.count));
        let moved = if index == 0 {
            start
        } else {
            match self.unit {
                RecurrenceIntervalUnit::Hour => {
                    let hours = Duration::try_hours(i64::try_from(total).ok()?)?;
                    start.checked_add_signed(hours)?
                }
                RecurrenceIntervalUnit::Day => {
                    on_wall_clock(start, tz, |date| add_days(date, total))?
                }
                RecurrenceIntervalUnit::Week => {
                    on_wall_clock(start, tz, |date| add_days(date, total.saturating_mul(7)))?
                }
                RecurrenceIntervalUnit::Month => {
                    on_wall_clock(start, tz, |date| add_months(date, total))?
                }
                RecurrenceIntervalUnit::Year => {
                    on_wall_clock(start, tz, |date| add_months(date, total.saturating_mul(12)))?
                }
            }
        };
        ou_tz::is_on_calendar(moved).then_some(moved)
    }

    /// Computes a past date (`getDateInThePast = true`) used by
    /// `ScheduledMaintenanceService.getNextTimeToNotify` (`sendSubscriberNotificationsOnBeforeTheEvent`).
    pub fn subtract_from(self, target: DateTime<Utc>) -> DateTime<Utc> {
        let unit = match self.unit {
            RecurrenceIntervalUnit::Hour => ou_model_hooks::report_schedule::IntervalType::Hour,
            RecurrenceIntervalUnit::Day => ou_model_hooks::report_schedule::IntervalType::Day,
            RecurrenceIntervalUnit::Week => ou_model_hooks::report_schedule::IntervalType::Week,
            RecurrenceIntervalUnit::Month => ou_model_hooks::report_schedule::IntervalType::Month,
            RecurrenceIntervalUnit::Year => ou_model_hooks::report_schedule::IntervalType::Year,
        };
        ou_model_hooks::report_schedule::subtract_recurring_from(target, unit, self.count)
    }
}

fn extract_positive_int(val: &Value) -> Option<i64> {
    match val {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f.floor() as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        Value::Object(map) => map.get("value").and_then(extract_positive_int),
        _ => None,
    }
}

fn add_days(date: NaiveDate, days: u64) -> Option<NaiveDate> {
    date.checked_add_days(Days::new(days))
}

fn add_months(date: NaiveDate, months: u64) -> Option<NaiveDate> {
    date.checked_add_months(Months::new(u32::try_from(months).ok()?))
}

/// `at` on the day `move_to` makes of its own in `tz`, at the same time of day there, with
/// `moment-timezone` semantics (`Tz::moment_of`). None for a day no date holds.
fn on_wall_clock(
    at: DateTime<Utc>,
    tz: Tz,
    move_to: impl FnOnce(NaiveDate) -> Option<NaiveDate>,
) -> Option<DateTime<Utc>> {
    let wall = local_time_in(tz, at)?;
    tz.try_moment_of(move_to(wall.date())?.and_time(wall.time()))
}

/// Resolves an IANA timezone string (falling back to UTC when unknown or empty).
pub fn parse_timezone(raw: Option<&str>) -> Tz {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<Tz>().ok())
        .unwrap_or(Tz::UTC)
}

/// Parsed recurring schedule of a `ScheduledMaintenanceTemplate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaintenanceTemplateSchedule {
    pub first_event_scheduled_at: DateTime<Utc>,
    pub first_event_starts_at: DateTime<Utc>,
    pub first_event_ends_at: DateTime<Utc>,
    pub recurring_interval: RecurringInterval,
    pub timezone: Tz,
}

/// Timestamps of one scheduled maintenance occurrence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaintenanceEventTimes {
    pub scheduled_at: DateTime<Utc>,
    pub starts_at: DateTime<Utc>,
    pub ends_at: DateTime<Utc>,
}

impl MaintenanceEventTimes {
    /// Whether the event's work is over at `now`. An event that ends before it starts, which a
    /// template from before #17755 may have, is over as it starts.
    fn is_over(&self, now: DateTime<Utc>) -> bool {
        self.ends_at.max(self.starts_at) <= now
    }
}

/// What the recurring job does for a template whose next time has come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DueMaintenanceEvent {
    /// The event to create now, where there is one.
    pub event: Option<MaintenanceEventTimes>,
    /// When the template creates the event after it, which may have come already; never where
    /// the calendar ends before that.
    pub next_event_at: Option<DateTime<Utc>>,
}

impl MaintenanceTemplateSchedule {
    /// Constructs a [`MaintenanceTemplateSchedule`] from stored template columns.
    pub fn from_fields(
        first_event_scheduled_at: DateTime<Utc>,
        first_event_starts_at: DateTime<Utc>,
        first_event_ends_at: DateTime<Utc>,
        recurring_interval_json: Option<&Value>,
        timezone: Option<&str>,
    ) -> Option<Self> {
        let recurring_interval = RecurringInterval::from_json(recurring_interval_json?)?;
        Some(Self {
            first_event_scheduled_at,
            first_event_starts_at,
            first_event_ends_at,
            recurring_interval,
            timezone: parse_timezone(timezone),
        })
    }

    /// Computes occurrence `index` (`0` = first event), preserving lead time and duration
    /// if a DST spring-forward jump pushes `scheduled_at` or `ends_at` out of order. None where it
    /// starts past the end of the calendar; work that goes on past it ends with the calendar.
    pub fn event_at(&self, index: u32) -> Option<MaintenanceEventTimes> {
        let moved = |first| {
            self.recurring_interval
                .occurrence(first, index, self.timezone)
        };
        let starts_at = moved(self.first_event_starts_at)?;
        let mut scheduled_at = moved(self.first_event_scheduled_at)?;
        let mut ends_at = moved(self.first_event_ends_at).unwrap_or_else(ou_tz::latest);

        let length = self.first_event_ends_at - self.first_event_starts_at;
        let lead = self.first_event_starts_at - self.first_event_scheduled_at;

        if length > Duration::zero() && ends_at <= starts_at {
            ends_at = ou_tz::later(starts_at, Some(length));
        }
        if lead > Duration::zero() && scheduled_at >= starts_at {
            scheduled_at = ou_tz::earlier(starts_at, Some(lead));
        }

        Some(MaintenanceEventTimes {
            scheduled_at,
            starts_at,
            ends_at,
        })
    }

    /// The index of the first event from `from` on that `is_it`, where every event after that one
    /// is as well; none where the calendar ends before.
    fn first_event_index(
        &self,
        from: u32,
        is_it: impl Fn(&MaintenanceEventTimes) -> bool,
    ) -> Option<u32> {
        // Past the calendar there is no event, so the one sought is not further on.
        let is_far_enough = |index| self.event_at(index).is_none_or(|event| is_it(&event));
        let is_event = |index: &u32| self.event_at(*index).is_some();
        if is_far_enough(from) {
            return Some(from).filter(is_event);
        }
        // Twice as far with each step, then halved: few steps, also across years of hours.
        let (mut before, mut step) = (from, 1u32);
        let mut found = loop {
            let ahead = before.checked_add(step)?;
            if is_far_enough(ahead) {
                break ahead;
            }
            before = ahead;
            step = step.saturating_mul(2);
        };
        while found - before > 1 {
            let middle = before + (found - before) / 2;
            if is_far_enough(middle) {
                found = middle;
            } else {
                before = middle;
            }
        }
        Some(found).filter(is_event)
    }

    /// When the schedule's first event after `now` is created.
    pub fn next_event_at(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let next = self.first_event_index(0, |event| event.scheduled_at > now)?;
        Some(self.event_at(next)?.scheduled_at)
    }

    /// The index of the event created nearest to `at`, the earlier on a tie.
    fn event_index_nearest(&self, at: DateTime<Utc>) -> u32 {
        let Some(next) = self.first_event_index(0, |event| event.scheduled_at > at) else {
            return 0;
        };
        let Some(previous) = next.checked_sub(1) else {
            return next;
        };
        let created = |index| self.event_at(index).map(|event| event.scheduled_at);
        match (created(previous), created(next)) {
            (Some(before), Some(after)) if at - before > after - at => next,
            _ => previous,
        }
    }

    /// The event `index`, and when the one after it is created.
    fn event_and_next(&self, index: u32) -> Option<(MaintenanceEventTimes, Option<DateTime<Utc>>)> {
        let event = self.event_at(index)?;
        let next = self.event_at(index.saturating_add(1));
        let next_event_at = next
            .map(|next| next.scheduled_at)
            .filter(|next| *next > event.scheduled_at);
        Some((event, next_event_at))
    }

    /// What the job does at `now` for a template whose next time, `due_at`, has come: it creates
    /// the first event from there on whose work is not over, once that one is due, and the
    /// template then waits for the event after it. So each event that can still be kept is
    /// created, however long no job ran.
    ///
    /// A template saved before it had a time zone may hold a time its old steps worked out, hours
    /// or days away from its event on the calendar. It stands for the event nearest to it: one
    /// still to come is created on its own day, and one that is due already at the time held,
    /// with the first event's distances from it (`MaintenanceTemplateSchedule.getDueEvent`).
    pub fn due_event(&self, due_at: DateTime<Utc>, now: DateTime<Utc>) -> DueMaintenanceEvent {
        let nearest = self.event_index_nearest(due_at);
        let Some((of_schedule, next_event_at)) = self.event_and_next(nearest) else {
            return DueMaintenanceEvent {
                event: None,
                next_event_at: None,
            };
        };
        let distance_ms = (of_schedule.scheduled_at - due_at).num_milliseconds().abs();
        if distance_ms > SAME_EVENT_TOLERANCE_MS && of_schedule.scheduled_at <= now {
            let from_due =
                |first| ou_tz::later(due_at, Some(first - self.first_event_scheduled_at));
            let held = MaintenanceEventTimes {
                scheduled_at: due_at,
                starts_at: from_due(self.first_event_starts_at),
                ends_at: from_due(self.first_event_ends_at),
            };
            if !held.is_over(now) {
                return DueMaintenanceEvent {
                    event: Some(held),
                    next_event_at,
                };
            }
        }
        let first = self.first_event_index(nearest, |event| !event.is_over(now));
        match first.and_then(|index| self.event_and_next(index)) {
            Some((event, next_event_at)) if event.scheduled_at <= now => DueMaintenanceEvent {
                event: Some(event),
                next_event_at,
            },
            still_to_come => DueMaintenanceEvent {
                event: None,
                next_event_at: still_to_come.map(|(event, _)| event.scheduled_at),
            },
        }
    }
}

pub use ou_model_hooks::report_schedule::next_subscriber_notification_before_event;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn utc(iso: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
        iso.parse()
    }

    #[test]
    fn monthly_schedule_clamps_month_end_and_recovers_day_31(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let schedule = MaintenanceTemplateSchedule {
            first_event_scheduled_at: utc("2026-01-31T01:00:00Z")?,
            first_event_starts_at: utc("2026-01-31T02:00:00Z")?,
            first_event_ends_at: utc("2026-01-31T04:00:00Z")?,
            recurring_interval: RecurringInterval {
                unit: RecurrenceIntervalUnit::Month,
                count: 1,
            },
            timezone: Tz::UTC,
        };
        let feb = schedule.event_at(1).ok_or("February")?;
        assert_eq!(feb.starts_at, utc("2026-02-28T02:00:00Z")?);
        assert_eq!(feb.ends_at, utc("2026-02-28T04:00:00Z")?);
        let mar = schedule.event_at(2).ok_or("March")?;
        assert_eq!(mar.starts_at, utc("2026-03-31T02:00:00Z")?);
        let apr = schedule.event_at(3).ok_or("April")?;
        assert_eq!(apr.starts_at, utc("2026-04-30T02:00:00Z")?);
        Ok(())
    }

    #[test]
    fn dst_daily_schedule_preserves_local_wall_clock_time() -> Result<(), Box<dyn std::error::Error>>
    {
        // America/New_York springs forward on 2026-03-08 (EST -05:00 -> EDT -04:00).
        let schedule = MaintenanceTemplateSchedule {
            first_event_scheduled_at: utc("2026-03-07T08:00:00Z")?, // 03:00 EST
            first_event_starts_at: utc("2026-03-07T09:00:00Z")?,    // 04:00 EST
            first_event_ends_at: utc("2026-03-07T10:00:00Z")?,      // 05:00 EST
            recurring_interval: RecurringInterval {
                unit: RecurrenceIntervalUnit::Day,
                count: 1,
            },
            timezone: parse_timezone(Some("America/New_York")),
        };
        let next_day = schedule.event_at(1).ok_or("the next day")?;
        // 04:00 EDT = 08:00 UTC (kept wall clock 04:00 local!).
        assert_eq!(next_day.starts_at, utc("2026-03-08T08:00:00Z")?);
        assert_eq!(next_day.ends_at, utc("2026-03-08T09:00:00Z")?);
        Ok(())
    }

    #[test]
    fn subscriber_before_event_reminders_pick_earliest_future_time(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let starts = utc("2026-06-10T12:00:00Z")?;
        let now = utc("2026-06-09T00:00:00Z")?;
        let raw = json!([
            {"_type": "Recurring", "value": {"intervalType": "Day", "intervalCount": {"_type": "PositiveNumber", "value": 7}}},
            {"_type": "Recurring", "value": {"intervalType": "Day", "intervalCount": {"_type": "PositiveNumber", "value": 1}}},
            {"intervalType": "Hour", "intervalCount": 2}
        ]);
        // 7 days before (June 3) is in the past; 1 day before (June 9 12:00) is earlier than 2 hours before (June 10 10:00).
        let next = next_subscriber_notification_before_event(starts, Some(&raw), now);
        assert_eq!(next, Some(utc("2026-06-09T12:00:00Z")?));
        Ok(())
    }

    /// Goes from event to event as the job does: when each it creates at `now` starts, and the
    /// time the template then waits for.
    fn starts_created(
        schedule: &MaintenanceTemplateSchedule,
        due_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> (Vec<DateTime<Utc>>, Option<DateTime<Utc>>) {
        let (mut starts, mut next) = (Vec::new(), Some(due_at));
        while let Some(due_at) = next.filter(|at| *at <= now) {
            let due = schedule.due_event(due_at, now);
            starts.extend(due.event.map(|event| event.starts_at));
            next = due.next_event_at;
        }
        (starts, next)
    }

    #[test]
    fn after_a_time_off_each_event_whose_work_is_still_to_come_is_created(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Every day from 02:00 to 04:00, planned three days ahead.
        let schedule = MaintenanceTemplateSchedule {
            first_event_scheduled_at: utc("2026-06-01T01:00:00Z")?,
            first_event_starts_at: utc("2026-06-04T02:00:00Z")?,
            first_event_ends_at: utc("2026-06-04T04:00:00Z")?,
            recurring_interval: RecurringInterval {
                unit: RecurrenceIntervalUnit::Day,
                count: 1,
            },
            timezone: Tz::UTC,
        };
        let due_at = utc("2026-06-02T01:00:00Z")?;

        // On time, the one event that is due.
        let on_time = starts_created(&schedule, due_at, utc("2026-06-02T01:00:30Z")?);
        let next = Some(utc("2026-06-03T01:00:00Z")?);
        assert_eq!(on_time, (vec![utc("2026-06-05T02:00:00Z")?], next));

        // Eight days later, in the middle of the work of 10 June: that of the 5th to the 9th is
        // over, and the event of the 13th was due this morning.
        let late = starts_created(&schedule, due_at, utc("2026-06-10T03:00:00Z")?);
        let starts = vec![
            utc("2026-06-10T02:00:00Z")?,
            utc("2026-06-11T02:00:00Z")?,
            utc("2026-06-12T02:00:00Z")?,
            utc("2026-06-13T02:00:00Z")?,
        ];
        assert_eq!(late, (starts, Some(utc("2026-06-11T01:00:00Z")?)));

        // Work that is over as the job comes to it is not planned any more.
        let over = starts_created(&schedule, due_at, utc("2026-06-10T04:00:00Z")?);
        assert_eq!(over.0.first(), Some(&utc("2026-06-11T02:00:00Z")?));
        Ok(())
    }

    #[test]
    fn a_time_that_is_none_of_the_schedule_stands_for_the_event_nearest_to_it(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Every day from 02:00 to 04:00, created at 01:00.
        let schedule = MaintenanceTemplateSchedule {
            first_event_scheduled_at: utc("2026-06-01T01:00:00Z")?,
            first_event_starts_at: utc("2026-06-01T02:00:00Z")?,
            first_event_ends_at: utc("2026-06-01T04:00:00Z")?,
            recurring_interval: RecurringInterval {
                unit: RecurrenceIntervalUnit::Day,
                count: 1,
            },
            timezone: Tz::UTC,
        };
        let tomorrow = Some(utc("2026-06-06T01:00:00Z")?);

        // Two hours after its event: created then, once.
        let held = utc("2026-06-05T03:00:00Z")?;
        let created = starts_created(&schedule, held, held);
        assert_eq!(created, (vec![utc("2026-06-05T04:00:00Z")?], tomorrow));

        // Two hours before its event: created on its own time.
        let held = utc("2026-06-04T23:00:00Z")?;
        let created = starts_created(&schedule, held, held);
        assert_eq!(created, (Vec::new(), Some(utc("2026-06-05T01:00:00Z")?)));

        // Found when the work planned from the time held is over, and the event's own is not.
        let created = starts_created(&schedule, held, utc("2026-06-05T03:00:00Z")?);
        assert_eq!(created, (vec![utc("2026-06-05T02:00:00Z")?], tomorrow));
        Ok(())
    }

    #[test]
    fn a_schedule_whose_next_event_is_beyond_the_calendar_has_one_event(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let at = utc("2026-06-01T01:00:00Z")?;
        let schedule = MaintenanceTemplateSchedule {
            first_event_scheduled_at: at,
            first_event_starts_at: utc("2026-06-01T02:00:00Z")?,
            first_event_ends_at: utc("2026-06-01T04:00:00Z")?,
            recurring_interval: RecurringInterval {
                unit: RecurrenceIntervalUnit::Year,
                count: u32::MAX,
            },
            timezone: Tz::UTC,
        };
        assert_eq!(schedule.next_event_at(at - Duration::hours(1)), Some(at));
        let created = starts_created(&schedule, at, at);
        assert_eq!(created, (vec![utc("2026-06-01T02:00:00Z")?], None));
        assert_eq!(schedule.next_event_at(at), None);
        Ok(())
    }

    /// One event after the other, of a schedule in UTC or in a zone east or west of it.
    fn every(
        (unit, count): (RecurrenceIntervalUnit, u32),
        [scheduled, starts, ends]: [&str; 3],
        timezone: &str,
    ) -> Result<MaintenanceTemplateSchedule, chrono::ParseError> {
        Ok(MaintenanceTemplateSchedule {
            first_event_scheduled_at: utc(scheduled)?,
            first_event_starts_at: utc(starts)?,
            first_event_ends_at: utc(ends)?,
            recurring_interval: RecurringInterval { unit, count },
            timezone: parse_timezone(Some(timezone)),
        })
    }

    #[test]
    fn a_schedule_ends_where_an_event_would_start_past_the_calendar(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Three years of work, the next of which would start on a date and end on none.
        let long = every(
            (RecurrenceIntervalUnit::Year, 260_113),
            [
                "2027-01-15T10:00:00Z",
                "2027-02-01T10:00:00Z",
                "2030-02-01T10:00:00Z",
            ],
            "UTC",
        )?;
        let at = long.first_event_scheduled_at;
        let created = starts_created(&long, at, at);
        assert_eq!(created, (vec![long.first_event_starts_at], None));
        assert_eq!(long.next_event_at(at), None);

        // Saved while any year a date can have was taken.
        let in_the_last_year = every(
            (RecurrenceIntervalUnit::Month, 8),
            [
                "+262142-04-10T10:00:00Z",
                "+262142-04-20T10:00:00Z",
                "+262142-05-05T10:00:00Z",
            ],
            "UTC",
        )?;
        let at = in_the_last_year.first_event_scheduled_at;
        assert_eq!(starts_created(&in_the_last_year, at, at), (vec![], None));
        let now = utc("2027-01-15T10:00:00Z")?;
        assert_eq!(in_the_last_year.next_event_at(now), None);
        Ok(())
    }

    #[test]
    fn work_that_goes_on_past_the_calendar_ends_with_it() -> Result<(), Box<dyn std::error::Error>>
    {
        let now = utc("2027-01-15T10:00:00Z")?;
        let february = utc("2027-02-01T10:00:00Z")?;
        for (ends, timezone, first_ends) in [
            // 31 December 9999, 23:59 in New York: what the Dashboard sends for "for ever".
            (
                "+10000-01-01T04:59:00Z",
                "America/New_York",
                utc("+10000-01-01T04:59:00Z")?,
            ),
            ("+262142-12-31T23:00:00Z", "Europe/Berlin", ou_tz::latest()),
        ] {
            let times = ["2027-01-15T10:00:00Z", "2027-02-01T10:00:00Z", ends];
            let schedule = every((RecurrenceIntervalUnit::Month, 1), times, timezone)?;
            let due = schedule.due_event(now, now);
            let event = due.event.ok_or("no event")?;
            assert_eq!((event.starts_at, event.ends_at), (february, first_ends));
            let next = due.next_event_at.ok_or("no event after it")?;
            assert_eq!(next, utc("2027-02-15T10:00:00Z")?);
            let event = schedule
                .due_event(next, next)
                .event
                .ok_or("no next event")?;
            assert_eq!(event.starts_at, utc("2027-03-01T10:00:00Z")?);
            assert_eq!(event.ends_at, ou_tz::latest());

            // A time that is none of the schedule: the event keeps its distances from it.
            let held = now + Duration::hours(2);
            let event = schedule.due_event(held, held).event.ok_or("none held")?;
            assert_eq!(event.starts_at, february + Duration::hours(2));
            assert_eq!(event.ends_at, ou_tz::latest());
        }
        Ok(())
    }

    #[test]
    fn an_interval_longer_than_the_calendar_makes_no_time_to_come(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let at = utc("2026-12-17T10:00:00Z")?;
        for unit in [
            RecurrenceIntervalUnit::Hour,
            RecurrenceIntervalUnit::Day,
            RecurrenceIntervalUnit::Week,
            RecurrenceIntervalUnit::Month,
            RecurrenceIntervalUnit::Year,
        ] {
            let interval = RecurringInterval {
                unit,
                count: u32::MAX,
            };
            assert!(interval.subtract_from(at) <= at, "{unit:?}");
            for index in [1, u32::MAX] {
                assert_eq!(interval.occurrence(at, index, Tz::UTC), None, "{unit:?}");
            }
        }
        Ok(())
    }

    /// A recurring maintenance event at 02:15 in `Australia/Lord_Howe` (30-minute spring jump)
    /// moves by 30 minutes to 02:45 +11:00 (`2027-10-02T15:45:00Z`), not an hour to 03:15 (#21657).
    #[test]
    fn recurring_event_in_lord_howe_30_minute_gap_moves_by_exact_jump(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let tz: Tz = "Australia/Lord_Howe".parse()?;
        // 2026-10-03 02:15 +10:30 = 2026-10-02T15:45:00Z (day before Lord Howe's 2026-10-04 jump).
        // One year later is 2027-10-03 02:15, right inside the 2027-10-03 02:00->02:30 jump.
        let first = utc("2026-10-02T15:45:00Z")?;
        let schedule = MaintenanceTemplateSchedule {
            first_event_scheduled_at: first,
            first_event_starts_at: first + Duration::hours(1),
            first_event_ends_at: first + Duration::hours(2),
            recurring_interval: RecurringInterval {
                unit: RecurrenceIntervalUnit::Year,
                count: 1,
            },
            timezone: tz,
        };
        let next = schedule
            .next_event_at(first + Duration::hours(1))
            .ok_or("expected next event")?;
        assert_eq!(next, utc("2027-10-02T15:45:00Z")?);
        assert_eq!(
            next.with_timezone(&tz).format("%Y-%m-%d %H:%M").to_string(),
            "2027-10-03 02:45"
        );
        Ok(())
    }
}
