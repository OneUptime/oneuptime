//! When a recurring report goes out: Node's schedule of a summary
//! (`Utils/Workspace/WorkspaceSummarySchedule`), the intervals it counts in
//! (`Types/Events/Recurring`) and the first send it picks when none is set
//! (`Utils/StatusPage/ReportSchedule.getDefaultFirstReportDate`).
//!
//! The calendar is moment-timezone's: an hour is an hour of time, while a
//! day, week, month or year keeps the wall clock of the report's zone; a
//! month from the 31st is the month's last day; a time the zone's clock
//! skips is read as the same time after the gap, and a time it repeats as
//! the earlier of the two.
//!
//! The hook that writes a report's `nextSendAt` and the job that sends it
//! both read the schedule here, so a report goes out when it says it will.

use crate::js;
use chrono::{
    DateTime, Datelike, Days, Duration, Months, NaiveDate, NaiveDateTime, NaiveTime, Offset,
    SecondsFormat, TimeZone, Timelike, Utc,
};
use ou_db_pg::{DbError, InteractionProps};
use ou_tz::{Tz, TZ_VARIANTS};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// The hour of the day a first send defaults to (`DEFAULT_SEND_HOUR`).
pub const DEFAULT_SEND_HOUR: u32 = 9;
/// The zone a schedule is read in when it names none.
pub const DEFAULT_TIMEZONE: &str = "UTC";

/// `WorkspaceSummaryScheduleUtil.getWriteProblem`'s refusal of a first send.
pub const FIRST_SEND_PROBLEM: &str = "sendFirstReportAt is not a date and time. Send it as an ISO 8601 string, such as 2026-10-12T09:00:00.000Z.";
/// Its refusal of an interval.
pub const RECURRING_PROBLEM: &str = "recurringInterval is not a recurring interval. Send it as {\"_type\": \"Recurring\", \"value\": {\"intervalType\": \"Week\", \"intervalCount\": 1}}, with an interval type of Hour, Day, Week, Month or Year and a count of 1 or more.";
/// Its refusal of a time zone.
pub const TIMEZONE_PROBLEM: &str = "timezone is not a time zone. Send an IANA time zone name, such as \"Europe/Berlin\", \"America/New_York\" or \"UTC\". The summary goes out at the same time of day there all year.";

/// A recurrence's unit (`EventInterval`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntervalType {
    /// An hour of time.
    Hour,
    /// A day of the zone's calendar.
    Day,
    /// Seven days.
    Week,
    /// A month, its last day for a day it does not have.
    Month,
    /// Twelve months.
    Year,
}

impl IntervalType {
    /// The type `name` names, as `EventInterval` spells it.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "Hour" => Some(Self::Hour),
            "Day" => Some(Self::Day),
            "Week" => Some(Self::Week),
            "Month" => Some(Self::Month),
            "Year" => Some(Self::Year),
            _ => None,
        }
    }

    /// Its name, as `EventInterval` spells it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hour => "Hour",
            Self::Day => "Day",
            Self::Week => "Week",
            Self::Month => "Month",
            Self::Year => "Year",
        }
    }
}

/// How often something recurs (`Recurring`): every `interval_count` of a
/// unit. The count is kept as it was written; it is counted whole, and at
/// least 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Recurring {
    /// The unit.
    pub interval_type: IntervalType,
    /// How many units, as written (`intervalCount.toNumber()`).
    pub interval_count: f64,
}

impl Recurring {
    /// Every week: a summary's interval when it names none.
    pub const fn weekly() -> Self {
        Self {
            interval_type: IntervalType::Week,
            interval_count: 1.0,
        }
    }

    /// The units between two sends (`Recurring.getIntervalCount`).
    pub fn count(&self) -> i64 {
        let whole = self.interval_count.floor();
        if whole.is_finite() && whole >= 1.0 {
            // A count past what a schedule can reach is as good as the largest.
            if whole >= 1e12 {
                1_000_000_000_000
            } else {
                whole as i64
            }
        } else {
            1
        }
    }

    /// As a column keeps it (`Recurring.toJSON`).
    pub fn to_json(&self) -> Value {
        let count = if self.interval_count.fract() == 0.0 && self.interval_count.abs() < 9e15 {
            json!(self.interval_count as i64)
        } else {
            json!(self.interval_count)
        };
        json!({
            "_type": "Recurring",
            "value": {
                "intervalType": self.interval_type.as_str(),
                "intervalCount": {"_type": "PositiveNumber", "value": count},
            }
        })
    }
}

/// JavaScript's `parseInt(text, 10)`: the whole number `text` starts with.
fn parse_int(text: &str) -> Option<f64> {
    let text = js::trim(text);
    let (sign, digits) = match text.as_bytes().first() {
        Some(b'-') => (-1.0, &text[1..]),
        Some(b'+') => (1.0, &text[1..]),
        _ => (1.0, text),
    };
    let leading: String = digits.chars().take_while(char::is_ascii_digit).collect();
    if leading.is_empty() {
        return None;
    }
    leading.parse::<f64>().ok().map(|value| sign * value)
}

/// `PositiveNumber.fromJSON`: a number, the whole number a text starts with,
/// or `{"_type": "PositiveNumber", "value": ...}`; none below 0.
fn positive_number(value: &Value) -> Option<f64> {
    let number = match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => parse_int(text),
        Value::Object(object)
            if object.get("_type").and_then(Value::as_str) == Some("PositiveNumber") =>
        {
            match object.get("value") {
                Some(Value::Number(number)) => number.as_f64(),
                Some(Value::String(text)) => parse_int(text),
                _ => None,
            }
        }
        _ => None,
    }?;
    (number >= 0.0).then_some(number)
}

/// `ReportSchedule.toRecurring`: the interval a column holds, or `None` for
/// none, or for one that is not an hour, day, week, month or year counted 1
/// or more times. An interval that names no type is daily, and one that
/// names no count recurs every unit (`Recurring.fromJSON`).
pub fn to_recurring(value: Option<&Value>) -> Option<Recurring> {
    let object = value?.as_object()?;
    if object.get("_type").and_then(Value::as_str) != Some("Recurring") {
        return None;
    }
    let inner = object.get("value");
    if js::is_falsy(inner) {
        return None;
    }
    let inner = inner.and_then(Value::as_object);
    let written_type = inner.and_then(|inner| inner.get("intervalType"));
    let interval_type = if js::is_falsy(written_type) {
        IntervalType::Day
    } else {
        IntervalType::from_name(written_type.and_then(Value::as_str)?)?
    };
    let written_count = inner.and_then(|inner| inner.get("intervalCount"));
    let interval_count = if js::is_falsy(written_count) {
        1.0
    } else {
        positive_number(written_count?)?
    };
    (interval_count >= 1.0).then_some(Recurring {
        interval_type,
        interval_count,
    })
}

/// `Recurring.fromJSON`, as the job reads a stored interval: no type is a
/// day and no count is 1, and neither is checked further - an interval the
/// calendar cannot count is `None`.
pub fn read_stored_recurring(value: Option<&Value>) -> Option<Recurring> {
    let object = value?.as_object()?;
    if object.get("_type").and_then(Value::as_str) != Some("Recurring") {
        return None;
    }
    let inner = object.get("value");
    if js::is_falsy(inner) {
        return None;
    }
    let inner = inner.and_then(Value::as_object);
    let written_type = inner.and_then(|inner| inner.get("intervalType"));
    let interval_type = if js::is_falsy(written_type) {
        IntervalType::Day
    } else {
        IntervalType::from_name(written_type.and_then(Value::as_str)?)?
    };
    let written_count = inner.and_then(|inner| inner.get("intervalCount"));
    let interval_count = if js::is_falsy(written_count) {
        1.0
    } else {
        positive_number(written_count?)?
    };
    Some(Recurring {
        interval_type,
        interval_count,
    })
}

/// `Date.parse` of the forms a client sends a date and time in: ISO 8601
/// with its offset, or without one (read in UTC, the server's zone), a day
/// alone (its midnight in UTC), or an email's (`Date.toUTCString()`).
pub fn parse_date_time(text: &str) -> Option<DateTime<Utc>> {
    let text = js::trim(text);
    let with_offset = DateTime::parse_from_rfc3339(text)
        .or_else(|_| DateTime::parse_from_str(text, "%Y-%m-%dT%H:%M%#z"))
        .or_else(|_| DateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f%#z"))
        .or_else(|_| DateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f%#z"))
        .or_else(|_| DateTime::parse_from_rfc2822(text));
    if let Ok(at) = with_offset {
        return Some(at.with_timezone(&Utc));
    }
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(at) = NaiveDateTime::parse_from_str(text, format) {
            return Some(Utc.from_utc_datetime(&at));
        }
    }
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()
        .map(|day| Utc.from_utc_datetime(&day.and_time(NaiveTime::MIN)))
}

/// `ReportSchedule.toDate`: the date and time a column holds, or `None` for
/// none or for text that is not one. A typed value
/// (`{"_type": "DateTime", "value": ...}`) is read as its value.
pub fn to_date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    match value? {
        Value::String(text) if text.is_empty() => None,
        Value::String(text) => parse_date_time(text),
        Value::Number(millis) => millis
            .as_f64()
            .filter(|millis| millis.is_finite())
            .and_then(|millis| DateTime::from_timestamp_millis(millis as i64)),
        Value::Object(object)
            if matches!(
                object.get("_type").and_then(Value::as_str),
                Some("DateTime" | "Date")
            ) =>
        {
            to_date(object.get("value"))
        }
        _ => None,
    }
}

