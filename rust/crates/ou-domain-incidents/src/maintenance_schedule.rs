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

use chrono::{DateTime, Days, Duration, LocalResult, Months, NaiveDateTime, Offset, TimeZone, Utc};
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
    /// `Recurring.getOccurrence`).
    pub fn occurrence(self, start: DateTime<Utc>, index: u32, tz: Tz) -> DateTime<Utc> {
        if index == 0 {
            return start;
        }
        let total = u64::from(index).saturating_mul(u64::from(self.count));
        match self.unit {
            RecurrenceIntervalUnit::Hour => ou_tz::later(
                start,
                i64::try_from(total).ok().and_then(Duration::try_hours),
            ),
            RecurrenceIntervalUnit::Day => {
                let wall = start.with_timezone(&tz).naive_local();
                let next_date = wall
                    .date()
                    .checked_add_days(Days::new(total))
                    .unwrap_or(wall.date());
                resolve_wall_clock(next_date.and_time(wall.time()), tz)
            }
            RecurrenceIntervalUnit::Week => {
                let wall = start.with_timezone(&tz).naive_local();
                let next_date = wall
                    .date()
                    .checked_add_days(Days::new(total.saturating_mul(7)))
                    .unwrap_or(wall.date());
                resolve_wall_clock(next_date.and_time(wall.time()), tz)
            }
            RecurrenceIntervalUnit::Month => {
                let wall = start.with_timezone(&tz).naive_local();
                let months = u32::try_from(total).unwrap_or(u32::MAX);
                let next_date = wall
                    .date()
                    .checked_add_months(Months::new(months))
                    .unwrap_or(wall.date());
                resolve_wall_clock(next_date.and_time(wall.time()), tz)
            }
            RecurrenceIntervalUnit::Year => {
                let wall = start.with_timezone(&tz).naive_local();
                let months = u32::try_from(total.saturating_mul(12)).unwrap_or(u32::MAX);
                let next_date = wall
                    .date()
                    .checked_add_months(Months::new(months))
                    .unwrap_or(wall.date());
                resolve_wall_clock(next_date.and_time(wall.time()), tz)
            }
        }
    }

    /// Computes a past date (`getDateInThePast = true`) used by
    /// `ScheduledMaintenanceService.getNextTimeToNotify` (`sendSubscriberNotificationsOnBeforeTheEvent`).
    pub fn subtract_from(self, target: DateTime<Utc>) -> DateTime<Utc> {
        let n = i64::from(self.count);
        match self.unit {
            RecurrenceIntervalUnit::Hour => ou_tz::earlier(target, Duration::try_hours(n)),
            RecurrenceIntervalUnit::Day => ou_tz::earlier(target, Duration::try_days(n)),
            RecurrenceIntervalUnit::Week => ou_tz::earlier(target, Duration::try_weeks(n)),
            RecurrenceIntervalUnit::Month => {
                let naive = target.naive_utc();
                let date = naive
                    .date()
                    .checked_sub_months(Months::new(self.count))
                    .unwrap_or(naive.date());
                date.and_time(naive.time()).and_utc()
            }
            RecurrenceIntervalUnit::Year => {
                let naive = target.naive_utc();
                let date = naive
                    .date()
                    .checked_sub_months(Months::new(self.count.saturating_mul(12)))
                    .unwrap_or(naive.date());
                date.and_time(naive.time()).and_utc()
            }
        }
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

/// Resolves a local wall-clock timestamp in `tz` with `moment-timezone` semantics:
/// - Single mapping -> that instant.
/// - Ambiguous (fall-back) -> earliest instant.
/// - Non-existent (spring-forward gap) -> shifted forward by the DST jump size.
fn resolve_wall_clock(naive: NaiveDateTime, tz: Tz) -> DateTime<Utc> {
    match tz.from_local_datetime(&naive) {
        LocalResult::Single(dt) => dt.with_timezone(&Utc),
        LocalResult::Ambiguous(first, _) => first.with_timezone(&Utc),
        LocalResult::None => {
            // Find the transition jump around the gap by comparing offsets 3 hours before & after.
            let before_utc = (naive - Duration::hours(3)).and_utc();
            let after_utc = (naive + Duration::hours(3)).and_utc();
            let off_before = tz.offset_from_utc_datetime(&before_utc.naive_utc());
            let off_after = tz.offset_from_utc_datetime(&after_utc.naive_utc());
            let jump_secs =
                (off_after.fix().local_minus_utc() - off_before.fix().local_minus_utc()).max(3600);
            let shifted = naive + Duration::seconds(i64::from(jump_secs));
            match tz.from_local_datetime(&shifted) {
                LocalResult::Single(dt) => dt.with_timezone(&Utc),
                LocalResult::Ambiguous(first, _) => first.with_timezone(&Utc),
                LocalResult::None => (naive + Duration::hours(1)).and_utc(),
            }
        }
    }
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
    /// if a DST spring-forward jump pushes `scheduled_at` or `ends_at` out of order.
    pub fn event_at(&self, index: u32) -> MaintenanceEventTimes {
        let starts_at =
            self.recurring_interval
                .occurrence(self.first_event_starts_at, index, self.timezone);
        let mut scheduled_at =
            self.recurring_interval
                .occurrence(self.first_event_scheduled_at, index, self.timezone);
        let mut ends_at =
            self.recurring_interval
                .occurrence(self.first_event_ends_at, index, self.timezone);

        let length = self.first_event_ends_at - self.first_event_starts_at;
        let lead = self.first_event_starts_at - self.first_event_scheduled_at;

        if length > Duration::zero() && ends_at <= starts_at {
            ends_at = starts_at + length;
        }
        if lead > Duration::zero() && scheduled_at >= starts_at {
            scheduled_at = starts_at - lead;
        }

        MaintenanceEventTimes {
            scheduled_at,
            starts_at,
            ends_at,
        }
    }

    /// The index of the first event from `from` on that `is_it`, where every event after that one
    /// is as well; none where the calendar ends before.
    fn first_event_index(
        &self,
        from: u32,
        is_it: impl Fn(&MaintenanceEventTimes) -> bool,
    ) -> Option<u32> {
        if is_it(&self.event_at(from)) {
            return Some(from);
        }
        // Twice as far with each step, then halved: few steps, also across years of hours.
        let (mut before, mut step) = (from, 1u32);
        let mut found = loop {
            let ahead = before.checked_add(step)?;
            if is_it(&self.event_at(ahead)) {
                break ahead;
            }
            before = ahead;
            step = step.saturating_mul(2);
        };
        while found - before > 1 {
            let middle = before + (found - before) / 2;
            if is_it(&self.event_at(middle)) {
                found = middle;
            } else {
                before = middle;
            }
        }
        Some(found)
    }

    /// When the schedule's first event after `now` is created.
    pub fn next_event_at(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let next = self.first_event_index(0, |event| event.scheduled_at > now)?;
        Some(self.event_at(next).scheduled_at)
    }

    /// The index of the event created nearest to `at`, the earlier on a tie.
    fn event_index_nearest(&self, at: DateTime<Utc>) -> u32 {
        let Some(next) = self.first_event_index(0, |event| event.scheduled_at > at) else {
            return 0;
        };
        let Some(previous) = next.checked_sub(1) else {
            return next;
        };
        let to_next = self.event_at(next).scheduled_at - at;
        if at - self.event_at(previous).scheduled_at <= to_next {
            previous
        } else {
            next
        }
    }

    /// The event `index`, and when the one after it is created.
    fn event_and_next(&self, index: u32) -> (MaintenanceEventTimes, Option<DateTime<Utc>>) {
        let event = self.event_at(index);
        let next = self.event_at(index.saturating_add(1)).scheduled_at;
        (event, Some(next).filter(|next| *next > event.scheduled_at))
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
        let (of_schedule, next_event_at) = self.event_and_next(nearest);
        let distance_ms = (of_schedule.scheduled_at - due_at).num_milliseconds().abs();
        if distance_ms > SAME_EVENT_TOLERANCE_MS && of_schedule.scheduled_at <= now {
            let held = MaintenanceEventTimes {
                scheduled_at: due_at,
                starts_at: due_at + (self.first_event_starts_at - self.first_event_scheduled_at),
                ends_at: due_at + (self.first_event_ends_at - self.first_event_scheduled_at),
            };
            if !held.is_over(now) {
                return DueMaintenanceEvent {
                    event: Some(held),
                    next_event_at,
                };
            }
        }
        let first = self.first_event_index(nearest, |event| !event.is_over(now));
        match first.map(|index| self.event_and_next(index)) {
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

/// Computes `nextSubscriberNotificationBeforeTheEventAt` from `starts_at` and
/// `sendSubscriberNotificationsOnBeforeTheEvent` JSON array, matching
/// `ScheduledMaintenanceService.getNextTimeToNotify`: returns the earliest reminder
/// timestamp strictly in the future (`> now`), or `None` if none remain.
pub fn next_subscriber_notification_before_event(
    starts_at: DateTime<Utc>,
    send_before_json: Option<&Value>,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let items = send_before_json?.as_array()?;
    if items.is_empty() {
        return None;
    }
    let mut earliest: Option<DateTime<Utc>> = None;
    for item in items {
        let Some(interval) = RecurringInterval::from_json(item) else {
            continue;
        };
        let candidate = interval.subtract_from(starts_at);
        if candidate > now {
            earliest = Some(match earliest {
                Some(prev) if prev <= candidate => prev,
                _ => candidate,
            });
        }
    }
    earliest
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn utc(iso: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
        Ok(DateTime::parse_from_rfc3339(iso)?.with_timezone(&Utc))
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
        let feb = schedule.event_at(1);
        assert_eq!(feb.starts_at, utc("2026-02-28T02:00:00Z")?);
        assert_eq!(feb.ends_at, utc("2026-02-28T04:00:00Z")?);
        let mar = schedule.event_at(2);
        assert_eq!(mar.starts_at, utc("2026-03-31T02:00:00Z")?);
        let apr = schedule.event_at(3);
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
        let next_day = schedule.event_at(1);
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

    #[test]
    fn an_interval_of_any_count_makes_a_time() -> Result<(), Box<dyn std::error::Error>> {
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
                assert!(interval.occurrence(at, index, Tz::UTC) >= at, "{unit:?}");
            }
        }
        Ok(())
    }
}
