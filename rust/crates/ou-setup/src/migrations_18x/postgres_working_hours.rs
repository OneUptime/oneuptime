//! Rust port of `MoveWorkingAndActiveHoursOntoTheirDays` (`#11522`), using
//! the weekly-window rules of `WeeklyWindowDays` (`#11455`) and `ou-tz`.

use crate::error_text;
use chrono::{
    DateTime, Datelike, Duration as ChronoDuration, NaiveDateTime, SecondsFormat, Timelike, Utc,
};
use ou_db_pg::whole_json;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_tz::Tz;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

const PAGE_SIZE: i64 = 500;
const FIRST_ID: Uuid = Uuid::nil();
const YELLOW_500: &str = "#ffbf53";
const MONITOR_FEED_UPDATED: &str = "MonitorUpdated";
const POLICY_FEED_RULE_CHANGED: &str = "OnCallRuleChanged";
const NAME: &str = "MoveWorkingAndActiveHoursOntoTheirDays";

const EARLIEST_ZONE_OFFSET_MINUTES: i32 = -12 * 60;
const LATEST_ZONE_OFFSET_MINUTES: i32 = 14 * 60;
const MINUTES_IN_A_DAY: i32 = 24 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DayOfWeek {
    Sunday,
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
}

impl DayOfWeek {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Sunday => "Sunday",
            Self::Monday => "Monday",
            Self::Tuesday => "Tuesday",
            Self::Wednesday => "Wednesday",
            Self::Thursday => "Thursday",
            Self::Friday => "Friday",
            Self::Saturday => "Saturday",
        }
    }

    fn index_from_sunday(self) -> i32 {
        match self {
            Self::Sunday => 0,
            Self::Monday => 1,
            Self::Tuesday => 2,
            Self::Wednesday => 3,
            Self::Thursday => 4,
            Self::Friday => 5,
            Self::Saturday => 6,
        }
    }

    fn from_sunday_index(idx: i32) -> Self {
        match idx.rem_euclid(7) {
            0 => Self::Sunday,
            1 => Self::Monday,
            2 => Self::Tuesday,
            3 => Self::Wednesday,
            4 => Self::Thursday,
            5 => Self::Friday,
            _ => Self::Saturday,
        }
    }

    fn from_exact(value: &Value) -> Option<Self> {
        match value.as_str()? {
            "Sunday" => Some(Self::Sunday),
            "Monday" => Some(Self::Monday),
            "Tuesday" => Some(Self::Tuesday),
            "Wednesday" => Some(Self::Wednesday),
            "Thursday" => Some(Self::Thursday),
            "Friday" => Some(Self::Friday),
            "Saturday" => Some(Self::Saturday),
            _ => None,
        }
    }

    fn from_stored(value: &Value) -> Option<Self> {
        match value.as_str()?.trim().to_ascii_lowercase().as_str() {
            "sunday" => Some(Self::Sunday),
            "monday" => Some(Self::Monday),
            "tuesday" => Some(Self::Tuesday),
            "wednesday" => Some(Self::Wednesday),
            "thursday" => Some(Self::Thursday),
            "friday" => Some(Self::Friday),
            "saturday" => Some(Self::Saturday),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StoredWindowState {
    Agrees,
    DaysFilledIn,
    MovedOntoItsDays,
    ToCheck,
    Unreadable,
}

#[derive(Debug, Clone)]
struct WindowEndReading {
    day_key: &'static str,
    time_key: &'static str,
    day: Option<DayOfWeek>,
    day_as_read: Option<DayOfWeek>,
    moment: Option<DateTime<Utc>>,
    falls_on: Option<DayOfWeek>,
    agrees: bool,
    could_be_dated_in_another_zone: bool,
}

#[derive(Debug, Clone)]
struct StoredWindowRepair {
    state: StoredWindowState,
    window: Value,
    is_changed: bool,
    start: WindowEndReading,
    end: WindowEndReading,
}

#[derive(Debug, Clone)]
pub(crate) struct StoredWindowsRepair {
    repairs: Vec<StoredWindowRepair>,
}

#[derive(Debug, Clone)]
pub(crate) struct StoredHoursRead {
    pub stored: Option<Value>,
    pub pages_otherwise: bool,
    pub(crate) repair: StoredWindowsRepair,
    pub timezone: String,
}

#[derive(Debug, Clone)]
struct StoredCriteriaRead {
    name: String,
    read: StoredHoursRead,
}

#[derive(Debug, Clone)]
struct StoredStepsRead {
    stored: Option<Value>,
    pages_otherwise: bool,
    criteria: Vec<StoredCriteriaRead>,
}

struct RuleTable {
    table: &'static str,
    kind: &'static str,
    policies_table: &'static str,
    rule_column: &'static str,
}

const RULE_TABLES: &[RuleTable] = &[
    RuleTable {
        table: "AlertOnCallRule",
        kind: "alert on-call rule",
        policies_table: "AlertOnCallRuleOnCallDutyPolicy",
        rule_column: "alertOnCallRuleId",
    },
    RuleTable {
        table: "IncidentOnCallRule",
        kind: "incident on-call rule",
        policies_table: "IncidentOnCallRuleOnCallDutyPolicy",
        rule_column: "incidentOnCallRuleId",
    },
    RuleTable {
        table: "AlertEpisodeOnCallRule",
        kind: "alert episode on-call rule",
        policies_table: "AlertEpisodeOnCallRuleOnCallDutyPolicy",
        rule_column: "alertEpisodeOnCallRuleId",
    },
    RuleTable {
        table: "IncidentEpisodeOnCallRule",
        kind: "incident episode on-call rule",
        policies_table: "IncidentEpisodeOnCallRuleOnCallDutyPolicy",
        rule_column: "incidentEpisodeOnCallRuleId",
    },
];

struct StepsTable {
    table: &'static str,
    name_column: &'static str,
    is_posted: bool,
}

const MONITORS_TABLE: StepsTable = StepsTable {
    table: "Monitor",
    name_column: "name",
    is_posted: true,
};

const MONITOR_TEMPLATES_TABLE: StepsTable = StepsTable {
    table: "MonitorTemplate",
    name_column: "templateName",
    is_posted: false,
};

/// Parses a stored timestamp: RFC 3339 string or `{"_type": "DateTime", "value": ...}`.
fn read_time(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let value = value?;
    let text = match value {
        Value::String(s) => s.as_str(),
        Value::Object(obj) => {
            if obj.get("_type").and_then(Value::as_str) != Some("DateTime") {
                return None;
            }
            obj.get("value").and_then(Value::as_str)?
        }
        _ => return None,
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M:%S%.f") {
        return Some(naive.and_utc());
    }
    if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S%.f") {
        return Some(naive.and_utc());
    }
    None
}

fn serialize_date_value(dt: DateTime<Utc>) -> Value {
    json!({
        "_type": "DateTime",
        "value": dt.to_rfc3339_opts(SecondsFormat::Millis, true),
    })
}

fn day_of_in_tz(dt: DateTime<Utc>, tz: Tz) -> DayOfWeek {
    let local = dt.with_timezone(&tz);
    DayOfWeek::from_sunday_index(local.weekday().num_days_from_sunday() as i32)
}

fn ms_of_day_in_tz(dt: DateTime<Utc>, tz: Tz) -> u32 {
    let local = dt.with_timezone(&tz);
    ((local.hour() * 60 + local.minute()) * 60 + local.second()) * 1000
        + (local.nanosecond() / 1_000_000)
}

/// Whether `dt` falls on `wanted` in some timezone between UTC-12 and UTC+14.
pub(crate) fn can_fall_on_day_in_some_timezone(dt: DateTime<Utc>, wanted: DayOfWeek) -> bool {
    let minute_of_day = (dt.hour() * 60 + dt.minute()) as i32;
    let utc_day = dt.weekday().num_days_from_sunday() as i32;
    let wanted_idx = wanted.index_from_sunday();

    for offset in [EARLIEST_ZONE_OFFSET_MINUTES, 0, LATEST_ZONE_OFFSET_MINUTES] {
        let shift = (minute_of_day + offset).div_euclid(MINUTES_IN_A_DAY);
        if (utc_day + shift).rem_euclid(7) == wanted_idx {
            return true;
        }
    }
    false
}

/// Moves `dt` onto `wanted` day of week at the same wall-clock time in `tz`
/// (exact port of `WeeklyWindowDays.moveOntoDay` + `OneUptimeDate.moveDateToTheDayOfWeek`).
pub(crate) fn move_onto_day(dt: DateTime<Utc>, wanted: DayOfWeek, tz: Tz) -> DateTime<Utc> {
    let local = dt.with_timezone(&tz);
    let time_of_day = ms_of_day_in_tz(dt, tz);
    let wall_time = local.time();
    let mut first: Option<DateTime<Utc>> = None;

    for weeks in [0_i64, 1, -1, 2, -2] {
        let base_date = local.date_naive() + ChronoDuration::days(weeks * 7);
        let cur_dow = base_date.weekday().num_days_from_sunday() as i64;
        let diff = i64::from(wanted.index_from_sunday()) - cur_dow;
        let target_date = base_date + ChronoDuration::days(diff);
        let target_naive = target_date.and_time(wall_time);

        let candidate = tz.try_moment_of(target_naive);

        let Some(candidate) = candidate else {
            continue;
        };
        if first.is_none() {
            first = Some(candidate);
        }
        if day_of_in_tz(candidate, tz) == wanted && ms_of_day_in_tz(candidate, tz) == time_of_day {
            return candidate;
        }
    }

    first.unwrap_or(dt)
}

fn read_end(
    window: &Map<String, Value>,
    day_key: &'static str,
    time_key: &'static str,
    tz: Tz,
) -> WindowEndReading {
    let written_day = window.get(day_key);
    let day = written_day.and_then(DayOfWeek::from_exact);
    let day_as_read = written_day.and_then(DayOfWeek::from_stored);
    let moment = read_time(window.get(time_key));
    let falls_on = moment.map(|m| day_of_in_tz(m, tz));
    let agrees = matches!((day_as_read, falls_on), (Some(a), Some(b)) if a == b);
    let could_be_dated_in_another_zone = match (moment, day_as_read) {
        (Some(m), Some(d)) => can_fall_on_day_in_some_timezone(m, d),
        _ => false,
    };

    WindowEndReading {
        day_key,
        time_key,
        day,
        day_as_read,
        moment,
        falls_on,
        agrees,
        could_be_dated_in_another_zone,
    }
}

/// `WeeklyWindowDays.getStoredWindowRepair`. Without a time zone the times are read in UTC, and an
/// end that falls on the day it names in some zone stays as it is: whoever set it did so there.
fn repair_stored_window(window: &Value, zone: Option<Tz>) -> StoredWindowRepair {
    let tz = zone.unwrap_or(Tz::UTC);
    let empty = Map::new();
    let obj = window.as_object().unwrap_or(&empty);
    let start = read_end(obj, "startDay", "startTime", tz);
    let end = read_end(obj, "endDay", "endTime", tz);

    if start.moment.is_none() || end.moment.is_none() {
        return StoredWindowRepair {
            state: StoredWindowState::Unreadable,
            window: window.clone(),
            is_changed: false,
            start,
            end,
        };
    }

    let start_disagrees = start.day_as_read.is_some() && !start.agrees;
    let end_disagrees = end.day_as_read.is_some() && !end.agrees;
    let has_disagreeing = start_disagrees || end_disagrees;
    let dated_wrong = (start_disagrees && !start.could_be_dated_in_another_zone)
        || (end_disagrees && !end.could_be_dated_in_another_zone);

    let mut repaired_obj = obj.clone();
    let mut is_changed = false;

    for reading in [&start, &end] {
        let Some(day_as_read) = reading.day_as_read else {
            if let Some(falls_on) = reading.falls_on {
                repaired_obj.insert(
                    reading.day_key.to_string(),
                    Value::String(falls_on.as_str().to_string()),
                );
                is_changed = true;
            }
            continue;
        };

        if reading.agrees {
            if reading.day != Some(day_as_read) {
                repaired_obj.insert(
                    reading.day_key.to_string(),
                    Value::String(day_as_read.as_str().to_string()),
                );
                is_changed = true;
            }
            continue;
        }

        if dated_wrong && (zone.is_some() || !reading.could_be_dated_in_another_zone) {
            repaired_obj.insert(
                reading.day_key.to_string(),
                Value::String(day_as_read.as_str().to_string()),
            );
            if let Some(moment) = reading.moment {
                let moved = move_onto_day(moment, day_as_read, tz);
                repaired_obj.insert(reading.time_key.to_string(), serialize_date_value(moved));
            }
            is_changed = true;
        } else if reading.day != Some(day_as_read) {
            repaired_obj.insert(
                reading.day_key.to_string(),
                Value::String(day_as_read.as_str().to_string()),
            );
            is_changed = true;
        }
    }

    let state = if dated_wrong {
        StoredWindowState::MovedOntoItsDays
    } else if has_disagreeing && zone.is_some() {
        StoredWindowState::ToCheck
    } else if is_changed {
        StoredWindowState::DaysFilledIn
    } else {
        StoredWindowState::Agrees
    };

    StoredWindowRepair {
        state,
        window: if is_changed {
            Value::Object(repaired_obj)
        } else {
            window.clone()
        },
        is_changed,
        start,
        end,
    }
}

fn is_weekly_restriction_type(value: &Map<String, Value>) -> bool {
    let explicit = value
        .get("restrictionType")
        .or_else(|| value.get("restictionType"))
        .and_then(Value::as_str);
    match explicit {
        Some("Weekly") => true,
        Some(_) => false,
        None => value
            .get("weeklyRestrictionTimes")
            .and_then(Value::as_array)
            .is_some_and(|arr| !arr.is_empty()),
    }
}

/// Reads the stored hours of a rule or a criteria in their `timezone` (`readStoredHours`): none
/// without one.
pub(crate) fn read_stored_hours(raw: &Value, timezone: Option<&str>) -> Option<StoredHoursRead> {
    let zone = timezone.map(str::trim).filter(|zone| !zone.is_empty())?;
    read_weekly_windows(raw, Some(zone))
}

/// Reads the weekly windows of stored `RestrictionTimes` in the zone named `timezone`, or without
/// one (`WeeklyWindowDays.getStoredWindowsRepair`).
pub(crate) fn read_weekly_windows(raw: &Value, timezone: Option<&str>) -> Option<StoredHoursRead> {
    let raw_obj = raw.as_object()?;
    if raw_obj.get("_type").and_then(Value::as_str) != Some("RestrictionTimes") {
        return None;
    }
    let val_obj = raw_obj.get("value").and_then(Value::as_object)?;
    let zone: Option<Tz> = match timezone {
        Some(name) => Some(name.parse().ok()?),
        None => None,
    };
    let zone_name = timezone.unwrap_or("UTC, having no time zone");

    if !is_weekly_restriction_type(val_obj) {
        return None;
    }
    let weekly = match val_obj.get("weeklyRestrictionTimes") {
        Some(Value::Array(arr)) => arr.as_slice(),
        None => &[],
        Some(_) => return None,
    };

    let repairs: Vec<StoredWindowRepair> = weekly
        .iter()
        .map(|w| repair_stored_window(w, zone))
        .collect();
    let is_changed = repairs.iter().any(|r| r.is_changed);
    let pages_otherwise = repairs
        .iter()
        .any(|r| r.state == StoredWindowState::MovedOntoItsDays);
    let windows: Vec<Value> = repairs.iter().map(|r| r.window.clone()).collect();
    let repair = StoredWindowsRepair { repairs };

    if !is_changed {
        return Some(StoredHoursRead {
            stored: None,
            pages_otherwise: false,
            repair,
            timezone: zone_name.to_string(),
        });
    }

    let mut next_val = val_obj.clone();
    next_val.insert("weeklyRestrictionTimes".to_string(), Value::Array(windows));
    let mut next_raw = raw_obj.clone();
    next_raw.insert("value".to_string(), Value::Object(next_val));

    Some(StoredHoursRead {
        stored: Some(Value::Object(next_raw)),
        pages_otherwise,
        repair,
        timezone: zone_name.to_string(),
    })
}

fn value_of<'a>(raw: &'a Value, expected_type: &str) -> Option<&'a Map<String, Value>> {
    let obj = raw.as_object()?;
    if obj.get("_type").and_then(Value::as_str) != Some(expected_type) {
        return None;
    }
    obj.get("value").and_then(Value::as_object)
}

