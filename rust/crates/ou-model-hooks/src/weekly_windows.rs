//! The hours a write sends and a record holds: a schedule layer's restriction times, an on-call
//! rule's working hours and the service hours of an SLO or a status page, all Node's
//! `RestrictionTimes` (`RestrictionTimes.ts`, `WeeklyWindowDays.ts`).
//!
//! A window of the week is `{startDay, startTime, endDay, endTime}`, and each end's time is a
//! moment. What is on call, or pages, is read from the moments alone: the day of the week and
//! the time of day each is at on the clock of the record's time zone. The days a window names
//! are never read for that, so a write is held to them here: a time on another day than its
//! window names is refused, in words that name the window, the day its time is on and a date
//! to send instead. A day left out is filled in from its time, and a window the record holds
//! already is not judged again.

use crate::js;
use chrono::{
    DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, SecondsFormat, Timelike,
    Utc, Weekday,
};
use ou_db_pg::DbError;
use ou_tz::Tz;
use ou_wire::{LEGACY_RESTRICTION_TYPE_KEY, RESTRICTION_TYPE_KEY};
use serde_json::{json, Map, Value};

/// The types a restriction may have, as a refusal spells them.
const SPELLED_TYPES: &str = "None (on call around the clock), Daily or Weekly";

/// A moment as the API writes one.
const MOMENT_EXAMPLE: &str = r#"{"_type": "DateTime", "value": "2026-01-05T09:00:00Z"}"#;

/// How a layer's restriction is named in a refusal.
const LAYER_FIELD: &str = "restrictionTimes";

/// The two ends of a window of the week: where the day each names is, and its time.
const WINDOW_ENDS: [(&str, &str); 2] = [("startDay", "startTime"), ("endDay", "endTime")];

const MINUTES_IN_A_DAY: i64 = 24 * 60;

/// The most windows of the week a record has: one for each hour of it, and some to spare. Whoever
/// asks who is on call, or whether hours are open, reads them all.
const MAX_WEEKLY_WINDOWS: usize = 200;

/// How far a time zone's clock is from UTC, at most: UTC-12 to UTC+14.
const EARLIEST_ZONE_OFFSET_MINUTES: i64 = -12 * 60;
const LATEST_ZONE_OFFSET_MINUTES: i64 = 14 * 60;

/// Whether a record is on call around the clock, in a window of every day, or in windows of
/// the week.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RestrictionType {
    None,
    Daily,
    Weekly,
}

impl RestrictionType {
    fn name(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Daily => "Daily",
            Self::Weekly => "Weekly",
        }
    }

    fn read(value: &Value) -> Option<Self> {
        let name = value.as_str()?;
        [Self::None, Self::Daily, Self::Weekly]
            .into_iter()
            .find(|kind| kind.name() == name)
    }
}

/// A restriction, read: its type and the windows it holds, as they were written.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RestrictionTimes {
    pub(crate) restriction_type: RestrictionType,
    /// The window of the day, `{startTime, endTime}`; null when there is none.
    pub(crate) day: Value,
    /// The windows of the week.
    pub(crate) weekly: Vec<Value>,
}

impl RestrictionTimes {
    /// On call around the clock, as a new layer is.
    pub(crate) const fn around_the_clock() -> Self {
        Self {
            restriction_type: RestrictionType::None,
            day: Value::Null,
            weekly: Vec::new(),
        }
    }

    /// A restriction as it is stored or was sent (`RestrictionTimes.fromJSON`): one that names
    /// no type there is, is read for the hours it holds. `None` when it is no restriction.
    pub(crate) fn read(json: Option<&Value>) -> Option<Self> {
        let json = json?;
        if json.get("_type").and_then(Value::as_str) != Some("RestrictionTimes")
            || js::is_falsy(json.get("value"))
        {
            return None;
        }
        let named = |key| json.get("value")?.get(key).and_then(RestrictionType::read);
        let day = json.pointer("/value/dayRestrictionTimes").cloned();
        let weekly = json
            .pointer("/value/weeklyRestrictionTimes")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let day = day.unwrap_or(Value::Null);
        Some(Self {
            restriction_type: named(RESTRICTION_TYPE_KEY)
                .or_else(|| named(LEGACY_RESTRICTION_TYPE_KEY))
                .unwrap_or_else(|| inferred_type(&day, &weekly)),
            day,
            weekly,
        })
    }