/// A date and time as a column is written: ISO 8601 in UTC, to the
/// millisecond.
pub fn date_value(at: DateTime<Utc>) -> Value {
    Value::String(at.to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// moment's key for a zone's name: lower case, `/` read as `_`.
fn zone_key(name: &str) -> String {
    name.to_lowercase().replace('/', "_")
}

/// The zone `name` names, as moment-timezone finds it: its case and its
/// slashes do not matter, and an old name (a link) is a zone of its own.
pub fn find_zone(name: &str) -> Option<Tz> {
    if name.is_empty() {
        return None;
    }
    if let Ok(zone) = name.parse::<Tz>() {
        return Some(zone);
    }
    let key = zone_key(name);
    TZ_VARIANTS
        .iter()
        .copied()
        .find(|zone| zone_key(zone.name()) == key)
}

/// `TimezoneAlias.getCanonicalTimezone`: the name a zone goes by now - an
/// old name's current one, a listed name as it is spelled - or `name`
/// itself.
pub fn canonical_timezone(name: &str) -> String {
    let key = js::trim(name).to_lowercase();
    if let Some((_, current)) = LEGACY_TIMEZONE_NAMES
        .iter()
        .find(|(legacy, _)| legacy.to_lowercase() == key)
    {
        return (*current).to_string();
    }
    match find_zone(js::trim(name)) {
        Some(zone) if zone.name().to_lowercase() == key => zone.name().to_string(),
        _ => name.to_string(),
    }
}

/// `WorkspaceSummaryScheduleUtil.toTimezone`: the zone a value names, as
/// moment-timezone names it, or `None` for no text or no zone.
pub fn to_timezone(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    let trimmed = js::trim(text);
    if trimmed.is_empty() {
        return None;
    }
    [trimmed.to_string(), canonical_timezone(text)]
        .iter()
        .find_map(|name| find_zone(name))
        .map(|zone| zone.name().to_string())
}

/// `toCurrentTimezone`: as `to_timezone`, an old name given as the zone's
/// current one.
pub fn to_current_timezone(value: Option<&Value>) -> Option<String> {
    let timezone = to_timezone(value)?;
    let current = canonical_timezone(&timezone);
    Some(if find_zone(&current).is_some() {
        current
    } else {
        timezone
    })
}

/// The zone in the profile of the person who makes a schedule, under the name it goes by now
/// (`getCreatorTimezone`), read as OneUptime; none for a key, or on a server with no `pool`.
pub async fn creator_timezone(
    pool: Option<&PgPool>,
    props: &InteractionProps,
) -> Result<Option<String>, DbError> {
    let person = props.user_id.as_deref();
    let (Some(pool), Some(person)) = (pool, person.and_then(|id| Uuid::parse_str(id).ok())) else {
        return Ok(None);
    };
    let timezone: Option<Option<String>> =
        sqlx::query_scalar(r#"SELECT "timezone" FROM "User" WHERE "_id" = $1"#)
            .bind(person)
            .fetch_optional(pool)
            .await
            .map_err(|error| DbError::Database(error.to_string()))?;
    Ok(to_current_timezone(
        timezone.flatten().map(Value::String).as_ref(),
    ))
}

/// `getTimezone`: the zone a value names, else UTC.
pub fn get_timezone(value: Option<&Value>) -> String {
    to_timezone(value).unwrap_or_else(|| DEFAULT_TIMEZONE.to_string())
}

/// The zone a schedule is read in (`Recurring.toKnownZone`): UTC for one
/// the calendar does not know.
pub fn known_zone(name: &str) -> Tz {
    find_zone(name).unwrap_or(ou_tz::UTC)
}

/// A wall clock time of `zone`, as moment-timezone reads it: a time its
/// clock skips is the same time after the gap (read with the offset before
/// it), and a time it repeats is the earlier. One that UTC has no day for is
/// the first or the last time there is.
pub fn resolve_local(naive: NaiveDateTime, zone: Tz) -> DateTime<Utc> {
    zone.moment_of(naive)
}

/// `at`'s wall clock in `zone`, to the millisecond, as moment formats it.
fn wall_clock(at: DateTime<Utc>, zone: Tz) -> NaiveDateTime {
    let local = at.with_timezone(&zone).naive_local();
    let millis = local.nanosecond() / 1_000_000 * 1_000_000;
    local.with_nanosecond(millis).unwrap_or(local)
}

/// A wall clock moved by whole days, weeks, months or years: a month or a
/// year from a day the month it lands in does not have is that month's last
/// day. An hour moves the clock by an hour.
fn add_to_wall_clock(
    clock: NaiveDateTime,
    unit: IntervalType,
    count: i64,
) -> Option<NaiveDateTime> {
    let date = clock.date();
    let moved = match unit {
        IntervalType::Hour => return clock.checked_add_signed(Duration::try_hours(count)?),
        IntervalType::Day => add_days(date, count)?,
        IntervalType::Week => add_days(date, count.checked_mul(7)?)?,
        IntervalType::Month => add_months(date, count)?,
        IntervalType::Year => add_months(date, count.checked_mul(12)?)?,
    };
    Some(moved.and_time(clock.time()))
}

fn add_days(date: NaiveDate, count: i64) -> Option<NaiveDate> {
    if count >= 0 {
        date.checked_add_days(Days::new(count.unsigned_abs()))
    } else {
        date.checked_sub_days(Days::new(count.unsigned_abs()))
    }
}

fn add_months(date: NaiveDate, count: i64) -> Option<NaiveDate> {
    let months = u32::try_from(count.unsigned_abs()).ok()?;
    if count >= 0 {
        date.checked_add_months(Months::new(months))
    } else {
        date.checked_sub_months(Months::new(months))
    }
}

/// `OneUptimeDate.addRemoveCalendarUnits`: `at` moved by `count` units, the
/// wall clock of `zone` kept for days and longer.
pub fn add_calendar_units(
    at: DateTime<Utc>,
    unit: IntervalType,
    count: i64,
    zone: Tz,
) -> DateTime<Utc> {
    if unit == IntervalType::Hour {
        return ou_tz::later(at, Duration::try_hours(count));
    }
    add_to_wall_clock(at.with_timezone(&zone).naive_local(), unit, count)
        .map_or(at, |clock| resolve_local(clock, zone))
}

fn extract_reminder_count(val: &Value) -> Option<i64> {
    match val {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f.floor() as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        Value::Object(map) => map.get("value").and_then(extract_reminder_count),
        _ => None,
    }
}

/// Parses a `Recurring` interval entry for a scheduled maintenance reminder (either wrapped
/// `{"_type": "Recurring", "value": {...}}` or unwrapped `{"intervalType": ..., "intervalCount": ...}`).
fn parse_reminder_recurring(value: &Value) -> Option<(IntervalType, u32)> {
    let obj = value.as_object()?;
    let inner = if obj.get("_type").and_then(Value::as_str) == Some("Recurring") {
        obj.get("value")?.as_object()?
    } else {
        obj
    };
    let raw_unit = inner.get("intervalType")?.as_str()?.trim();
    let unit = match raw_unit.to_ascii_lowercase().as_str() {
        "hour" | "hours" => IntervalType::Hour,
        "day" | "days" => IntervalType::Day,
        "week" | "weeks" => IntervalType::Week,
        "month" | "months" => IntervalType::Month,
        "year" | "years" => IntervalType::Year,
        _ => return None,
    };
    let count_val = inner.get("intervalCount")?;
    let raw_count = extract_reminder_count(count_val)?;
    let count = u32::try_from(raw_count.max(1)).ok()?;
    Some((unit, count))
}

/// Subtracts `count` units from `target` in UTC (`Recurring.getNextDateInterval` with
/// `getDateInThePast = true`, `#21736`): months and years step in whole calendar months, and
/// counts that overflow the calendar fall back to `ou_tz::EARLIEST`.
pub fn subtract_recurring_from(
    target: DateTime<Utc>,
    unit: IntervalType,
    count: u32,
) -> DateTime<Utc> {
    let n = i64::from(count);
    match unit {
        IntervalType::Hour => ou_tz::earlier(target, Duration::try_hours(n)),
        IntervalType::Day => ou_tz::earlier(target, Duration::try_days(n)),
        IntervalType::Week => ou_tz::earlier(target, Duration::try_weeks(n)),
        IntervalType::Month => {
            let naive = target.naive_utc();
            naive
                .date()
                .checked_sub_months(Months::new(count))
                .map_or(ou_tz::EARLIEST, |date| {
                    date.and_time(naive.time()).and_utc()
                })
        }
        IntervalType::Year => {
            let naive = target.naive_utc();
            count
                .checked_mul(12)
                .and_then(|months| naive.date().checked_sub_months(Months::new(months)))
                .map_or(ou_tz::EARLIEST, |date| {
                    date.and_time(naive.time()).and_utc()
                })
        }
    }
}

/// Computes `nextSubscriberNotificationBeforeTheEventAt` from `starts_at` and
/// `sendSubscriberNotificationsOnBeforeTheEvent` JSON array (`ScheduledMaintenanceService.getNextTimeToNotify`,
/// `#21736`): returns the earliest reminder timestamp strictly in the future (`> now`), or `None`
/// if none remain. Shared by both saving an event and advancing reminders in the worker job so
/// months and years always step in calendar units.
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
        let Some((unit, count)) = parse_reminder_recurring(item) else {
            continue;
        };
        let candidate = subtract_recurring_from(starts_at, unit, count);
        if candidate > now {
            earliest = Some(match earliest {
                Some(prev) if prev <= candidate => prev,
                _ => candidate,
            });
        }
    }
    earliest
}

/// Milliseconds from `from` to `to`.
fn millis_between(from: DateTime<Utc>, to: DateTime<Utc>) -> f64 {
    (to - from).num_milliseconds() as f64
}

/// moment's `monthDiff(a, b)`: the months from `a` to `b`, with the part of
/// a month between.
fn month_diff(a: DateTime<Utc>, b: DateTime<Utc>, zone: Tz) -> f64 {
    let local_a = a.with_timezone(&zone);
    let local_b = b.with_timezone(&zone);
    if local_a.day() < local_b.day() {
        return -month_diff(b, a, zone);
    }
    let whole = i64::from(local_b.year() - local_a.year()) * 12
        + (i64::from(local_b.month()) - i64::from(local_a.month()));
    let anchor = add_calendar_units(a, IntervalType::Month, whole, zone);
    let adjust = if millis_between(anchor, b) < 0.0 {
        let before = add_calendar_units(a, IntervalType::Month, whole - 1, zone);
        millis_between(anchor, b) / millis_between(before, anchor)
    } else {
        let after = add_calendar_units(a, IntervalType::Month, whole + 1, zone);
        millis_between(anchor, b) / millis_between(anchor, after)
    };
    let months = -(whole as f64 + adjust);
    if months == 0.0 || !months.is_finite() {
        0.0
    } else {
        months
    }
}

/// `OneUptimeDate.getCalendarUnitsBetween`: how many whole units fit from
/// `start` to `end`, as moment's `diff` counts them in `zone` - days and
/// weeks by the wall clock, months by the calendar.
pub fn calendar_units_between(
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    unit: IntervalType,
    zone: Tz,
) -> i64 {
    let offset = |at: DateTime<Utc>| {
        f64::from(at.with_timezone(&zone).offset().fix().local_minus_utc()) * 1000.0
    };
    let output = match unit {
        IntervalType::Hour => millis_between(start, end) / 3_600_000.0,
        IntervalType::Day => {
            (millis_between(start, end) - (offset(start) - offset(end))) / 86_400_000.0
        }
        IntervalType::Week => {
            (millis_between(start, end) - (offset(start) - offset(end))) / 604_800_000.0
        }
        IntervalType::Month => month_diff(end, start, zone),
        IntervalType::Year => month_diff(end, start, zone) / 12.0,
    };
    if output.is_finite() {
        output.trunc() as i64
    } else {
        0
    }
}

/// `Recurring.getOccurrence`: the `index`th time from `start` (the 0th is
/// `start`), or the last time OneUptime keeps where the calendar ends before
/// it. Answered as `start`, it would be due again, and sent, every minute.
pub fn occurrence(
    start: DateTime<Utc>,
    recurring: &Recurring,
    index: i64,
    zone: Tz,
) -> DateTime<Utc> {
    let index = index.max(0);
    if index == 0 {
        return start;
    }
    let count = index.saturating_mul(recurring.count());
    if recurring.interval_type == IntervalType::Hour {
        return ou_tz::later(start, Duration::try_hours(count));
    }
    add_to_wall_clock(wall_clock(start, zone), recurring.interval_type, count)
        .map_or_else(ou_tz::latest, |clock| resolve_local(clock, zone))
        .min(ou_tz::latest())
}

/// The most a search for the next time steps before it gives up: past any
/// schedule a report can have.
const MAX_STEPS: u32 = 1_000_000;

/// `Recurring.getOccurrenceIndexAfter`: the index of the first time from
/// `start` that is after `after`.
pub fn occurrence_index_after(
    start: DateTime<Utc>,
    recurring: &Recurring,
    after: DateTime<Utc>,
    zone: Tz,
) -> i64 {
    if start > after {
        return 0;
    }
    let elapsed = calendar_units_between(start, after, recurring.interval_type, zone);
    let mut index = (elapsed / recurring.count()).max(0);
    let mut steps = 0;
    while index > 0 && occurrence(start, recurring, index - 1, zone) > after && steps < MAX_STEPS {
        index -= 1;
        steps += 1;
    }
    while occurrence(start, recurring, index, zone) <= after && steps < MAX_STEPS {
        index += 1;
        steps += 1;
    }
    index
}

/// `Recurring.getNextDateAfter`: the first time from `start` after `after`.
pub fn next_date_after(
    start: DateTime<Utc>,
    recurring: &Recurring,
    after: DateTime<Utc>,
    zone: Tz,
) -> DateTime<Utc> {
    occurrence(
        start,
        recurring,
        occurrence_index_after(start, recurring, after, zone),
        zone,
    )
}

/// `ReportSchedule.getDefaultFirstReportDate`: the next full hour, or the
/// next start of a day, week (a Monday), month or year at 09:00 in `zone`
/// after `after`.
pub fn default_first_send_date(
    zone: Tz,
    after: DateTime<Utc>,
    interval_type: IntervalType,
) -> DateTime<Utc> {
    let local = after.with_timezone(&zone).naive_local();
    if interval_type == IntervalType::Hour {
        let hour = local
            .date()
            .and_hms_opt(local.hour(), 0, 0)
            .unwrap_or(local);
        return resolve_local(hour, zone) + Duration::hours(1);
    }
    let today = local.date();
    let (this_period, next_period) = match interval_type {
        IntervalType::Day => (today, add_days(today, 1)),
        IntervalType::Week => {
            let monday = add_days(today, -i64::from(today.weekday().num_days_from_monday()))
                .unwrap_or(today);
            (monday, add_days(monday, 7))
        }
        IntervalType::Year => {
            let first = NaiveDate::from_ymd_opt(today.year(), 1, 1).unwrap_or(today);
            (first, add_months(first, 12))
        }
        IntervalType::Month | IntervalType::Hour => {
            let first = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap_or(today);
            (first, add_months(first, 1))
        }
    };
    let at_send_hour = |day: NaiveDate| {
        resolve_local(
            day.and_hms_opt(DEFAULT_SEND_HOUR, 0, 0)
                .unwrap_or_else(|| day.and_time(NaiveTime::MIN)),
            zone,
        )
    };
    let candidate = at_send_hour(this_period);
    if candidate > after {
        return candidate;
    }
    next_period.map_or(candidate, at_send_hour)
}

/// A write's or a stored row's schedule columns, each `None` when the
/// write leaves it out (JavaScript's `undefined`).
#[derive(Debug, Clone, Copy, Default)]
pub struct ScheduleColumns<'a> {
    /// `recurringInterval`.
    pub recurring_interval: Option<&'a Value>,
    /// `sendFirstReportAt`.
    pub send_first_report_at: Option<&'a Value>,
    /// `nextSendAt`.
    pub next_send_at: Option<&'a Value>,
    /// `isEnabled`.
    pub is_enabled: Option<&'a Value>,
    /// `timezone`.
    pub timezone: Option<&'a Value>,
}