fn value_of_mut<'a>(raw: &'a mut Value, expected_type: &str) -> Option<&'a mut Map<String, Value>> {
    let obj = raw.as_object_mut()?;
    if obj.get("_type").and_then(Value::as_str) != Some(expected_type) {
        return None;
    }
    obj.get_mut("value").and_then(Value::as_object_mut)
}

/// Pure port of `readStoredSteps` on a `Monitor` or `MonitorTemplate`.
fn read_stored_steps(raw: &Value) -> Option<StoredStepsRead> {
    let steps_val = value_of(raw, "MonitorSteps")?;
    if !steps_val
        .get("monitorStepsInstanceArray")
        .is_some_and(Value::is_array)
    {
        return None;
    }

    let mut copy = raw.clone();
    let mut criteria_reads: Vec<StoredCriteriaRead> = Vec::new();
    let mut is_changed = false;

    if let Some(steps_arr) = value_of_mut(&mut copy, "MonitorSteps")
        .and_then(|v| v.get_mut("monitorStepsInstanceArray"))
        .and_then(Value::as_array_mut)
    {
        for step in steps_arr {
            let Some(instances) = value_of_mut(step, "MonitorStep")
                .and_then(|v| v.get_mut("monitorCriteria"))
                .and_then(|c| value_of_mut(c, "MonitorCriteria"))
                .and_then(|v| v.get_mut("monitorCriteriaInstanceArray"))
                .and_then(Value::as_array_mut)
            else {
                continue;
            };

            for instance in instances {
                let Some(val) = value_of_mut(instance, "MonitorCriteriaInstance") else {
                    continue;
                };
                let Some(active_hours) = val.get("activeHours") else {
                    continue;
                };
                if active_hours.is_null() {
                    continue;
                }
                let tz = val.get("activeHoursTimezone").and_then(Value::as_str);
                let Some(read) = read_stored_hours(active_hours, tz) else {
                    continue;
                };
                let name = val
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if let Some(ref updated) = read.stored {
                    val.insert("activeHours".to_string(), updated.clone());
                    is_changed = true;
                }
                criteria_reads.push(StoredCriteriaRead { name, read });
            }
        }
    }

    let pages_otherwise = criteria_reads.iter().any(|c| c.read.pages_otherwise);
    Some(StoredStepsRead {
        stored: is_changed.then_some(copy),
        pages_otherwise,
        criteria: criteria_reads,
    })
}