    /// The restriction a write gives a schedule's layer (`RestrictionTimes.fromWrittenJSON`),
    /// or why it is refused: every way it could leave the layer on call at no time without
    /// saying so. `current` is the type the layer has now, for an update: of two spellings of
    /// the type that disagree, the one that differs from it is the change.
    pub(crate) fn read_written(
        json: &Value,
        current: Option<RestrictionType>,
    ) -> Result<Self, DbError> {
        if json.get("_type").and_then(Value::as_str) != Some("RestrictionTimes") {
            return Err(DbError::BadData(format!(
                "{LAYER_FIELD} must be {{\"_type\": \"RestrictionTimes\", \"value\": {{\"{RESTRICTION_TYPE_KEY}\": \"None\"}}}}, with {RESTRICTION_TYPE_KEY} {SPELLED_TYPES}."
            )));
        }
        let Some(value) = json.get("value").and_then(Value::as_object) else {
            return Err(DbError::BadData(format!(
                "{LAYER_FIELD}.value must be an object with {RESTRICTION_TYPE_KEY}: {SPELLED_TYPES}."
            )));
        };
        let restriction_type = written_type(value, current)?;
        match restriction_type {
            RestrictionType::None => {}
            RestrictionType::Daily => check_written_day(value)?,
            RestrictionType::Weekly => check_written_week(value)?,
        }
        let day = value.get("dayRestrictionTimes").cloned();
        let weekly = value
            .get("weeklyRestrictionTimes")
            .and_then(Value::as_array);
        Ok(Self {
            restriction_type,
            day: day.map_or(Value::Null, with_readable_times),
            weekly: weekly.cloned().unwrap_or_default(),
        })
    }

    /// The restriction as it is stored: its type under its name alone.
    pub(crate) fn to_json(&self) -> Value {
        json!({
            "_type": "RestrictionTimes",
            "value": {
                RESTRICTION_TYPE_KEY: self.restriction_type.name(),
                "dayRestrictionTimes": self.day,
                "weeklyRestrictionTimes": self.weekly,
            }
        })
    }

    /// The same hours on another zone's clock (`WeeklyWindowDays.moveWindowsToTimezone`):
    /// each time keeps its day of the week and its time of day.
    pub(crate) fn moved_to(&self, from: Tz, to: Tz) -> Self {
        let moved = |window: &Value| {
            let mut window = window.clone();
            for key in ["startTime", "endTime"] {
                if let Some(at) = read_time(window.get(key)) {
                    window[key] = moment_json(move_to_zone(at, from, to));
                }
            }
            window
        };
        Self {
            restriction_type: self.restriction_type,
            day: if self.day.is_object() {
                moved(&self.day)
            } else {
                Value::Null
            },
            weekly: self
                .weekly
                .iter()
                .map(|window| {
                    if window.is_object() {
                        moved(window)
                    } else {
                        window.clone()
                    }
                })
                .collect(),
        }
    }
}

/// The type of a restriction that names none (`inferRestrictionType`): windows of the week
/// make it Weekly, a window of the day that is open for some time makes it Daily, and nothing
/// usable makes it None.
fn inferred_type(day: &Value, weekly: &[Value]) -> RestrictionType {
    let is_open = |window: &Value, second: fn(DateTime<Utc>) -> u32| {
        matches!(
            (read_time(window.get("startTime")), read_time(window.get("endTime"))),
            (Some(start), Some(end)) if second(start) != second(end)
        )
    };
    if weekly.iter().any(|window| is_open(window, second_of_week)) {
        RestrictionType::Weekly
    } else if is_open(day, second_of_day) {
        RestrictionType::Daily
    } else {
        RestrictionType::None
    }
}

/// Whether a write spells its restriction's type in both ways, and names two of them.
pub(crate) fn spells_two_types(json: &Value) -> bool {
    let named = |key| {
        let named = json.get("value").and_then(|value| value.get(key));
        named.filter(|named| !named.is_null())
    };
    let (named, spelled_before) = (
        named(RESTRICTION_TYPE_KEY),
        named(LEGACY_RESTRICTION_TYPE_KEY),
    );
    named.is_some() && spelled_before.is_some() && named != spelled_before
}