impl<'a> ScheduleColumns<'a> {
    /// The schedule columns `row` holds.
    pub fn of(row: &'a Map<String, Value>) -> Self {
        Self {
            recurring_interval: row.get("recurringInterval"),
            send_first_report_at: row.get("sendFirstReportAt"),
            next_send_at: row.get("nextSendAt"),
            is_enabled: row.get("isEnabled"),
            timezone: row.get("timezone"),
        }
    }
}

/// What a schedule writes beside a write (`WorkspaceSummaryScheduleWrite`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScheduleWrite {
    /// The interval, when the write named none.
    pub recurring_interval: Option<Recurring>,
    /// The first send, when the write named none.
    pub send_first_report_at: Option<DateTime<Utc>>,
    /// The next send.
    pub next_send_at: Option<DateTime<Utc>>,
    /// The zone, when the write named none.
    pub timezone: Option<String>,
}

impl ScheduleWrite {
    /// Writes what it holds into `data` (`applyScheduleWrite`).
    pub fn apply(&self, data: &mut Map<String, Value>) {
        if let Some(recurring) = &self.recurring_interval {
            data.insert("recurringInterval".to_string(), recurring.to_json());
        }
        if let Some(at) = self.send_first_report_at {
            data.insert("sendFirstReportAt".to_string(), date_value(at));
        }
        if let Some(at) = self.next_send_at {
            data.insert("nextSendAt".to_string(), date_value(at));
        }
        if let Some(timezone) = &self.timezone {
            data.insert("timezone".to_string(), Value::String(timezone.clone()));
        }
    }
}

