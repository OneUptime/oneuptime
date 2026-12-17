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
            RecurrenceIntervalUnit::Hour => {
                ou_tz::later(
                    start,
                    i64::try_from(total).ok().and_then(Duration::try_hours),
                )
            }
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

/// Outcome of evaluating a due template (`MaintenanceTemplateSchedule.getDueEvent`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DueMaintenanceEvent {
    pub event: Option<MaintenanceEventTimes>,
    pub next_event_at: DateTime<Utc>,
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

    /// Finds the smallest occurrence index whose `scheduled_at` is strictly greater than `after`.
    pub fn event_index_after(&self, after: DateTime<Utc>) -> u32 {
        if self.first_event_scheduled_at > after {
            return 0;
        }
        // Exponential search then binary search for O(log N) exact index even across years.
        let mut low: u32 = 0;
        let mut high: u32 = 1;
        while self.event_at(high).scheduled_at <= after {
            low = high;
            match high.checked_mul(2) {
                Some(next) if next <= 10_000_000 => high = next,
                _ => {
                    high = 10_000_000;
                    break;
                }
            }
        }
        while low < high {
            let mid = low + (high - low) / 2;
            if self.event_at(mid).scheduled_at <= after {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        low
    }

    /// Returns the next scheduled creation timestamp strictly after `now`.
    pub fn next_event_at(&self, now: DateTime<Utc>) -> DateTime<Utc> {
        self.event_at(self.event_index_after(now)).scheduled_at
    }

    /// Returns the event nearest to `at` (earlier on a tie).
    fn event_nearest(&self, at: DateTime<Utc>) -> MaintenanceEventTimes {
        let after = self.event_index_after(at);
        let next = self.event_at(after);
        if after == 0 {
            return next;
        }
        let prev = self.event_at(after - 1);
        let dist_prev = (at - prev.scheduled_at).num_milliseconds().abs();
        let dist_next = (next.scheduled_at - at).num_milliseconds().abs();
        if dist_prev <= dist_next {
            prev
        } else {
            next
        }
    }

    /// Evaluates what the recurring job should create for a template whose `due_at` has arrived
    /// at `now`, matching `MaintenanceTemplateSchedule.getDueEvent`.
    pub fn due_event(&self, due_at: DateTime<Utc>, now: DateTime<Utc>) -> DueMaintenanceEvent {
        let nearest = self.event_nearest(due_at);
        let next_event_at = self.next_event_at(now);

        let diff_ms = (nearest.scheduled_at - due_at).num_milliseconds().abs();
        if diff_ms <= SAME_EVENT_TOLERANCE_MS {
            return DueMaintenanceEvent {
                event: Some(nearest),
                next_event_at,
            };
        }

        if nearest.scheduled_at > now {
            return DueMaintenanceEvent {
                event: None,
                next_event_at,
            };
        }

        let lead = self.first_event_starts_at - self.first_event_scheduled_at;
        let end_offset = self.first_event_ends_at - self.first_event_scheduled_at;
        DueMaintenanceEvent {
            event: Some(MaintenanceEventTimes {
                scheduled_at: due_at,
                starts_at: due_at + lead,
                ends_at: due_at + end_offset,
            }),
            next_event_at,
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