/// The type a write names, or why it names none (`readWrittenType`).
fn written_type(
    value: &Map<String, Value>,
    current: Option<RestrictionType>,
) -> Result<RestrictionType, DbError> {
    let read = |key: &str| {
        match value.get(key).filter(|written| !written.is_null()) {
        None => Ok(None),
        Some(written) => RestrictionType::read(written).map(Some).ok_or_else(|| {
            DbError::BadData(format!(
                "{LAYER_FIELD}.value.{key} is \"{}\", which is not a restriction type. Set it to {SPELLED_TYPES}.",
                js::refused_value(&js::to_string(written))
            ))
        }),
    }
    };
    let named = read(RESTRICTION_TYPE_KEY)?;
    let spelled_before = read(LEGACY_RESTRICTION_TYPE_KEY)?;
    match (named, spelled_before) {
        (Some(named), Some(before)) if named != before => {
            if current == Some(before) {
                Ok(named)
            } else if current == Some(named) {
                Ok(before)
            } else {
                Err(DbError::BadData(format!(
                    "{LAYER_FIELD}.value names two restriction types: {RESTRICTION_TYPE_KEY} is \"{}\" and {LEGACY_RESTRICTION_TYPE_KEY} is \"{}\". Send {RESTRICTION_TYPE_KEY} alone: {LEGACY_RESTRICTION_TYPE_KEY} is its older spelling.",
                    named.name(),
                    before.name()
                )))
            }
        }
        (Some(kind), _) | (None, Some(kind)) => Ok(kind),
        (None, None) => {
            let unread = unread_keys(
                value,
                &[
                    RESTRICTION_TYPE_KEY,
                    LEGACY_RESTRICTION_TYPE_KEY,
                    "dayRestrictionTimes",
                    "weeklyRestrictionTimes",
                ],
                &format!("a restriction's keys are {RESTRICTION_TYPE_KEY}, dayRestrictionTimes and weeklyRestrictionTimes."),
            );
            Err(DbError::BadData(format!(
                "{LAYER_FIELD}.value.{RESTRICTION_TYPE_KEY} is missing. Set it to {SPELLED_TYPES}.{unread}"
            )))
        }
    }
}

/// The keys of a written value nothing reads, named in a sentence of their own that ends with
/// `known`, what its keys are; empty when it has none.
pub(crate) fn unread_keys(value: &Map<String, Value>, read: &[&str], known: &str) -> String {
    let unread: Vec<String> = value
        .keys()
        .filter(|key| !read.contains(&key.as_str()))
        .map(|key| format!("\"{}\"", js::refused_value(key)))
        .collect();
    match unread.len() {
        0 => String::new(),
        count => format!(
            " {} {} OneUptime reads: {known}",
            unread.join(", "),
            if count == 1 {
                "is not a key"
            } else {
                "are not keys"
            }
        ),
    }
}

/// A Daily restriction has a window of the day that is open for some time. The two times are
/// compared in UTC, which is the same whatever the zone.
fn check_written_day(value: &Map<String, Value>) -> Result<(), DbError> {
    let Some(day) = value.get("dayRestrictionTimes").and_then(Value::as_object) else {
        return Err(DbError::BadData(format!(
            "A Daily restriction needs {LAYER_FIELD}.value.dayRestrictionTimes: {{\"startTime\": ..., \"endTime\": ...}}, the window the layer is on call each day. For on call around the clock, set {RESTRICTION_TYPE_KEY} to None."
        )));
    };
    let name = format!("{LAYER_FIELD}.value.dayRestrictionTimes");
    let start = written_moment(day.get("startTime"), &format!("{name}.startTime"))?;
    let end = written_moment(day.get("endTime"), &format!("{name}.endTime"))?;
    if second_of_day(start) == second_of_day(end) {
        return Err(DbError::BadData(
            "Daily restriction 'From' and 'To' times cannot be the same. Choose a window with a positive duration, or set restrictions to None for 24/7 coverage."
                .to_string(),
        ));
    }
    Ok(())
}

/// A Weekly restriction has a list of windows, each open for some time.
fn check_written_week(value: &Map<String, Value>) -> Result<(), DbError> {
    let Some(windows) = value
        .get("weeklyRestrictionTimes")
        .and_then(Value::as_array)
    else {
        return Err(DbError::BadData(format!(
            "A Weekly restriction needs {LAYER_FIELD}.value.weeklyRestrictionTimes: a list of windows, each {{\"startDay\", \"startTime\", \"endDay\", \"endTime\"}}. For on call around the clock, set {RESTRICTION_TYPE_KEY} to None."
        )));
    };
    for (index, window) in windows.iter().enumerate() {
        let name = window_name(LAYER_FIELD, index);
        let Some(window) = window.as_object() else {
            return Err(DbError::BadData(format!(
                "{name} must be a window: {{\"startDay\", \"startTime\", \"endDay\", \"endTime\"}}."
            )));
        };
        let start = written_moment(window.get("startTime"), &format!("{name}.startTime"))?;
        let end = written_moment(window.get("endTime"), &format!("{name}.endTime"))?;
        if second_of_week(start) == second_of_week(end) {
            return Err(DbError::BadData(format!(
                "{name} opens and closes at the same moment of the week, so it is never open. Give it an end after its start, or set {RESTRICTION_TYPE_KEY} to None for on call around the clock."
            )));
        }
    }
    Ok(())
}