pub(crate) fn describe_windows(repair: &StoredWindowsRepair, state: StoredWindowState) -> String {
    repair
        .repairs
        .iter()
        .enumerate()
        .filter(|(_, w)| w.state == state)
        .map(|(index, w)| {
            format!(
                "#{index} names {}-{}, its times fall on {}-{}",
                w.start.day_as_read.map_or("(none)", DayOfWeek::as_str),
                w.end.day_as_read.map_or("(none)", DayOfWeek::as_str),
                w.start.falls_on.map_or("", DayOfWeek::as_str),
                w.end.falls_on.map_or("", DayOfWeek::as_str),
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn moved_windows_markdown(repair: &StoredWindowsRepair) -> MarkdownText {
    let items: Vec<MarkdownText> = repair
        .repairs
        .iter()
        .filter(|w| w.state == StoredWindowState::MovedOntoItsDays)
        .map(|w| {
            FeedMarkdown::builder()
                .lit("named **")
                .text(w.start.day_as_read.map_or("", DayOfWeek::as_str))
                .lit("** to **")
                .text(w.end.day_as_read.map_or("", DayOfWeek::as_str))
                .lit("**, on ")
                .text(w.start.falls_on.map_or("", DayOfWeek::as_str))
                .lit(" to ")
                .text(w.end.falls_on.map_or("", DayOfWeek::as_str))
                .lit(" until now")
                .build()
        })
        .collect();
    let args: Vec<MarkdownArg<'_>> = items.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::bullet_list(&args, None)
}

fn monitor_feed_markdown(criteria: &[StoredCriteriaRead]) -> MarkdownText {
    let moved: Vec<MarkdownText> = criteria
        .iter()
        .filter(|c| c.read.pages_otherwise)
        .map(|c| {
            let list = moved_windows_markdown(&c.read.repair);
            FeedMarkdown::builder()
                .lit("Criteria **")
                .text(&c.name)
                .lit("**, in ")
                .text(&c.read.timezone)
                .lit(":\n\n")
                .markdown(&list)
                .build()
        })
        .collect();
    let args: Vec<MarkdownArg<'_>> = moved.iter().map(MarkdownArg::Markdown).collect();
    let joined = FeedMarkdown::join(&args, "\n\n");
    FeedMarkdown::builder()
        .lit("📅 **Active hours now judged on the days they name.**\n\nA criteria's active hours were judged on the days their times fell on, not the days they named. Upgrading OneUptime moved these onto the days they name, at the same times of day:\n\n")
        .markdown(&joined)
        .lit("\n\nIf you meant the days they were on, pick them in the criteria's settings.")
        .build()
}

fn policy_feed_markdown(rule_name: &str, kind: &str, read: &StoredHoursRead) -> MarkdownText {
    let list = moved_windows_markdown(&read.repair);
    FeedMarkdown::builder()
        .lit("📅 **The working hours of ")
        .text(kind)
        .lit(" ")
        .text(rule_name)
        .lit(" are now on the days they name.**\n\nIt held its pages until the days its working hours' times fell on in ")
        .text(&read.timezone)
        .lit(", not the days they named. Upgrading OneUptime moved them onto the days they name, at the same times of day, so it pages this policy then:\n\n")
        .markdown(&list)
        .lit("\n\nIf you meant the days they were on, pick them in the rule's working hours.")
        .build()
}

#[derive(Default)]
struct MigrationCounts {
    moved: usize,
    filled_in: usize,
    to_check: usize,
}

/// `MoveWorkingAndActiveHoursOntoTheirDays` (`#11522`).
pub(crate) async fn move_working_and_active_hours_onto_their_days(
    pool: &PgPool,
) -> Result<(), String> {
    let mut rules_counts = MigrationCounts::default();
    for table in RULE_TABLES {
        migrate_rules_table(pool, table, &mut rules_counts).await?;
    }

    let mut monitors_counts = MigrationCounts::default();
    let mut templates_counts = MigrationCounts::default();
    migrate_steps_table(pool, &MONITORS_TABLE, &mut monitors_counts).await?;
    migrate_steps_table(pool, &MONITOR_TEMPLATES_TABLE, &mut templates_counts).await?;

    tracing::info!(
        "{NAME}: on-call rules: {} moved, {} filled in, {} to check. Monitors: {} moved, {} filled in, {} to check. Monitor templates: {} moved, {} filled in, {} to check.",
        rules_counts.moved,
        rules_counts.filled_in,
        rules_counts.to_check,
        monitors_counts.moved,
        monitors_counts.filled_in,
        monitors_counts.to_check,
        templates_counts.moved,
        templates_counts.filled_in,
        templates_counts.to_check,
    );
    Ok(())
}

async fn migrate_rules_table(
    pool: &PgPool,
    rules: &RuleTable,
    counts: &mut MigrationCounts,
) -> Result<(), String> {
    let mut after = FIRST_ID;
    let read_sql = format!(
        r#"SELECT "_id" AS "id", "projectId", "name", "workingHours", "workingHoursTimezone" AS "timezone"
           FROM "{}"
           WHERE "_id" > $1 AND "deletedAt" IS NULL AND "workingHours" IS NOT NULL
           ORDER BY "_id" ASC
           LIMIT $2"#,
        rules.table
    );
    let fill_sql = format!(
        r#"UPDATE "{}" SET "workingHours" = $2::jsonb
           WHERE "_id" = $1 AND "deletedAt" IS NULL AND "workingHours" = $3::jsonb"#,
        rules.table
    );
    let move_sql = format!(
        r#"UPDATE "{}" SET "workingHours" = $2::jsonb, "updatedAt" = now(), "version" = "version" + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL AND "workingHours" = $3::jsonb"#,
        rules.table
    );
    let policies_sql = format!(
        r#"SELECT "onCallDutyPolicyId" AS "id"
           FROM "{}"
           WHERE "{}" = $1
           ORDER BY "onCallDutyPolicyId" ASC"#,
        rules.policies_table, rules.rule_column
    );

    loop {
        let rows = sqlx::query(sqlx::AssertSqlSafe(read_sql.as_str()))
            .bind(after)
            .bind(PAGE_SIZE)
            .fetch_all(pool)
            .await
            .map_err(error_text)?;

        if rows.is_empty() {
            break;
        }
        let page_len = rows.len();

        for row in rows {
            let id: Uuid = row.try_get("id").map_err(error_text)?;
            after = id;
            let project_id: Option<Uuid> = row.try_get("projectId").map_err(error_text)?;
            let name: Option<String> = row.try_get("name").map_err(error_text)?;
            let Some(working_hours) = whole_json(&row, "workingHours", rules.table, id) else {
                continue;
            };
            let timezone: Option<String> = row.try_get("timezone").map_err(error_text)?;

            let Some(read) = read_stored_hours(&working_hours, timezone.as_deref()) else {
                continue;
            };

            let to_check = describe_windows(&read.repair, StoredWindowState::ToCheck);
            if !to_check.is_empty() {
                counts.to_check += 1;
                tracing::info!(
                    "{NAME}: {} {id} keeps working hours to check in {}: {to_check}.",
                    rules.kind,
                    read.timezone
                );
            }

            let Some(ref updated) = read.stored else {
                continue;
            };

            let update_sql = if read.pages_otherwise {
                move_sql.as_str()
            } else {
                fill_sql.as_str()
            };
            let done = sqlx::query(sqlx::AssertSqlSafe(update_sql))
                .bind(id)
                .bind(updated)
                .bind(&working_hours)
                .execute(pool)
                .await
                .map_err(error_text)?;

            if done.rows_affected() == 0 {
                continue;
            }
            if !read.pages_otherwise {
                counts.filled_in += 1;
                continue;
            }

            counts.moved += 1;
            if let Some(project_id) = project_id {
                let policy_ids: Result<Vec<Uuid>, sqlx::Error> =
                    sqlx::query_scalar(sqlx::AssertSqlSafe(policies_sql.as_str()))
                        .bind(id)
                        .fetch_all(pool)
                        .await;
                match policy_ids {
                    Ok(policy_ids) => {
                        let markdown =
                            policy_feed_markdown(name.as_deref().unwrap_or(""), rules.kind, &read);
                        for policy_id in policy_ids {
                            if let Err(err) = sqlx::query(
                                r#"INSERT INTO "OnCallDutyPolicyFeed"
                                       ("_id", "version", "projectId", "onCallDutyPolicyId",
                                        "onCallDutyPolicyFeedEventType", "displayColor",
                                        "feedInfoInMarkdown", "postedAt", "createdByActorType")
                                   VALUES ($1, 1, $2, $3, $4, $5, $6, now(), 'System')"#,
                            )
                            .bind(Uuid::now_v7())
                            .bind(project_id)
                            .bind(policy_id)
                            .bind(POLICY_FEED_RULE_CHANGED)
                            .bind(YELLOW_500)
                            .bind(markdown.as_str())
                            .execute(pool)
                            .await
                            {
                                tracing::error!(
                                    "{NAME}: could not post feed item on policy {policy_id} for {} {id}: {err}",
                                    rules.kind
                                );
                            }
                        }
                    }
                    Err(err) => {
                        tracing::error!(
                            "{NAME}: could not list policies of {} {id}: {err}",
                            rules.kind
                        );
                    }
                }
            }
        }

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }

    Ok(())
}

async fn migrate_steps_table(
    pool: &PgPool,
    steps: &StepsTable,
    counts: &mut MigrationCounts,
) -> Result<(), String> {
    let mut after = FIRST_ID;
    let read_sql = format!(
        r#"SELECT "_id" AS "id", "projectId", "{}" AS "name", "monitorSteps"
           FROM "{}"
           WHERE "_id" > $1 AND "deletedAt" IS NULL AND "monitorSteps" IS NOT NULL
           ORDER BY "_id" ASC
           LIMIT $2"#,
        steps.name_column, steps.table
    );
    let fill_sql = format!(
        r#"UPDATE "{}" SET "monitorSteps" = $2::jsonb
           WHERE "_id" = $1 AND "deletedAt" IS NULL AND "monitorSteps" = $3::jsonb"#,
        steps.table
    );
    let move_sql = format!(
        r#"UPDATE "{}" SET "monitorSteps" = $2::jsonb, "updatedAt" = now(), "version" = "version" + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL AND "monitorSteps" = $3::jsonb"#,
        steps.table
    );

    loop {
        let rows = sqlx::query(sqlx::AssertSqlSafe(read_sql.as_str()))
            .bind(after)
            .bind(PAGE_SIZE)
            .fetch_all(pool)
            .await
            .map_err(error_text)?;

        if rows.is_empty() {
            break;
        }
        let page_len = rows.len();

        for row in rows {
            let id: Uuid = row.try_get("id").map_err(error_text)?;
            after = id;
            let project_id: Option<Uuid> = row.try_get("projectId").map_err(error_text)?;
            let Some(monitor_steps) = whole_json(&row, "monitorSteps", steps.table, id) else {
                continue;
            };

            let Some(read) = read_stored_steps(&monitor_steps) else {
                continue;
            };

            let to_check: Vec<String> = read
                .criteria
                .iter()
                .filter_map(|c| {
                    let windows = describe_windows(&c.read.repair, StoredWindowState::ToCheck);
                    (!windows.is_empty()).then(|| {
                        format!("criteria \"{}\" in {}: {windows}", c.name, c.read.timezone)
                    })
                })
                .collect();
            if !to_check.is_empty() {
                counts.to_check += 1;
                tracing::info!(
                    "{NAME}: {} {id} keeps active hours to check: {}.",
                    steps.table,
                    to_check.join("; ")
                );
            }

            let Some(ref updated) = read.stored else {
                continue;
            };

            let update_sql = if read.pages_otherwise {
                move_sql.as_str()
            } else {
                fill_sql.as_str()
            };
            let done = sqlx::query(sqlx::AssertSqlSafe(update_sql))
                .bind(id)
                .bind(updated)
                .bind(&monitor_steps)
                .execute(pool)
                .await
                .map_err(error_text)?;

            if done.rows_affected() == 0 {
                continue;
            }
            if !read.pages_otherwise {
                counts.filled_in += 1;
                continue;
            }

            counts.moved += 1;
            if steps.is_posted {
                if let Some(project_id) = project_id {
                    let markdown = monitor_feed_markdown(&read.criteria);
                    if let Err(err) = sqlx::query(
                        r#"INSERT INTO "MonitorFeed"
                               ("_id", "version", "projectId", "monitorId",
                                "monitorFeedEventType", "displayColor",
                                "feedInfoInMarkdown", "postedAt", "createdByActorType")
                           VALUES ($1, 1, $2, $3, $4, $5, $6, now(), 'System')"#,
                    )
                    .bind(Uuid::now_v7())
                    .bind(project_id)
                    .bind(id)
                    .bind(MONITOR_FEED_UPDATED)
                    .bind(YELLOW_500)
                    .bind(markdown.as_str())
                    .execute(pool)
                    .await
                    {
                        tracing::error!("{NAME}: could not tell monitor {id}'s feed: {err}");
                    }
                }
            }
        }

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monday_dated_on_wednesday_moves_onto_monday_preserving_wall_clock() -> Result<(), String> {
        // 2026-01-07 is a Wednesday; 09:00 New York is 14:00Z.
        // Moving onto Monday lands on 2026-01-05 09:00 New York (14:00Z).
        let raw = json!({
            "_type": "RestrictionTimes",
            "value": {
                "restrictionType": "Weekly",
                "weeklyRestrictionTimes": [{
                    "startDay": "Monday",
                    "startTime": { "_type": "DateTime", "value": "2026-01-07T14:00:00.000Z" },
                    "endDay": "Monday",
                    "endTime": { "_type": "DateTime", "value": "2026-01-07T22:00:00.000Z" }
                }]
            }
        });

        let read = read_stored_hours(&raw, Some("America/New_York"))
            .ok_or_else(|| "expected stored hours to parse".to_string())?;
        assert!(read.pages_otherwise);
        assert_eq!(
            read.repair.repairs[0].state,
            StoredWindowState::MovedOntoItsDays
        );
        let stored = read.stored.as_ref();
        assert_eq!(
            stored.and_then(
                |v| v["value"]["weeklyRestrictionTimes"][0]["startTime"]["value"].as_str()
            ),
            Some("2026-01-05T14:00:00.000Z")
        );
        assert_eq!(
            stored
                .and_then(|v| v["value"]["weeklyRestrictionTimes"][0]["endTime"]["value"].as_str()),
            Some("2026-01-05T22:00:00.000Z")
        );
        // Second pass finds nothing to change.
        if let Some(updated) = stored {
            let second = read_stored_hours(updated, Some("America/New_York"));
            assert!(second.is_some_and(|r| r.stored.is_none() && !r.pages_otherwise));
        }
        Ok(())
    }

    #[test]
    fn adjacent_day_that_falls_on_named_day_in_another_zone_is_left_to_check() {
        // 2026-01-05T00:00:00Z is Monday 01:00 in Warsaw, Sunday 19:00 in New York.
        // Named Monday in America/New_York -> could be dated in Warsaw -> ToCheck, not moved!
        let raw = json!({
            "_type": "RestrictionTimes",
            "value": {
                "restrictionType": "Weekly",
                "weeklyRestrictionTimes": [{
                    "startDay": "Monday",
                    "startTime": { "_type": "DateTime", "value": "2026-01-05T00:00:00.000Z" },
                    "endDay": "Monday",
                    "endTime": { "_type": "DateTime", "value": "2026-01-05T14:00:00.000Z" }
                }]
            }
        });

        let read = read_stored_hours(&raw, Some("America/New_York"));
        assert!(read
            .as_ref()
            .is_some_and(|r| !r.pages_otherwise && r.stored.is_none()));
        assert_eq!(
            read.map(|r| r.repair.repairs[0].state),
            Some(StoredWindowState::ToCheck)
        );
    }

    #[test]
    fn missing_or_lowercase_day_is_filled_in_without_moving_paging() {
        // 2026-01-05 is Monday in UTC.
        let raw = json!({
            "_type": "RestrictionTimes",
            "value": {
                "restictionType": "Weekly",
                "weeklyRestrictionTimes": [{
                    "startDay": " monday ",
                    "startTime": "2026-01-05T09:00:00.000Z",
                    "endTime": "2026-01-05T17:00:00.000Z"
                }]
            }
        });

        let read = read_stored_hours(&raw, Some("UTC"));
        assert!(read
            .as_ref()
            .is_some_and(|r| !r.pages_otherwise && r.stored.is_some()));
        assert_eq!(
            read.as_ref().map(|r| r.repair.repairs[0].state),
            Some(StoredWindowState::DaysFilledIn)
        );
        let stored = read.and_then(|r| r.stored);
        assert_eq!(
            stored
                .as_ref()
                .and_then(|v| v["value"]["weeklyRestrictionTimes"][0]["startDay"].as_str()),
            Some("Monday")
        );
        assert_eq!(
            stored
                .as_ref()
                .and_then(|v| v["value"]["weeklyRestrictionTimes"][0]["endDay"].as_str()),
            Some("Monday")
        );
    }

    #[test]
    fn monitor_steps_repairs_nested_criteria_active_hours_only() {
        let steps = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [{
                    "_type": "MonitorStep",
                    "value": {
                        "monitorCriteria": {
                            "_type": "MonitorCriteria",
                            "value": {
                                "monitorCriteriaInstanceArray": [{
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "name": "Business Hours",
                                        "activeHoursTimezone": "UTC",
                                        "activeHours": {
                                            "_type": "RestrictionTimes",
                                            "value": {
                                                "restrictionType": "Weekly",
                                                "weeklyRestrictionTimes": [{
                                                    "startDay": "Monday",
                                                    "startTime": { "_type": "DateTime", "value": "2026-01-07T09:00:00.000Z" },
                                                    "endDay": "Monday",
                                                    "endTime": { "_type": "DateTime", "value": "2026-01-07T17:00:00.000Z" }
                                                }]
                                            }
                                        }
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        });

        let read = read_stored_steps(&steps);
        assert!(read
            .as_ref()
            .is_some_and(|r| r.pages_otherwise && r.stored.is_some()));
        if let Some(read) = read {
            let md = monitor_feed_markdown(&read.criteria);
            assert!(md.as_str().contains("Business Hours"));
            assert!(md
                .as_str()
                .contains("named **Monday** to **Monday**, on Wednesday to Wednesday until now"));
        }
    }

    #[test]
    fn move_onto_day_handles_lord_howe_30_minute_gap_and_troll_2_hour_gap(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Australia/Lord_Howe 2027-10-03 (Sunday) skips 02:00..02:30 (+10:30 -> +11:00).
        // Moving Friday 2027-10-01 02:15 (+10:30 = 2027-09-30T15:45:00Z) onto Sunday picks a
        // valid Sunday with 02:15 local wall time rather than drifting by a bogus +1h fallback.
        let lh: Tz = "Australia/Lord_Howe".parse()?;
        let fri = DateTime::parse_from_rfc3339("2027-09-30T15:45:00Z")?.with_timezone(&Utc);
        let moved = move_onto_day(fri, DayOfWeek::Sunday, lh);
        assert_eq!(day_of_in_tz(moved, lh), DayOfWeek::Sunday);
        assert_eq!(ms_of_day_in_tz(moved, lh), ms_of_day_in_tz(fri, lh));

        // Antarctica/Troll 2026-03-29 (Sunday) skips 01:00..03:00 (+00:00 -> +02:00).
        let troll: Tz = "Antarctica/Troll".parse()?;
        let fri_troll = DateTime::parse_from_rfc3339("2026-03-27T01:30:00Z")?.with_timezone(&Utc);
        let moved_troll = move_onto_day(fri_troll, DayOfWeek::Sunday, troll);
        assert_eq!(day_of_in_tz(moved_troll, troll), DayOfWeek::Sunday);
        assert_eq!(
            ms_of_day_in_tz(moved_troll, troll),
            ms_of_day_in_tz(fri_troll, troll)
        );
        Ok(())
    }
}