/// `getWriteProblem`: why a write's schedule cannot be kept, or `None`.
pub fn write_problem(write: &ScheduleColumns<'_>) -> Option<&'static str> {
    let is_given = |value: Option<&Value>| {
        value.is_some_and(|value| !value.is_null() && value.as_str() != Some(""))
    };
    if is_given(write.send_first_report_at) && to_date(write.send_first_report_at).is_none() {
        return Some(FIRST_SEND_PROBLEM);
    }
    if write
        .recurring_interval
        .is_some_and(|value| !value.is_null())
        && to_recurring(write.recurring_interval).is_none()
    {
        return Some(RECURRING_PROBLEM);
    }
    if write.timezone.is_some_and(|value| !value.is_null()) && to_timezone(write.timezone).is_none()
    {
        return Some(TIMEZONE_PROBLEM);
    }
    None
}

/// `getNextSendDate`: the first time from `start` after `now`.
pub fn next_send_date(
    start: Option<DateTime<Utc>>,
    recurring: Option<&Recurring>,
    timezone: &str,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    Some(next_date_after(
        start?,
        recurring?,
        now,
        known_zone(timezone),
    ))
}

/// `getCreateWrite`: what a new schedule is given beside what it was sent -
/// the creator's zone (else UTC), every week, a first send at the next
/// period's start at 09:00 - and when it next goes out.
pub fn create_write(
    write: &ScheduleColumns<'_>,
    now: DateTime<Utc>,
    creator_timezone: Option<&Value>,
) -> ScheduleWrite {
    let mut result = ScheduleWrite::default();
    let timezone = match to_timezone(write.timezone) {
        Some(timezone) => timezone,
        None => {
            let timezone = to_current_timezone(creator_timezone)
                .unwrap_or_else(|| DEFAULT_TIMEZONE.to_string());
            result.timezone = Some(timezone.clone());
            timezone
        }
    };
    let recurring = match to_recurring(write.recurring_interval) {
        Some(recurring) => recurring,
        None => {
            let recurring = Recurring::weekly();
            result.recurring_interval = Some(recurring);
            recurring
        }
    };
    let start = match to_date(write.send_first_report_at) {
        Some(start) => start,
        None => {
            let start =
                default_first_send_date(known_zone(&timezone), now, recurring.interval_type);
            result.send_first_report_at = Some(start);
            start
        }
    };
    if to_date(write.next_send_at).is_none() {
        result.next_send_at = next_send_date(Some(start), Some(&recurring), &timezone, now);
    }
    result
}

/// `isScheduleWrite`: whether a write sets the interval, first send or zone.
pub fn is_schedule_write(write: &ScheduleColumns<'_>) -> bool {
    write.recurring_interval.is_some()
        || write.send_first_report_at.is_some()
        || write.timezone.is_some()
}

/// `isRescheduleWrite`: a schedule write, or one turning the report on.
pub fn is_reschedule_write(write: &ScheduleColumns<'_>) -> bool {
    is_schedule_write(write) || write.is_enabled == Some(&Value::Bool(true))
}

/// `getNextSendAfterDue`: when a report due at `due_at` goes out next - the
/// first time of its schedule after the later of `due_at` and `now` -, or
/// `None` for an interval the calendar cannot count.
pub fn next_send_after_due(
    due_at: DateTime<Utc>,
    recurring_interval: Option<&Value>,
    send_first_report_at: Option<&Value>,
    timezone: Option<&Value>,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let recurring = read_stored_recurring(recurring_interval)?;
    let start = to_date(send_first_report_at).unwrap_or(due_at);
    let after = if due_at > now { due_at } else { now };
    Some(next_date_after(
        start,
        &recurring,
        after,
        known_zone(&get_timezone(timezone)),
    ))
}

/// `getOccurrenceThrough`: the first time after `now` of a schedule that
/// runs through `anchor`.
fn occurrence_through(
    anchor: DateTime<Utc>,
    recurring: &Recurring,
    now: DateTime<Utc>,
    zone: Tz,
) -> DateTime<Utc> {
    let count = recurring.count();
    let mut start = anchor;
    if anchor > now {
        let back = calendar_units_between(now, anchor, recurring.interval_type, zone) / count + 1;
        start = add_calendar_units(
            anchor,
            recurring.interval_type,
            back.saturating_mul(count).saturating_neg(),
            zone,
        );
    }
    next_date_after(start, recurring, now, zone)
}

fn is_same_recurring(first: Option<&Recurring>, second: Option<&Recurring>) -> bool {
    match (first, second) {
        (Some(first), Some(second)) => {
            first.interval_type == second.interval_type
                && first.interval_count == second.interval_count
        }
        (first, second) => first.is_none() && second.is_none(),
    }
}

/// `getUpdateWrite`: when a report whose schedule a write changes, or that
/// it turns on, goes out next - from its first send, else through the send
/// it had coming, else from a first send picked as for a new one. Nothing
/// when the schedule stays as it was, or the write sets `nextSendAt` itself.
pub fn update_write(
    write: &ScheduleColumns<'_>,
    stored: &ScheduleColumns<'_>,
    now: DateTime<Utc>,
) -> ScheduleWrite {
    if !is_reschedule_write(write) || write.next_send_at.is_some() {
        return ScheduleWrite::default();
    }
    let stored_recurring = to_recurring(stored.recurring_interval);
    let stored_start = to_date(stored.send_first_report_at);
    let stored_timezone = get_timezone(stored.timezone);
    let recurring = if write.recurring_interval.is_some() {
        to_recurring(write.recurring_interval)
    } else {
        stored_recurring
    };
    let start = if write.send_first_report_at.is_some() {
        to_date(write.send_first_report_at)
    } else {
        stored_start
    };
    let timezone = if write.timezone.is_some() {
        get_timezone(write.timezone)
    } else {
        stored_timezone.clone()
    };
    let is_rescheduled = !is_same_recurring(recurring.as_ref(), stored_recurring.as_ref())
        || start != stored_start
        || timezone != stored_timezone;
    let is_turning_on = write.is_enabled == Some(&Value::Bool(true))
        && stored.is_enabled == Some(&Value::Bool(false));
    let Some(recurring) = recurring else {
        return ScheduleWrite::default();
    };
    if !is_rescheduled && !is_turning_on {
        return ScheduleWrite::default();
    }
    let zone = known_zone(&timezone);
    let next_send_at = if start.is_some() {
        next_send_date(start, Some(&recurring), &timezone, now)
    } else if let Some(upcoming) = to_date(stored.next_send_at) {
        Some(occurrence_through(upcoming, &recurring, now, zone))
    } else {
        next_send_date(
            Some(default_first_send_date(zone, now, recurring.interval_type)),
            Some(&recurring),
            &timezone,
            now,
        )
    };
    ScheduleWrite {
        next_send_at,
        ..ScheduleWrite::default()
    }
}

/// Node's `LEGACY_TIMEZONE_NAMES`: an old name and the zone it names now.
const LEGACY_TIMEZONE_NAMES: &[(&str, &str)] = &[
    ("Australia/ACT", "Australia/Sydney"),
    ("Australia/LHI", "Australia/Lord_Howe"),
    ("Australia/North", "Australia/Darwin"),
    ("Australia/NSW", "Australia/Sydney"),
    ("Australia/Queensland", "Australia/Brisbane"),
    ("Australia/South", "Australia/Adelaide"),
    ("Australia/Tasmania", "Australia/Hobart"),
    ("Australia/Victoria", "Australia/Melbourne"),
    ("Australia/West", "Australia/Perth"),
    ("Australia/Yancowinna", "Australia/Broken_Hill"),
    ("Brazil/Acre", "America/Rio_Branco"),
    ("Brazil/DeNoronha", "America/Noronha"),
    ("Brazil/East", "America/Sao_Paulo"),
    ("Brazil/West", "America/Manaus"),
    ("Canada/Atlantic", "America/Halifax"),
    ("Canada/Central", "America/Winnipeg"),
    ("Canada/Eastern", "America/Toronto"),
    ("Canada/Mountain", "America/Edmonton"),
    ("Canada/Newfoundland", "America/St_Johns"),
    ("Canada/Pacific", "America/Vancouver"),
    ("Canada/Saskatchewan", "America/Regina"),
    ("Canada/Yukon", "America/Whitehorse"),
    ("Chile/Continental", "America/Santiago"),
    ("Chile/EasterIsland", "Pacific/Easter"),
    ("Cuba", "America/Havana"),
    ("Egypt", "Africa/Cairo"),
    ("Eire", "Europe/Dublin"),
    ("GB", "Europe/London"),
    ("GB-Eire", "Europe/London"),
    ("Hongkong", "Asia/Hong_Kong"),
    ("Iceland", "Atlantic/Reykjavik"),
    ("Iran", "Asia/Tehran"),
    ("Israel", "Asia/Jerusalem"),
    ("Jamaica", "America/Jamaica"),
    ("Japan", "Asia/Tokyo"),
    ("Kwajalein", "Pacific/Kwajalein"),
    ("Libya", "Africa/Tripoli"),
    ("Mexico/BajaNorte", "America/Tijuana"),
    ("Mexico/BajaSur", "America/Mazatlan"),
    ("Mexico/General", "America/Mexico_City"),
    ("Navajo", "America/Denver"),
    ("NZ", "Pacific/Auckland"),
    ("NZ-CHAT", "Pacific/Chatham"),
    ("Poland", "Europe/Warsaw"),
    ("Portugal", "Europe/Lisbon"),
    ("PRC", "Asia/Shanghai"),
    ("ROC", "Asia/Taipei"),
    ("ROK", "Asia/Seoul"),
    ("Singapore", "Asia/Singapore"),
    ("Turkey", "Europe/Istanbul"),
    ("US/Alaska", "America/Anchorage"),
    ("US/Aleutian", "America/Adak"),
    ("US/Arizona", "America/Phoenix"),
    ("US/Central", "America/Chicago"),
    ("US/East-Indiana", "America/Indiana/Indianapolis"),
    ("US/Eastern", "America/New_York"),
    ("US/Hawaii", "Pacific/Honolulu"),
    ("US/Indiana-Starke", "America/Indiana/Knox"),
    ("US/Michigan", "America/Detroit"),
    ("US/Mountain", "America/Denver"),
    ("US/Pacific", "America/Los_Angeles"),
    ("US/Samoa", "Pacific/Pago_Pago"),
    ("W-SU", "Europe/Moscow"),
    ("America/Buenos_Aires", "America/Argentina/Buenos_Aires"),
    ("America/Catamarca", "America/Argentina/Catamarca"),
    ("America/Cordoba", "America/Argentina/Cordoba"),
    ("America/Indianapolis", "America/Indiana/Indianapolis"),
    ("America/Jujuy", "America/Argentina/Jujuy"),
    ("America/Knox_IN", "America/Indiana/Knox"),
    ("America/Louisville", "America/Kentucky/Louisville"),
    ("America/Mendoza", "America/Argentina/Mendoza"),
    ("America/Virgin", "America/St_Thomas"),
    ("Pacific/Samoa", "Pacific/Pago_Pago"),
    ("Africa/Asmera", "Africa/Asmara"),
    ("America/Godthab", "America/Nuuk"),
    ("Asia/Ashkhabad", "Asia/Ashgabat"),
    ("Asia/Calcutta", "Asia/Kolkata"),
    ("Asia/Chungking", "Asia/Shanghai"),
    ("Asia/Dacca", "Asia/Dhaka"),
    ("Asia/Istanbul", "Europe/Istanbul"),
    ("Asia/Katmandu", "Asia/Kathmandu"),
    ("Asia/Macao", "Asia/Macau"),
    ("Asia/Rangoon", "Asia/Yangon"),
    ("Asia/Saigon", "Asia/Ho_Chi_Minh"),
    ("Asia/Thimbu", "Asia/Thimphu"),
    ("Asia/Ujung_Pandang", "Asia/Makassar"),
    ("Asia/Ulan_Bator", "Asia/Ulaanbaatar"),
    ("Atlantic/Faeroe", "Atlantic/Faroe"),
    ("Europe/Kiev", "Europe/Kyiv"),
    ("Europe/Nicosia", "Asia/Nicosia"),
    ("Pacific/Ponape", "Pacific/Pohnpei"),
    ("Pacific/Truk", "Pacific/Chuuk"),
    ("Africa/Timbuktu", "Africa/Bamako"),
    (
        "America/Argentina/ComodRivadavia",
        "America/Argentina/Catamarca",
    ),
    ("America/Atka", "America/Adak"),
    ("America/Coral_Harbour", "America/Atikokan"),
    ("America/Ensenada", "America/Tijuana"),
    ("America/Fort_Wayne", "America/Indiana/Indianapolis"),
    ("America/Montreal", "America/Toronto"),
    ("America/Nipigon", "America/Toronto"),
    ("America/Pangnirtung", "America/Iqaluit"),
    ("America/Porto_Acre", "America/Rio_Branco"),
    ("America/Rainy_River", "America/Winnipeg"),
    ("America/Rosario", "America/Argentina/Cordoba"),
    ("America/Santa_Isabel", "America/Tijuana"),
    ("America/Shiprock", "America/Denver"),
    ("America/Thunder_Bay", "America/Toronto"),
    ("America/Yellowknife", "America/Edmonton"),
    ("Antarctica/South_Pole", "Antarctica/McMurdo"),
    ("Asia/Choibalsan", "Asia/Ulaanbaatar"),
    ("Asia/Chongqing", "Asia/Shanghai"),
    ("Asia/Harbin", "Asia/Shanghai"),
    ("Asia/Kashgar", "Asia/Urumqi"),
    ("Asia/Tel_Aviv", "Asia/Jerusalem"),
    ("Atlantic/Jan_Mayen", "Arctic/Longyearbyen"),
    ("Australia/Canberra", "Australia/Sydney"),
    ("Australia/Currie", "Australia/Hobart"),
    ("Europe/Belfast", "Europe/London"),
    ("Europe/Tiraspol", "Europe/Chisinau"),
    ("Europe/Uzhgorod", "Europe/Kyiv"),
    ("Europe/Zaporozhye", "Europe/Kyiv"),
    ("Pacific/Enderbury", "Pacific/Kanton"),
    ("Pacific/Johnston", "Pacific/Honolulu"),
    ("Pacific/Yap", "Pacific/Chuuk"),
    ("CET", "Europe/Brussels"),
    ("CST6CDT", "America/Chicago"),
    ("EET", "Europe/Athens"),
    ("EST", "America/Panama"),
    ("EST5EDT", "America/New_York"),
    ("HST", "Pacific/Honolulu"),
    ("MET", "Europe/Brussels"),
    ("MST", "America/Phoenix"),
    ("MST7MDT", "America/Denver"),
    ("PST8PDT", "America/Los_Angeles"),
    ("WET", "Europe/Lisbon"),
    ("Etc/GMT", "GMT"),
    ("Etc/GMT-0", "GMT"),
    ("Etc/GMT+0", "GMT"),
    ("Etc/GMT0", "GMT"),
    ("Etc/Greenwich", "GMT"),
    ("Etc/UCT", "UTC"),
    ("Etc/Universal", "UTC"),
    ("Etc/UTC", "UTC"),
    ("Etc/Zulu", "UTC"),
    ("GMT-0", "GMT"),
    ("GMT+0", "GMT"),
    ("GMT0", "GMT"),
    ("Greenwich", "GMT"),
    ("UCT", "UTC"),
    ("Universal", "UTC"),
    ("Zulu", "UTC"),
    ("US/Pacific-New", "America/Los_Angeles"),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        parse_date_time(text).unwrap_or_default()
    }

    fn every(interval_type: &str, interval_count: f64) -> Recurring {
        Recurring {
            interval_type: IntervalType::from_name(interval_type).unwrap_or(IntervalType::Day),
            interval_count,
        }
    }

    fn zone(name: &str) -> Tz {
        known_zone(name)
    }

    fn iso(at: DateTime<Utc>) -> String {
        at.to_rfc3339_opts(SecondsFormat::Millis, true)
    }

    // Each expectation below is what Node's code printed with moment 2.30.1
    // and moment-timezone 0.6.6, the versions Node's server ran.

    #[test]
    fn an_occurrence_keeps_the_zone_s_wall_clock_and_a_month_s_end() {
        let cases = [
            (
                "2026-01-31T09:00:00.000Z",
                "Month",
                1.0,
                1,
                "UTC",
                "2026-02-28T09:00:00.000Z",
            ),
            (
                "2026-01-31T09:00:00.000Z",
                "Month",
                1.0,
                2,
                "UTC",
                "2026-03-31T09:00:00.000Z",
            ),
            (
                "2026-03-31T08:00:00.000Z",
                "Month",
                1.0,
                1,
                "Europe/Berlin",
                "2026-04-30T08:00:00.000Z",
            ),
            (
                "2026-03-02T14:00:00.000Z",
                "Week",
                1.0,
                1,
                "America/New_York",
                "2026-03-09T13:00:00.000Z",
            ),
            (
                "2026-03-07T07:30:00.000Z",
                "Day",
                1.0,
                1,
                "America/New_York",
                "2026-03-08T07:30:00.000Z",
            ),
            (
                "2026-10-31T13:00:00.000Z",
                "Week",
                2.0,
                1,
                "Europe/London",
                "2026-11-14T13:00:00.000Z",
            ),
            (
                "2024-02-29T09:00:00.000Z",
                "Year",
                1.0,
                1,
                "UTC",
                "2025-02-28T09:00:00.000Z",
            ),
            (
                "2026-03-08T05:00:00.000Z",
                "Hour",
                3.0,
                1,
                "America/New_York",
                "2026-03-08T08:00:00.000Z",
            ),
            (
                "2026-11-01T05:30:00.000Z",
                "Day",
                1.0,
                1,
                "America/New_York",
                "2026-11-02T06:30:00.000Z",
            ),
            (
                "2026-03-14T07:30:00.000Z",
                "Week",
                1.0,
                1,
                "America/New_York",
                "2026-03-21T07:30:00.000Z",
            ),
        ];
        for (start, unit, count, index, tz, expected) in cases {
            assert_eq!(
                iso(occurrence(at(start), &every(unit, count), index, zone(tz))),
                expected,
                "{start} {unit} {count} {index} {tz}"
            );
        }
    }

    #[test]
    fn the_next_time_is_the_first_after() {
        let cases = [
            (
                "2026-01-05T09:00:00.000Z",
                "Week",
                1.0,
                "2026-12-16T10:00:00.000Z",
                "UTC",
                "2026-12-21T09:00:00.000Z",
            ),
            (
                "2026-01-05T08:00:00.000Z",
                "Week",
                1.0,
                "2026-12-16T10:00:00.000Z",
                "Europe/Berlin",
                "2026-12-21T08:00:00.000Z",
            ),
            (
                "2026-01-31T09:00:00.000Z",
                "Month",
                1.0,
                "2026-12-16T10:00:00.000Z",
                "UTC",
                "2026-12-31T09:00:00.000Z",
            ),
            (
                "2026-01-31T09:00:00.000Z",
                "Month",
                1.0,
                "2026-02-28T09:00:00.000Z",
                "UTC",
                "2026-03-31T09:00:00.000Z",
            ),
            (
                "2026-01-01T14:00:00.000Z",
                "Month",
                3.0,
                "2026-12-16T10:00:00.000Z",
                "America/New_York",
                "2027-01-01T14:00:00.000Z",
            ),
            (
                "2027-01-04T09:00:00.000Z",
                "Week",
                1.0,
                "2026-12-16T10:00:00.000Z",
                "UTC",
                "2027-01-04T09:00:00.000Z",
            ),
            (
                "2026-12-14T09:00:00.000Z",
                "Week",
                1.0,
                "2026-12-14T09:00:00.000Z",
                "UTC",
                "2026-12-21T09:00:00.000Z",
            ),
            (
                "2026-03-01T07:30:00.000Z",
                "Day",
                1.0,
                "2026-03-08T07:00:00.000Z",
                "America/New_York",
                "2026-03-08T07:30:00.000Z",
            ),
            (
                "2025-12-16T10:00:00.000Z",
                "Hour",
                5.0,
                "2026-12-16T10:00:00.000Z",
                "Asia/Kolkata",
                "2026-12-16T15:00:00.000Z",
            ),
            (
                "2020-02-29T09:00:00.000Z",
                "Year",
                1.0,
                "2026-12-16T10:00:00.000Z",
                "UTC",
                "2027-02-28T09:00:00.000Z",
            ),
            (
                "2026-01-05T09:00:00.000Z",
                "Week",
                1.5,
                "2026-12-16T10:00:00.000Z",
                "UTC",
                "2026-12-21T09:00:00.000Z",
            ),
        ];
        for (start, unit, count, after, tz, expected) in cases {
            assert_eq!(
                iso(next_date_after(
                    at(start),
                    &every(unit, count),
                    at(after),
                    zone(tz)
                )),
                expected,
                "{start} {unit} {count} {after} {tz}"
            );
        }
    }

    /// The job that sends them goes through every project's: one that is due again at once would
    /// be sent every minute, and one that takes a million steps would hold up the others.
    #[test]
    fn an_interval_longer_than_the_calendar_has_no_send_after_the_first() {
        let first = at("2026-01-31T09:00:00.000Z");
        let now = at("2026-02-01T09:00:00.000Z");
        for unit in ["Hour", "Day", "Week", "Month", "Year"] {
            for count in [99_999_999_999.0, 1e12] {
                let recurring = every(unit, count);
                let index = occurrence_index_after(first, &recurring, now, zone("UTC"));
                assert_eq!(index, 1, "{unit} {count}");
                let next = next_send_after_due(
                    first,
                    Some(&recurring.to_json()),
                    Some(&date_value(first)),
                    None,
                    now,
                );
                assert_eq!(next, Some(ou_tz::latest()), "{unit} {count}");
            }
        }
        // And one that a date holds still, and no column does.
        let recurring = every("Year", 200_000.0);
        let next = next_date_after(first, &recurring, now, zone("Europe/Berlin"));
        assert_eq!(next, ou_tz::latest());
    }

    /// The last day a date can hold is over in UTC while a clock west of it reads its evening.
    #[test]
    fn a_send_on_the_last_evening_a_date_can_hold_is_the_last_time_kept() {
        for (first, tz, unit, count) in [
            // 23:00 in New York, and 17:00 in Los Angeles.
            (
                "2027-01-01T04:00:00.000Z",
                "America/New_York",
                "Year",
                260_116.0,
            ),
            (
                "2027-01-01T04:00:00.000Z",
                "America/New_York",
                "Month",
                3_121_392.0,
            ),
            (
                "2026-12-08T04:00:00.000Z",
                "America/New_York",
                "Week",
                13_572_206.0,
            ),
            (
                "2027-01-01T04:00:00.000Z",
                "America/New_York",
                "Day",
                95_005_418.0,
            ),
            (
                "2027-01-15T01:00:00.000Z",
                "America/Los_Angeles",
                "Day",
                95_005_404.0,
            ),
        ] {
            let (first, recurring) = (at(first), every(unit, count));
            let clock = wall_clock(first, zone(tz));
            let next = add_to_wall_clock(clock, recurring.interval_type, recurring.count());
            let day = next.map(|clock| clock.date());
            assert_eq!(day, Some(NaiveDate::MAX), "{unit} in {tz}");
            let next = next_send_after_due(
                first,
                Some(&recurring.to_json()),
                Some(&date_value(first)),
                Some(&json!(tz)),
                first,
            );
            assert_eq!(next, Some(ou_tz::latest()), "{unit} in {tz}");
        }
        // And the first day's morning is the day before, east of UTC.
        let first_morning = NaiveDate::MIN.and_time(NaiveTime::MIN);
        let read = resolve_local(first_morning, zone("Asia/Tokyo"));
        assert_eq!(read, DateTime::<Utc>::MIN_UTC);
    }

    #[test]
    fn a_first_send_is_the_next_period_s_start_at_nine() {
        let cases = [
            (
                "UTC",
                "2026-12-16T10:00:00.000Z",
                "Week",
                "2026-12-21T09:00:00.000Z",
            ),
            (
                "UTC",
                "2026-12-14T08:59:00.000Z",
                "Week",
                "2026-12-14T09:00:00.000Z",
            ),
            (
                "Europe/Berlin",
                "2026-12-16T10:00:00.000Z",
                "Week",
                "2026-12-21T08:00:00.000Z",
            ),
            (
                "America/New_York",
                "2026-12-16T10:00:00.000Z",
                "Month",
                "2027-01-01T14:00:00.000Z",
            ),
            (
                "America/New_York",
                "2026-12-01T13:59:00.000Z",
                "Month",
                "2026-12-01T14:00:00.000Z",
            ),
            (
                "Asia/Kolkata",
                "2026-12-16T10:10:00.000Z",
                "Hour",
                "2026-12-16T10:30:00.000Z",
            ),
            (
                "Asia/Kathmandu",
                "2026-12-16T10:10:00.000Z",
                "Hour",
                "2026-12-16T10:15:00.000Z",
            ),
            (
                "Pacific/Auckland",
                "2026-12-16T10:00:00.000Z",
                "Day",
                "2026-12-16T20:00:00.000Z",
            ),
            (
                "UTC",
                "2026-12-16T10:00:00.000Z",
                "Year",
                "2027-01-01T09:00:00.000Z",
            ),
        ];
        for (tz, after, unit, expected) in cases {
            let unit = IntervalType::from_name(unit).unwrap_or(IntervalType::Week);
            assert_eq!(
                iso(default_first_send_date(zone(tz), at(after), unit)),
                expected,
                "{tz} {after} {unit:?}"
            );
        }
    }

    #[test]
    fn units_between_are_counted_as_moment_counts_them() {
        let cases = [
            (
                "2026-12-16T10:00:00.000Z",
                "2027-03-31T09:00:00.000Z",
                "Month",
                "UTC",
                3,
            ),
            (
                "2026-12-31T10:00:00.000Z",
                "2027-02-28T09:00:00.000Z",
                "Month",
                "UTC",
                1,
            ),
            (
                "2026-01-31T10:00:00.000Z",
                "2026-03-30T10:00:00.000Z",
                "Month",
                "UTC",
                1,
            ),
            (
                "2026-03-07T12:00:00.000Z",
                "2026-03-09T11:00:00.000Z",
                "Day",
                "America/New_York",
                2,
            ),
            (
                "2026-03-07T12:00:00.000Z",
                "2026-03-21T11:30:00.000Z",
                "Week",
                "America/New_York",
                2,
            ),
            (
                "2025-12-16T10:00:00.000Z",
                "2027-12-16T09:00:00.000Z",
                "Year",
                "UTC",
                1,
            ),
        ];
        for (start, end, unit, tz, expected) in cases {
            let unit = IntervalType::from_name(unit).unwrap_or(IntervalType::Day);
            assert_eq!(
                calendar_units_between(at(start), at(end), unit, zone(tz)),
                expected,
                "{start} {end} {unit:?} {tz}"
            );
        }
    }

    #[test]
    fn a_rescheduled_report_runs_through_the_send_it_had_coming() {
        let cases = [
            (
                "2027-01-04T09:00:00.000Z",
                "Week",
                1.0,
                "UTC",
                "2026-12-21T09:00:00.000Z",
            ),
            (
                "2027-03-31T09:00:00.000Z",
                "Month",
                1.0,
                "UTC",
                "2026-12-30T09:00:00.000Z",
            ),
            (
                "2027-02-01T09:00:00.000Z",
                "Month",
                2.0,
                "Europe/Berlin",
                "2027-02-01T09:00:00.000Z",
            ),
            (
                "2026-12-01T09:00:00.000Z",
                "Week",
                1.0,
                "UTC",
                "2026-12-22T09:00:00.000Z",
            ),
            (
                "2027-05-31T08:00:00.000Z",
                "Month",
                1.0,
                "Europe/London",
                "2026-12-30T09:00:00.000Z",
            ),
        ];
        let now = at("2026-12-16T10:00:00.000Z");
        for (anchor, unit, count, tz, expected) in cases {
            assert_eq!(
                iso(occurrence_through(
                    at(anchor),
                    &every(unit, count),
                    now,
                    zone(tz)
                )),
                expected,
                "{anchor} {unit} {count} {tz}"
            );
        }
    }

    #[test]
    fn an_interval_is_read_as_node_reads_it() {
        let weekly = json!({"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": {"_type": "PositiveNumber", "value": 1}}});
        assert_eq!(to_recurring(Some(&weekly)), Some(Recurring::weekly()));
        assert_eq!(Recurring::weekly().to_json(), weekly);
        let plain =
            json!({"_type": "Recurring", "value": {"intervalType": "Month", "intervalCount": 2}});
        assert_eq!(
            to_recurring(Some(&plain)).map(|r| (r.interval_type, r.interval_count)),
            Some((IntervalType::Month, 2.0))
        );
        let text = json!({"_type": "Recurring", "value": {"intervalType": "Month", "intervalCount": " 3 weeks"}});
        assert_eq!(
            to_recurring(Some(&text)).map(|r| r.interval_count),
            Some(3.0)
        );
        let unnamed = json!({"_type": "Recurring", "value": {"intervalCount": 0}});
        assert_eq!(
            to_recurring(Some(&unnamed)).map(|r| (r.interval_type, r.interval_count)),
            Some((IntervalType::Day, 1.0))
        );
        for refused in [
            json!(null),
            json!("Week"),
            json!({"_type": "Recurring"}),
            json!({"_type": "Recurring", "value": {"intervalType": "Fortnight"}}),
            json!({"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": -1}}),
            json!({"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": 0.5}}),
            json!({"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": "x"}}),
            json!({"value": {"intervalType": "Week"}}),
        ] {
            assert_eq!(to_recurring(Some(&refused)), None, "{refused}");
        }
    }

    #[test]
    fn a_zone_is_found_by_any_case_and_an_old_name_by_its_new_one() {
        assert_eq!(
            to_timezone(Some(&json!(" europe/berlin "))),
            Some("Europe/Berlin".to_string())
        );
        assert_eq!(
            to_timezone(Some(&json!("Asia/Calcutta"))),
            Some("Asia/Calcutta".to_string())
        );
        assert_eq!(
            to_current_timezone(Some(&json!("asia/calcutta"))),
            Some("Asia/Kolkata".to_string())
        );
        assert_eq!(
            to_current_timezone(Some(&json!("US/Eastern"))),
            Some("America/New_York".to_string())
        );
        assert_eq!(to_timezone(Some(&json!("Mars/Olympus"))), None);
        assert_eq!(to_timezone(Some(&json!(""))), None);
        assert_eq!(to_timezone(Some(&json!(3))), None);
        assert_eq!(get_timezone(None), "UTC");
    }

    #[test]
    fn a_write_s_problem_is_named() {
        let bad_date = json!("next monday");
        let columns = ScheduleColumns {
            send_first_report_at: Some(&bad_date),
            ..ScheduleColumns::default()
        };
        assert_eq!(write_problem(&columns), Some(FIRST_SEND_PROBLEM));
        let empty = json!("");
        let interval = json!({"_type": "Recurring", "value": {"intervalType": "Fortnight"}});
        let columns = ScheduleColumns {
            send_first_report_at: Some(&empty),
            recurring_interval: Some(&interval),
            ..ScheduleColumns::default()
        };
        assert_eq!(write_problem(&columns), Some(RECURRING_PROBLEM));
        let tz = json!("Mars/Olympus");
        let columns = ScheduleColumns {
            timezone: Some(&tz),
            ..ScheduleColumns::default()
        };
        assert_eq!(write_problem(&columns), Some(TIMEZONE_PROBLEM));
        let null = Value::Null;
        let columns = ScheduleColumns {
            timezone: Some(&null),
            recurring_interval: Some(&null),
            send_first_report_at: Some(&null),
            ..ScheduleColumns::default()
        };
        assert_eq!(write_problem(&columns), None);
    }

    #[test]
    fn a_new_schedule_is_weekly_from_next_monday_at_nine_in_its_creator_s_zone() {
        let now = at("2026-12-16T10:00:00.000Z");
        let written = create_write(
            &ScheduleColumns::default(),
            now,
            Some(&json!("Europe/Berlin")),
        );
        assert_eq!(
            written,
            ScheduleWrite {
                recurring_interval: Some(Recurring::weekly()),
                send_first_report_at: Some(at("2026-12-21T08:00:00.000Z")),
                next_send_at: Some(at("2026-12-21T08:00:00.000Z")),
                timezone: Some("Europe/Berlin".to_string()),
            }
        );
        let monthly =
            json!({"_type": "Recurring", "value": {"intervalType": "Month", "intervalCount": 1}});
        let first = json!("2026-11-01T09:00:00.000Z");
        let tz = json!("UTC");
        let columns = ScheduleColumns {
            recurring_interval: Some(&monthly),
            send_first_report_at: Some(&first),
            timezone: Some(&tz),
            ..ScheduleColumns::default()
        };
        assert_eq!(
            create_write(&columns, now, Some(&json!("Europe/Berlin"))),
            ScheduleWrite {
                next_send_at: Some(at("2027-01-01T09:00:00.000Z")),
                ..ScheduleWrite::default()
            }
        );
        let mut data = Map::new();
        written.apply(&mut data);
        assert_eq!(
            data.get("nextSendAt"),
            Some(&json!("2026-12-21T08:00:00.000Z"))
        );
        assert_eq!(data.get("timezone"), Some(&json!("Europe/Berlin")));
    }

    #[test]
    fn a_changed_schedule_or_a_report_turned_on_is_sent_on_its_new_times() {
        let now = at("2026-12-16T10:00:00.000Z");
        let weekly = Recurring::weekly().to_json();
        let monthly =
            json!({"_type": "Recurring", "value": {"intervalType": "Month", "intervalCount": 1}});
        let first = json!("2026-01-05T09:00:00.000Z");
        let next = json!("2026-12-21T09:00:00.000Z");
        let utc = json!("UTC");
        let off = json!(false);
        let stored = ScheduleColumns {
            recurring_interval: Some(&weekly),
            send_first_report_at: Some(&first),
            next_send_at: Some(&next),
            is_enabled: Some(&off),
            timezone: Some(&utc),
        };
        // Monthly from the 5th of January: the 5th of each month.
        let write = ScheduleColumns {
            recurring_interval: Some(&monthly),
            ..ScheduleColumns::default()
        };
        assert_eq!(
            update_write(&write, &stored, now).next_send_at,
            Some(at("2027-01-05T09:00:00.000Z"))
        );
        // The same schedule again: nothing changes.
        let write = ScheduleColumns {
            recurring_interval: Some(&weekly),
            ..ScheduleColumns::default()
        };
        assert_eq!(update_write(&write, &stored, now), ScheduleWrite::default());
        // Turned on: the next Monday.
        let on = json!(true);
        let write = ScheduleColumns {
            is_enabled: Some(&on),
            ..ScheduleColumns::default()
        };
        assert_eq!(
            update_write(&write, &stored, now).next_send_at,
            Some(at("2026-12-21T09:00:00.000Z"))
        );
        // A write that sets nextSendAt itself is left as it is.
        let write = ScheduleColumns {
            is_enabled: Some(&on),
            next_send_at: Some(&next),
            ..ScheduleColumns::default()
        };
        assert_eq!(update_write(&write, &stored, now), ScheduleWrite::default());
        // A first send taken away: through the send it had coming.
        let null = Value::Null;
        let write = ScheduleColumns {
            recurring_interval: Some(&monthly),
            send_first_report_at: Some(&null),
            ..ScheduleColumns::default()
        };
        assert_eq!(
            update_write(&write, &stored, now).next_send_at,
            Some(at("2026-12-21T09:00:00.000Z"))
        );
    }

    #[test]
    fn a_due_report_goes_out_next_on_its_schedule_after_now() {
        let weekly = Recurring::weekly().to_json();
        let first = json!("2026-01-05T09:00:00.000Z");
        let berlin = json!("Europe/Berlin");
        // Due last Monday and sent today: next Monday, at 09:00 in Berlin.
        assert_eq!(
            next_send_after_due(
                at("2026-12-14T08:00:00.000Z"),
                Some(&weekly),
                Some(&first),
                Some(&berlin),
                at("2026-12-16T10:00:00.000Z"),
            ),
            Some(at("2026-12-21T09:00:00.000Z"))
        );
        // No first send: from when it was due.
        assert_eq!(
            next_send_after_due(
                at("2026-12-14T09:00:00.000Z"),
                Some(&weekly),
                None,
                None,
                at("2026-12-14T09:00:30.000Z"),
            ),
            Some(at("2026-12-21T09:00:00.000Z"))
        );
        assert_eq!(
            next_send_after_due(
                at("2026-12-14T09:00:00.000Z"),
                Some(&json!({"_type": "Recurring", "value": {"intervalType": "Fortnight"}})),
                None,
                None,
                at("2026-12-14T09:00:30.000Z"),
            ),
            None
        );
    }

    #[test]
    fn an_interval_of_any_count_makes_a_time() {
        let start = at("2026-12-17T10:00:00.000Z");
        for unit in ["Hour", "Day", "Week", "Month", "Year"] {
            for count in [2_147_483_647.0, 9_007_199_254_740_991.0] {
                let recurring = every(unit, count);
                for index in [1, 2_000, i64::MAX] {
                    assert!(
                        occurrence(start, &recurring, index, Tz::UTC) >= start,
                        "{unit}"
                    );
                }
            }
            let kind = IntervalType::from_name(unit).unwrap_or(IntervalType::Day);
            for count in [i64::MAX, i64::MIN + 1] {
                let moved = add_calendar_units(start, kind, count, Tz::UTC);
                assert!(
                    (ou_tz::EARLIEST..=ou_tz::latest()).contains(&moved),
                    "{unit} {count}"
                );
            }
        }
    }

    #[test]
    fn a_date_is_read_in_the_forms_clients_send_it_in() {
        for text in [
            "2026-10-05T03:30:00.000Z",
            "2026-10-05T09:00:00+05:30",
            "2026-10-05T09:00:00+0530",
            "2026-10-05T09:00+05:30",
            "2026-10-05 03:30:00+00",
            "2026-10-05 03:30",
            "Mon, 05 Oct 2026 03:30:00 GMT",
        ] {
            let read = parse_date_time(text).map(iso);
            assert_eq!(read.as_deref(), Some("2026-10-05T03:30:00.000Z"), "{text}");
        }
        for text in ["", "soon", "2026-13-05", "tomorrow at 9"] {
            assert_eq!(parse_date_time(text), None, "{text}");
        }
    }

    #[test]
    fn interval_names_signed_ints_date_coercion_and_hour_steps_cover_edge_paths() {
        for (kind, name) in [
            (IntervalType::Hour, "Hour"),
            (IntervalType::Day, "Day"),
            (IntervalType::Week, "Week"),
            (IntervalType::Month, "Month"),
            (IntervalType::Year, "Year"),
        ] {
            assert_eq!(kind.as_str(), name);
        }
        assert_eq!(parse_int("+42"), Some(42.0));
        assert_eq!(parse_int("-7"), Some(-7.0));
        assert_eq!(parse_int("not-a-num"), None);
        assert_eq!(
            to_date(Some(&json!(1_700_000_000_000_i64))),
            DateTime::from_timestamp_millis(1_700_000_000_000)
        );
        assert!(to_date(Some(&json!({
            "_type": "DateTime",
            "value": "2026-04-01T12:00:00.000Z"
        })))
        .is_some());
        assert!(to_date(Some(&json!("2026-04-01"))).is_some());
        assert!(to_date(Some(&json!("2026-04-01 12:30:00"))).is_some());
        assert!(to_date(Some(&json!(false))).is_none());
        let start = at("2026-04-01T00:00:00.000Z");
        let hourly = every("Hour", 2.0);
        assert!(occurrence(start, &hourly, 3, Tz::UTC) > start);
        let from_str_count = json!({
            "_type": "Recurring",
            "value": { "intervalType": "Day", "intervalCount": "3" }
        });
        assert!(next_send_after_due(start, Some(&from_str_count), None, None, start).is_some());
        // Invalid intervalType falls back cleanly.
        assert!(next_send_after_due(start, Some(&json!(123)), None, None, start).is_none());
    }

    /// Regression for #21736: a reminder "1 month before" (or 2 months / 2 years across a leap day)
    /// steps in calendar months, so after the Dec 28 reminder for a Jan 28 event fires, no second
    /// reminder is scheduled for Dec 29 (30 days before).
    #[test]
    fn before_event_reminders_use_calendar_months_and_years_without_duplicate_next_day() {
        let one_month = json!([
            {
                "_type": "Recurring",
                "value": {
                    "intervalType": "Month",
                    "intervalCount": { "_type": "PositiveNumber", "value": 1 }
                }
            }
        ]);
        let starts_jan_28 = at("2027-01-28T10:44:00.000Z");
        let before_send = at("2026-12-28T10:42:00.000Z");
        let at_send = at("2026-12-28T10:44:00.000Z");

        assert_eq!(
            next_subscriber_notification_before_event(starts_jan_28, Some(&one_month), before_send),
            Some(at_send)
        );
        assert_eq!(
            next_subscriber_notification_before_event(starts_jan_28, Some(&one_month), at_send),
            None
        );

        // Two months before Feb 28 (31-day Dec + 31-day Jan = 62 days, not 60):
        let two_months = json!([
            { "intervalType": "Month", "intervalCount": 2 }
        ]);
        let starts_feb_28 = at("2027-02-28T10:44:00.000Z");
        assert_eq!(
            next_subscriber_notification_before_event(
                starts_feb_28,
                Some(&two_months),
                before_send
            ),
            Some(at_send)
        );
        assert_eq!(
            next_subscriber_notification_before_event(starts_feb_28, Some(&two_months), at_send),
            None
        );

        // Two years across a leap day (2028-02-29): Dec 28 2026 -> Dec 28 2028 is 731 days, not 730.
        let two_years = json!([
            { "intervalType": "Year", "intervalCount": 2 }
        ]);
        let starts_2028 = at("2028-12-28T10:44:00.000Z");
        assert_eq!(
            next_subscriber_notification_before_event(starts_2028, Some(&two_years), before_send),
            Some(at_send)
        );
        assert_eq!(
            next_subscriber_notification_before_event(starts_2028, Some(&two_years), at_send),
            None
        );

        // Overflowing month/year counts never wrap back to starts_at as a future reminder.
        let huge = json!([
            { "intervalType": "Month", "intervalCount": i32::MAX },
            { "intervalType": "Year", "intervalCount": 1_000_000_000 }
        ]);
        assert_eq!(
            next_subscriber_notification_before_event(starts_jan_28, Some(&huge), before_send),
            None
        );
    }
}