fn window_name(field: &str, index: usize) -> String {
    format!("{field}.value.weeklyRestrictionTimes[{index}]")
}

/// A time of a written window, or why it is none: a time of day alone ("09:00") is refused,
/// because what pages reads the time of day of a full date and time.
fn written_moment(value: Option<&Value>, name: &str) -> Result<DateTime<Utc>, DbError> {
    read_time(value).ok_or_else(|| {
        let problem = value.map_or_else(
            || "missing".to_string(),
            |refused| {
                format!(
                    "\"{}\", which is not a date and time",
                    refused_text(refused)
                )
            },
        );
        DbError::BadData(format!(
            "{name} is {problem}. Write it as {MOMENT_EXAMPLE}: only its time of day counts for a Daily window (its weekday as well for a Weekly one), read in the schedule's time zone."
        ))
    })
}

/// As much of a refused value as its message repeats: an object or a list as its JSON.
fn refused_text(value: &Value) -> String {
    js::refused_value(&if value.is_object() || value.is_array() {
        value.to_string()
    } else {
        js::to_string(value)
    })
}

/// How a write's windows of the week are held to their days (`WrittenWindowsCheck`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct WrittenWindowsCheck<'a> {
    /// The time zone they are read in; none for a schedule without one.
    pub(crate) timezone: Option<&'a str>,
    /// The windows the record holds already: one sent back as it is stored is not judged
    /// again.
    pub(crate) held_before: &'a [Value],
    /// How the value is named in a refusal.
    pub(crate) field: &'a str,
    /// Whose time zone it is, in a refusal.
    pub(crate) timezone_owner: &'a str,
    /// What a refusal says the rule is, in a sentence of its own.
    pub(crate) days_rule: &'a str,
}

impl<'a> WrittenWindowsCheck<'a> {
    /// The check of a layer's windows, in its schedule's `timezone`.
    pub(crate) fn of_a_layer(timezone: Option<&'a str>, held_before: &'a [Value]) -> Self {
        Self {
            timezone,
            held_before,
            field: LAYER_FIELD,
            timezone_owner: "the schedule's",
            days_rule: "A window is on call on the days it names",
        }
    }
}

/// A restriction whose windows of the week are held to the days they name
/// (`checkWrittenWindows`), a day left out filled in; or why one is refused. Any other than a
/// Weekly one is as it was.
pub(crate) fn hold_windows_to_their_days(
    restriction: &RestrictionTimes,
    check: &WrittenWindowsCheck<'_>,
) -> Result<RestrictionTimes, DbError> {
    let mut held = restriction.clone();
    if restriction.restriction_type == RestrictionType::Weekly {
        check_number_of_windows(held.weekly.len(), check)?;
        for (index, window) in held.weekly.iter_mut().enumerate() {
            hold_window_to_its_days(window, index, check)?;
        }
    }
    Ok(held)
}

/// A value of hours, stored as it is written, whose windows of the week are held to their days
/// (`holdWrittenValueToTheirDays`): the value as it came, with the days a window leaves out
/// filled in. One that is no Weekly restriction is returned as it is: what it may hold is for
/// its record's own check to say.
pub(crate) fn hold_value_to_its_days(
    value: &Value,
    check: &WrittenWindowsCheck<'_>,
) -> Result<Value, DbError> {
    let mut held = value.clone();
    let Some(restriction) = RestrictionTimes::read(Some(value)) else {
        return Ok(held);
    };
    if let Some(day) = held.pointer_mut("/value/dayRestrictionTimes") {
        *day = with_readable_times(day.take());
    }
    if restriction.restriction_type != RestrictionType::Weekly {
        return Ok(held);
    }
    check_number_of_windows(restriction.weekly.len(), check)?;
    let windows = held
        .pointer_mut("/value/weeklyRestrictionTimes")
        .and_then(Value::as_array_mut);
    for (index, window) in windows.into_iter().flatten().enumerate() {
        hold_window_to_its_days(window, index, check)?;
    }
    Ok(held)
}

/// Refused when a write gives a record more windows of the week than one has, and more than it
/// holds already.
fn check_number_of_windows(count: usize, check: &WrittenWindowsCheck<'_>) -> Result<(), DbError> {
    if count <= MAX_WEEKLY_WINDOWS.max(check.held_before.len()) {
        return Ok(());
    }
    Err(DbError::BadData(format!(
        "{}.value.weeklyRestrictionTimes can have at most {MAX_WEEKLY_WINDOWS} windows, and this one has {count}. Join windows that follow each other, or take some out.",
        check.field
    )))
}

fn hold_window_to_its_days(
    window: &mut Value,
    index: usize,
    check: &WrittenWindowsCheck<'_>,
) -> Result<(), DbError> {
    let sent = with_readable_times(window.take());
    *window = sent;
    // Sent back as it is stored: not judged again.
    if check
        .held_before
        .iter()
        .any(|held| is_same_window(window, held))
    {
        return Ok(());
    }
    let zone = check
        .timezone
        .map(str::trim)
        .filter(|name| !name.is_empty());
    let tz = clock_of(zone);
    let Some(window) = window.as_object_mut() else {
        return Ok(());
    };
    for (day_key, time_key) in WINDOW_ENDS {
        let Some(at) = read_time(window.get(time_key)) else {
            continue;
        };
        let (falls_on, _) = on_clock(at, tz);
        let Some(written) = window.get(day_key).filter(|day| !day.is_null()) else {
            // Left out: the day its time is on, as what pages reads it.
            window.insert(day_key.to_string(), json!(day_name(falls_on)));
            continue;
        };
        let Some(named) = read_day(written) else {
            return Err(DbError::BadData(format!(
                "{}.{day_key} is \"{}\", which is not a day of the week. Write Monday, Tuesday, Wednesday, Thursday, Friday, Saturday or Sunday.",
                window_name(check.field, index),
                refused_text(written)
            )));
        };
        // A schedule without a zone: on its day in some zone is enough.
        if named == falls_on || (zone.is_none() && can_be_on_day_in_some_zone(at, named)) {
            continue;
        }
        let instead = iso(move_onto_day(at, named, tz));
        let (day, falls_on) = (day_name(named), day_name(falls_on));
        let place = zone.map_or_else(
            || format!("a {falls_on} on the server's clock (the schedule has no time zone), and a {day} in no time zone"),
            |zone| format!("a {falls_on} in {zone}, {} time zone", check.timezone_owner),
        );
        return Err(DbError::BadData(format!(
            "{}.{time_key} is {}, {place}, but its {day_key} is {day}. {}: date its {time_key} on a {day}, such as {instead}, or set its {day_key} to {falls_on}.",
            window_name(check.field, index),
            iso(at),
            check.days_rule,
        )));
    }
    Ok(())
}

/// The windows a write may send back without their days being judged again
/// (`getWindowsHeldBefore`): those its record holds now, moved to the zone the write gives it
/// as they would be on its clock. None when the record was in no zone OneUptime knows, and the
/// write gives it one: they were never read on a clock to be held to.
pub(crate) fn windows_held_before(
    stored: Option<&Value>,
    stored_timezone: Option<&str>,
    timezone: Option<&str>,
) -> Vec<Value> {
    let Some(stored) = RestrictionTimes::read(stored) else {
        return Vec::new();
    };
    if stored.restriction_type != RestrictionType::Weekly {
        return Vec::new();
    }
    let trimmed = |zone: Option<&str>| zone.map(str::trim).unwrap_or_default().to_string();
    if trimmed(stored_timezone) == trimmed(timezone) {
        return stored.weekly;
    }
    match (known_zone(stored_timezone), known_zone(timezone)) {
        (Some(from), Some(to)) => stored.moved_to(from, to).weekly,
        _ => Vec::new(),
    }
}

/// Whether two windows are the same window as stored: the same days as written, and times at
/// the same moments, however each is written.
fn is_same_window(a: &Value, b: &Value) -> bool {
    a.is_object()
        && b.is_object()
        && WINDOW_ENDS.iter().all(|(day_key, time_key)| {
            let (first, second) = (read_time(a.get(time_key)), read_time(b.get(time_key)));
            a.get(day_key) == b.get(day_key) && first.is_some() && first == second
        })
}

/// The zone of this name, when OneUptime knows it (`WorkingHours.isKnownTimezone`).
pub(crate) fn known_zone(timezone: Option<&str>) -> Option<Tz> {
    timezone?.trim().parse().ok()
}

/// The clock of a zone: the server's, which is UTC, when there is none, or no zone has the
/// name.
fn clock_of(timezone: Option<&str>) -> Tz {
    known_zone(timezone).unwrap_or(Tz::UTC)
}

/// A window's time (`WeeklyWindowDays.readTime`): the text of a date and time, or
/// `{"_type": "DateTime", "value": ...}` as the API and the database keep one.
pub(crate) fn read_time(value: Option<&Value>) -> Option<DateTime<Utc>> {
    read_date_time(time_text(value?)?)
}

fn time_text(value: &Value) -> Option<&str> {
    match value {
        Value::String(text) => Some(text),
        Value::Object(wrapped) => {
            let kind = wrapped.get("_type").and_then(Value::as_str);
            matches!(kind, Some("DateTime" | "Date"))
                .then(|| wrapped.get("value")?.as_str())
                .flatten()
        }
        _ => None,
    }
}

/// A window whose times have a text what pages can read. That reads RFC 3339 alone, and a
/// write may use any ISO 8601 form (`2026-01-05T09:00Z`): one in another form is stored as the
/// same moment in RFC 3339, so hours that were accepted never read as no hours.
fn with_readable_times(mut window: Value) -> Value {
    for key in ["startTime", "endTime"] {
        let Some(written) = window.get(key) else {
            continue;
        };
        let is_readable =
            time_text(written).is_none_or(|text| DateTime::parse_from_rfc3339(text).is_ok());
        let Some(at) = read_time(Some(written)).filter(|_| !is_readable) else {
            continue;
        };
        window[key] = if written.is_string() {
            Value::String(iso(at))
        } else {
            moment_json(at)
        };
    }
    window
}

/// A date and time as its text reads (`OneUptimeDate.fromString`, moment's ISO 8601): the
/// calendar date first ("09:00" alone names no day to read a time on), then a time of day after
/// a `T` or a space, and a zone. One without a zone is on the server's clock, UTC.
fn read_date_time(text: &str) -> Option<DateTime<Utc>> {
    let (date, rest) = js::trim(text).split_at_checked(10)?;
    let mut parts = date.splitn(3, '-');
    let year = i32::try_from(read_digits(parts.next()?, 4)?).ok()?;
    let month = u32::try_from(read_digits(parts.next()?, 2)?).ok()?;
    let day = u32::try_from(read_digits(parts.next()?, 2)?).ok()?;
    let midnight = NaiveDate::from_ymd_opt(year, month, day)?.and_time(NaiveTime::MIN);
    if rest.is_empty() {
        return Some(midnight.and_utc());
    }
    let time = rest.strip_prefix(['T', 't', ' '])?;
    let (clock, zone) = time.split_at(time.find(['Z', 'z', '+', '-']).unwrap_or(time.len()));
    midnight
        .checked_add_signed(read_time_of_day(clock.trim_end())?)?
        .and_utc()
        .checked_sub_signed(read_offset(zone)?)
}

/// How long after midnight a time of day is, written to the hour, the minute, the second or a
/// part of one. 24:00 is the end of the day.
fn read_time_of_day(clock: &str) -> Option<Duration> {
    let (whole, part) = match clock.split_once(['.', ',']) {
        Some((whole, part)) => (whole, Some(part)),
        None => (clock, None),
    };
    let written: Vec<&str> = whole.split(':').collect();
    let [hours, minutes, seconds] = match written[..] {
        [hours] if part.is_none() => [hours, "00", "00"],
        [hours, minutes] if part.is_none() => [hours, minutes, "00"],
        [hours, minutes, seconds] => [hours, minutes, seconds],
        _ => return None,
    }
    .map(|digits| read_digits(digits, 2));
    let (hours, minutes, seconds) = (hours?, minutes?, seconds?);
    let milliseconds = part.map_or(Some(0), |part| {
        read_digits(part, part.len()).filter(|_| !part.is_empty())?;
        read_digits(&format!("{part:0<3}")[..3], 3)
    })?;
    let is_end_of_day = (hours, minutes, seconds, milliseconds) == (24, 0, 0, 0);
    let is_on_the_clock = hours < 24 && minutes < 60 && seconds < 60;
    (is_on_the_clock || is_end_of_day).then(|| {
        Duration::seconds((hours * 60 + minutes) * 60 + seconds)
            + Duration::milliseconds(milliseconds)
    })
}

/// How far east of UTC a zone's text is: none or `Z`, `+01`, `+0100` or `+01:00`.
fn read_offset(zone: &str) -> Option<Duration> {
    if zone.is_empty() || zone.eq_ignore_ascii_case("z") {
        return Some(Duration::zero());
    }
    let is_west = zone.starts_with('-');
    let (hours, minutes) = zone.strip_prefix(['+', '-'])?.split_at_checked(2)?;
    let minutes = match minutes.strip_prefix(':').unwrap_or(minutes) {
        "" if !zone.ends_with(':') => 0,
        digits => read_digits(digits, 2)?,
    };
    let hours = read_digits(hours, 2)?;
    let offset = Duration::minutes(hours * 60 + minutes);
    (hours < 24 && minutes < 60).then_some(if is_west { -offset } else { offset })
}

/// A number written in exactly `count` digits.
fn read_digits(text: &str, count: usize) -> Option<i64> {
    let is_digits = text.len() == count && text.bytes().all(|byte| byte.is_ascii_digit());
    is_digits.then(|| text.parse().ok()).flatten()
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn moment_json(at: DateTime<Utc>) -> Value {
    json!({"_type": "DateTime", "value": iso(at)})
}

fn second_of_day(at: DateTime<Utc>) -> u32 {
    at.num_seconds_from_midnight()
}

fn second_of_week(at: DateTime<Utc>) -> u32 {
    at.weekday().num_days_from_sunday() * 86_400 + second_of_day(at)
}

/// Where a time is on a zone's clock: the day of the week, and the millisecond of the day.
fn on_clock(at: DateTime<Utc>, tz: Tz) -> (Weekday, u32) {
    let local = at.with_timezone(&tz);
    (
        local.weekday(),
        local.num_seconds_from_midnight() * 1000 + local.timestamp_subsec_millis(),
    )
}

/// A time's minute of the day on a zone's clock (`readTimeOnClock().minuteOfDay`).
pub(crate) fn minute_of_day(value: Option<&Value>, tz: Tz) -> Option<i64> {
    let (_, millisecond) = on_clock(read_time(value)?, tz);
    Some(i64::from(millisecond / 60_000))
}

/// A time's minute of the week on a zone's clock, from Monday 00:00
/// (`readTimeOnClock().minuteOfWeek`): the day is the one the time is on.
pub(crate) fn minute_of_week(value: Option<&Value>, tz: Tz) -> Option<i64> {
    let (day, millisecond) = on_clock(read_time(value)?, tz);
    Some(i64::from(day.num_days_from_monday()) * MINUTES_IN_A_DAY + i64::from(millisecond / 60_000))
}

/// Why hours never open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HoursProblem {
    /// There are none, or their times cannot be read.
    NotSet,
    /// Their time zone is none OneUptime knows.
    NoTimezone,
    /// Their window of the day ends at the minute it starts.
    EmptyDailyWindow,
    /// They are of the week, and name no window of it.
    NoWeeklyWindows,
    /// A window of the week ends at the minute it starts.
    EmptyWeeklyWindow,
}

/// Why nothing is ever inside these hours, or nothing when they open
/// (`WorkingHours.getProblem`).
pub(crate) fn hours_problem(hours: Option<&Value>, timezone: Option<&str>) -> Option<HoursProblem> {
    let hours = RestrictionTimes::read(hours)
        .filter(|hours| hours.restriction_type != RestrictionType::None);
    let Some(hours) = hours else {
        return Some(HoursProblem::NotSet);
    };
    let Some(zone) = known_zone(timezone) else {
        return Some(HoursProblem::NoTimezone);
    };
    if hours.restriction_type == RestrictionType::Daily {
        let minute = |key| minute_of_day(hours.day.get(key), zone);
        return match (minute("startTime"), minute("endTime")) {
            (Some(start), Some(end)) => (start == end).then_some(HoursProblem::EmptyDailyWindow),
            _ => Some(HoursProblem::NotSet),
        };
    }
    if hours.weekly.is_empty() {
        return Some(HoursProblem::NoWeeklyWindows);
    }
    let opens = |window: &Value| {
        let minute = |key| minute_of_week(window.get(key), zone);
        minute("startTime")
            .zip(minute("endTime"))
            .is_some_and(|(start, end)| start != end)
    };
    (!hours.weekly.iter().all(opens)).then_some(HoursProblem::EmptyWeeklyWindow)
}

fn day_name(day: Weekday) -> &'static str {
    match day {
        Weekday::Mon => "Monday",
        Weekday::Tue => "Tuesday",
        Weekday::Wed => "Wednesday",
        Weekday::Thu => "Thursday",
        Weekday::Fri => "Friday",
        Weekday::Sat => "Saturday",
        Weekday::Sun => "Sunday",
    }
}

/// A day as a write names one: "Monday" exactly.
fn read_day(value: &Value) -> Option<Weekday> {
    let name = value.as_str()?;
    [
        Weekday::Mon,
        Weekday::Tue,
        Weekday::Wed,
        Weekday::Thu,
        Weekday::Fri,
        Weekday::Sat,
        Weekday::Sun,
    ]
    .into_iter()
    .find(|day| day_name(*day) == name)
}

/// Whether a time is on `day` in some time zone, from UTC-12 to UTC+14
/// (`canFallOnDayInSomeTimezone`).
fn can_be_on_day_in_some_zone(at: DateTime<Utc>, day: Weekday) -> bool {
    let minute = i64::from(second_of_day(at) / 60);
    let utc_day = i64::from(at.weekday().num_days_from_monday());
    [EARLIEST_ZONE_OFFSET_MINUTES, 0, LATEST_ZONE_OFFSET_MINUTES]
        .into_iter()
        .any(|offset| {
            let shift = (minute + offset).div_euclid(MINUTES_IN_A_DAY);
            (utc_day + shift).rem_euclid(7) == i64::from(day.num_days_from_monday())
        })
}

/// The moment a zone's clock reads `local`, as moment-timezone takes one (`Tz::try_moment_of`).
fn moment_on_clock(tz: Tz, local: NaiveDateTime) -> Option<DateTime<Utc>> {
    tz.try_moment_of(local)
}

/// A time moved by whole weeks on a zone's clock.
fn weeks_later(at: DateTime<Utc>, weeks: i64, tz: Tz) -> Option<DateTime<Utc>> {
    if weeks == 0 {
        return Some(at);
    }
    let local = at.with_timezone(&tz).naive_local();
    moment_on_clock(tz, local.checked_add_signed(Duration::weeks(weeks))?)
}

/// `at` moved by `moved` within its own week or, where the clock of `tz` skips the hour it is at
/// that night, within a week or two next to it: the first that is on `day` at `time_of_day`,
/// so the time of day is never moved with it.
fn in_a_week_that_keeps(
    (day, time_of_day): (Weekday, u32),
    tz: Tz,
    moved: impl Fn(i64) -> Option<DateTime<Utc>>,
) -> Option<DateTime<Utc>> {
    let candidates = || [0, 1, -1, 2, -2].into_iter().filter_map(&moved);
    candidates()
        .find(|candidate| on_clock(*candidate, tz) == (day, time_of_day))
        .or_else(|| candidates().next())
}

/// A time moved onto `day` of its week, at the same time of day (`moveOntoDay`).
fn move_onto_day(at: DateTime<Utc>, day: Weekday, tz: Tz) -> DateTime<Utc> {
    let (_, time_of_day) = on_clock(at, tz);
    in_a_week_that_keeps((day, time_of_day), tz, |weeks| {
        let base = weeks_later(at, weeks, tz)?;
        let local = base.with_timezone(&tz).naive_local();
        let days = i64::from(day.num_days_from_sunday())
            - i64::from(local.weekday().num_days_from_sunday());
        if days == 0 {
            return Some(base);
        }
        moment_on_clock(tz, local.checked_add_signed(Duration::days(days))?)
    })
    .unwrap_or(at)
}

/// A time of a window on another zone's clock: the same day of the week and time of day there
/// (`moveWindowTimeToTimezone`).
fn move_to_zone(at: DateTime<Utc>, from: Tz, to: Tz) -> DateTime<Utc> {
    in_a_week_that_keeps(on_clock(at, from), to, |weeks| {
        let base = weeks_later(at, weeks, from)?;
        moment_on_clock(to, base.with_timezone(&from).naive_local())
    })
    .unwrap_or(at)
}

#[cfg(test)]
mod tests;
