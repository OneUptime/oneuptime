//! Hooks for `OnCallDutyPolicyScheduleLayer` and `OnCallDutyPolicyScheduleLayerUser`
//! (`OnCallDutyPolicyScheduleLayerService.ts`, `OnCallDutyPolicyScheduleLayerUserService.ts`,
//! `#11269`, `#11455`, `A4-T2-07`).
//!
//! - Validates and normalizes `rotation` (`Recurring.fromWrittenJSON`) and `restrictionTimes`
//!   (`RestrictionTimes.fromWrittenJSON` + `WeeklyWindowDays.checkWrittenWindows`) on create
//!   and update.
//! - Refreshes the parent `OnCallDutyPolicySchedule` roster (`currentUserIdOnRoster`,
//!   `nextUserIdOnRoster`, handoff timestamps), increments `shiftConfigVersion`, and purges
//!   calendar feed caches on create, update, and delete of both tables.

use super::*;
use crate::cache_generations::{bump_cache_generations, DEFAULT_GENERATION_TTL};
use crate::deps::ScheduleRosterRefresherRelay;
use chrono::{Timelike, Weekday};
use ou_db_pg::MovedRow;
use sqlx::Row;
use std::collections::{BTreeMap, BTreeSet};

/// Generation cache namespace for `OnDutyPoliciesCache` (matches `ou-domain-incidents`).
pub const ON_DUTY_POLICIES_CACHE_NAMESPACE: &str = "on-duty-policies-generation";

/// Calendar feed cache key for a whole project (`on-call-calendar-feed-project-<pid>`).
pub fn oncall_project_calendar_cache_key(project_id: &str) -> String {
    format!(
        "on-call-calendar-feed-project-{}",
        project_id.trim().to_ascii_lowercase()
    )
}

const ROTATION_INTERVALS: &[&str] = &["Hour", "Day", "Week", "Month", "Year"];
const RESTRICTION_TYPES: &[&str] = &["None", "Daily", "Weekly"];
const RESTRICTION_TYPE_KEY: &str = "restrictionType";
const LEGACY_RESTRICTION_TYPE_KEY: &str = "restictionType";
const DAY_NAMES_LIST: &[(&str, Weekday)] = &[
    ("Sunday", Weekday::Sun),
    ("Monday", Weekday::Mon),
    ("Tuesday", Weekday::Tue),
    ("Wednesday", Weekday::Wed),
    ("Thursday", Weekday::Thu),
    ("Friday", Weekday::Fri),
    ("Saturday", Weekday::Sat),
];

/// Calendar feed cache key for a single schedule (`on-call-calendar-feed-schedule-<id>`).
pub fn oncall_schedule_calendar_cache_key(schedule_id: &str) -> String {
    format!(
        "on-call-calendar-feed-schedule-{}",
        schedule_id.trim().to_ascii_lowercase()
    )
}

/// Calendar feed cache key for a user within a project (`on-call-calendar-feed-user-<pid>:<uid>`).
pub fn oncall_user_calendar_cache_key(project_id: &str, user_id: &str) -> String {
    format!(
        "on-call-calendar-feed-user-{}:{}",
        project_id.trim().to_ascii_lowercase(),
        user_id.trim().to_ascii_lowercase()
    )
}

fn default_layer_rotation() -> Value {
    json!({
        "_type": "Recurring",
        "value": {
            "intervalType": "Week",
            "intervalCount": {
                "_type": "PositiveNumber",
                "value": 1
            }
        }
    })
}

fn default_layer_restriction_times() -> Value {
    json!({
        "_type": "RestrictionTimes",
        "value": {
            "restrictionType": "None",
            "dayRestrictionTimes": null,
            "weeklyRestrictionTimes": []
        }
    })
}

fn parse_positive_int(val: &Value) -> Option<i64> {
    let raw = if let Some(obj) = val.as_object() {
        if obj.get("_type").and_then(Value::as_str) != Some("PositiveNumber") {
            return None;
        }
        obj.get("value")?
    } else {
        val
    };
    let num = match raw {
        Value::Number(n) => n.as_i64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && f.fract() == 0.0)
                .map(|f| f as i64)
        }),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }?;
    (num >= 1).then_some(num)
}

/// Validates and normalizes `OnCallDutyPolicyScheduleLayer.rotation` (`Recurring.fromWrittenJSON`).
pub fn validate_written_rotation(raw: &Value) -> Result<Value, DbError> {
    let intervals = "Hour, Day, Week, Month or Year";
    let Some(outer) = raw.as_object() else {
        return Err(DbError::BadData(format!(
            "rotation must be {{\"_type\": \"Recurring\", \"value\": {{\"intervalType\": \"Week\", \"intervalCount\": {{\"_type\": \"PositiveNumber\", \"value\": 1}}}}}}, with intervalType {intervals}."
        )));
    };
    if outer.get("_type").and_then(Value::as_str) != Some("Recurring") {
        return Err(DbError::BadData(format!(
            "rotation must be {{\"_type\": \"Recurring\", \"value\": {{\"intervalType\": \"Week\", \"intervalCount\": {{\"_type\": \"PositiveNumber\", \"value\": 1}}}}}}, with intervalType {intervals}."
        )));
    }
    let Some(value) = outer.get("value").and_then(Value::as_object) else {
        return Err(DbError::BadData(format!(
            "rotation must be {{\"_type\": \"Recurring\", \"value\": {{\"intervalType\": \"Week\", \"intervalCount\": {{\"_type\": \"PositiveNumber\", \"value\": 1}}}}}}, with intervalType {intervals}."
        )));
    };

    let unread: Vec<&str> = value
        .keys()
        .map(String::as_str)
        .filter(|k| *k != "intervalType" && *k != "intervalCount")
        .collect();
    let unread_msg = if unread.is_empty() {
        String::new()
    } else {
        let quoted: Vec<String> = unread.iter().map(|k| format!("\"{k}\"")).collect();
        let verb = if unread.len() == 1 {
            "is not a key"
        } else {
            "are not keys"
        };
        format!(
            " {} {verb} OneUptime reads: a rotation's keys are intervalType and intervalCount.",
            quoted.join(", ")
        )
    };

    let interval_type = match value.get("intervalType") {
        None | Some(Value::Null) => {
            return Err(DbError::BadData(format!(
                "rotation.value.intervalType is missing.{unread_msg} Set intervalType to {intervals}."
            )));
        }
        Some(Value::String(s)) if ROTATION_INTERVALS.contains(&s.as_str()) => s.as_str(),
        Some(other) => {
            return Err(DbError::BadData(format!(
                "rotation.value.intervalType is \"{}\", which is not an interval. Set it to {intervals}.",
                display_refused(other)
            )));
        }
    };

    let count = match value.get("intervalCount") {
        None | Some(Value::Null) => {
            if !unread.is_empty() {
                return Err(DbError::BadData(format!(
                    "rotation.value has no intervalCount.{unread_msg} Send the number of intervals in each turn as intervalCount, such as {{\"_type\": \"PositiveNumber\", \"value\": 2}}."
                )));
            }
            1
        }
        Some(written) => parse_positive_int(written).ok_or_else(|| {
            DbError::BadData(
                "rotation.value.intervalCount must be a whole number of at least 1, as {\"_type\": \"PositiveNumber\", \"value\": 1}."
                    .to_string(),
            )
        })?,
    };

    Ok(json!({
        "_type": "Recurring",
        "value": {
            "intervalType": interval_type,
            "intervalCount": {
                "_type": "PositiveNumber",
                "value": count
            }
        }
    }))
}

fn display_refused(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn has_calendar_date_prefix(trimmed: &str) -> bool {
    let bytes = trimmed.as_bytes();
    bytes.len() >= 10
        && bytes[0..4].iter().all(u8::is_ascii_digit)
        && bytes[4] == b'-'
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[7] == b'-'
        && bytes[8..10].iter().all(u8::is_ascii_digit)
}

fn parse_written_moment(value: Option<&Value>, field_name: &str) -> Result<DateTime<Utc>, DbError> {
    let Some(val) = value else {
        return Err(DbError::BadData(format!(
            "{field_name} is missing. Write it as {{\"_type\": \"DateTime\", \"value\": \"2025-01-06T09:00:00.000Z\"}}."
        )));
    };
    let text = match val {
        Value::String(s) => Some(s.as_str()),
        Value::Object(obj)
            if matches!(
                obj.get("_type").and_then(Value::as_str),
                Some("DateTime" | "Date")
            ) =>
        {
            obj.get("value").and_then(Value::as_str)
        }
        _ => None,
    };
    let parsed = text
        .map(str::trim)
        .filter(|s| has_calendar_date_prefix(s))
        .and_then(|s| parse_timestamp(Some(&Value::String(s.to_string()))));
    parsed.ok_or_else(|| {
        DbError::BadData(format!(
            "{field_name} is \"{}\", which is not a date and time. Write it as {{\"_type\": \"DateTime\", \"value\": \"2025-01-06T09:00:00.000Z\"}}.",
            display_refused(val)
        ))
    })
}

fn utc_second_of_day(dt: DateTime<Utc>) -> u32 {
    dt.hour() * 3600 + dt.minute() * 60 + dt.second()
}

fn utc_second_of_week(dt: DateTime<Utc>) -> u32 {
    let day = dt.weekday().num_days_from_sunday();
    day * 86_400 + utc_second_of_day(dt)
}

fn weekday_name(day: Weekday) -> &'static str {
    match day {
        Weekday::Sun => "Sunday",
        Weekday::Mon => "Monday",
        Weekday::Tue => "Tuesday",
        Weekday::Wed => "Wednesday",
        Weekday::Thu => "Thursday",
        Weekday::Fri => "Friday",
        Weekday::Sat => "Saturday",
    }
}

fn parse_day_name(val: &Value) -> Option<Weekday> {
    let text = val.as_str()?.trim();
    DAY_NAMES_LIST
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(text))
        .map(|(_, wd)| *wd)
}

fn can_fall_on_day_in_some_tz(dt: DateTime<Utc>, target: Weekday) -> bool {
    for offset_minutes in (-12 * 60..=14 * 60).step_by(30) {
        let shifted = dt + ChronoDuration::minutes(offset_minutes);
        if shifted.weekday() == target {
            return true;
        }
    }
    false
}

fn read_stored_restriction_type(val: Option<&Value>) -> Option<String> {
    let inner = val?.as_object()?.get("value")?.as_object()?;
    for key in [RESTRICTION_TYPE_KEY, LEGACY_RESTRICTION_TYPE_KEY] {
        if let Some(s) = inner.get(key).and_then(Value::as_str) {
            if RESTRICTION_TYPES.contains(&s) {
                return Some(s.to_string());
            }
        }
    }
    None
}

fn read_stored_weekly_windows(val: Option<&Value>) -> Vec<Value> {
    val.and_then(Value::as_object)
        .and_then(|o| o.get("value"))
        .and_then(Value::as_object)
        .and_then(|v| v.get("weeklyRestrictionTimes"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// Validates and normalizes `OnCallDutyPolicyScheduleLayer.restrictionTimes`
/// (`RestrictionTimes.fromWrittenJSON` + `WeeklyWindowDays.checkWrittenWindows`).
pub fn validate_written_restriction_times(
    raw: &Value,
    current_type: Option<&str>,
    schedule_timezone: Option<&str>,
    stored_weekly_windows: Option<&[Value]>,
) -> Result<Value, DbError> {
    let spelled = "None, Daily or Weekly";
    let Some(outer) = raw.as_object() else {
        return Err(DbError::BadData(format!(
            "restrictionTimes must be {{\"_type\": \"RestrictionTimes\", \"value\": {{\"{RESTRICTION_TYPE_KEY}\": \"None\"}}}}, with {RESTRICTION_TYPE_KEY} {spelled}."
        )));
    };
    if outer.get("_type").and_then(Value::as_str) != Some("RestrictionTimes") {
        return Err(DbError::BadData(format!(
            "restrictionTimes must be {{\"_type\": \"RestrictionTimes\", \"value\": {{\"{RESTRICTION_TYPE_KEY}\": \"None\"}}}}, with {RESTRICTION_TYPE_KEY} {spelled}."
        )));
    }
    let Some(value) = outer.get("value").and_then(Value::as_object) else {
        return Err(DbError::BadData(format!(
            "restrictionTimes.value must be an object with {RESTRICTION_TYPE_KEY}: {spelled}."
        )));
    };

    let named = value.get(RESTRICTION_TYPE_KEY).filter(|v| !v.is_null());
    let legacy = value
        .get(LEGACY_RESTRICTION_TYPE_KEY)
        .filter(|v| !v.is_null());

    let rtype = match (named, legacy) {
        (None, None) => {
            let unread: Vec<&str> = value
                .keys()
                .map(String::as_str)
                .filter(|k| {
                    !matches!(
                        *k,
                        RESTRICTION_TYPE_KEY
                            | LEGACY_RESTRICTION_TYPE_KEY
                            | "dayRestrictionTimes"
                            | "weeklyRestrictionTimes"
                    )
                })
                .collect();
            let suffix = if unread.is_empty() {
                String::new()
            } else {
                let quoted: Vec<String> = unread.iter().map(|k| format!("\"{k}\"")).collect();
                let verb = if unread.len() == 1 {
                    "is not a key"
                } else {
                    "are not keys"
                };
                format!(
                    " {} {verb} OneUptime reads: a restriction's keys are {RESTRICTION_TYPE_KEY}, dayRestrictionTimes and weeklyRestrictionTimes.",
                    quoted.join(", ")
                )
            };
            return Err(DbError::BadData(format!(
                "restrictionTimes.value.{RESTRICTION_TYPE_KEY} is missing. Set it to {spelled}.{suffix}"
            )));
        }
        (n, l) => {
            let n_str = match n {
                Some(Value::String(s)) if RESTRICTION_TYPES.contains(&s.as_str()) => {
                    Some(s.as_str())
                }
                Some(other) => {
                    return Err(DbError::BadData(format!(
                        "restrictionTimes.value.{RESTRICTION_TYPE_KEY} is \"{}\", which is not a restriction type. Set it to {spelled}.",
                        display_refused(other)
                    )));
                }
                None => None,
            };
            let l_str = match l {
                Some(Value::String(s)) if RESTRICTION_TYPES.contains(&s.as_str()) => {
                    Some(s.as_str())
                }
                Some(other) => {
                    return Err(DbError::BadData(format!(
                        "restrictionTimes.value.{LEGACY_RESTRICTION_TYPE_KEY} is \"{}\", which is not a restriction type. Set it to {spelled}.",
                        display_refused(other)
                    )));
                }
                None => None,
            };
            match (n_str, l_str) {
                (Some(ns), Some(ls)) if ns != ls => {
                    if current_type == Some(ls) {
                        ns
                    } else if current_type == Some(ns) {
                        ls
                    } else {
                        return Err(DbError::BadData(format!(
                            "restrictionTimes.value names two restriction types: {RESTRICTION_TYPE_KEY} is \"{ns}\" and {LEGACY_RESTRICTION_TYPE_KEY} is \"{ls}\". Send {RESTRICTION_TYPE_KEY} alone: {LEGACY_RESTRICTION_TYPE_KEY} is its older spelling."
                        )));
                    }
                }
                (Some(ns), _) => ns,
                (None, Some(ls)) => ls,
                (None, None) => {
                    return Err(DbError::BadData(format!(
                        "restrictionTimes.value.{RESTRICTION_TYPE_KEY} is missing. Set it to {spelled}."
                    )));
                }
            }
        }
    };

    let mut normalized_day = value
        .get("dayRestrictionTimes")
        .cloned()
        .unwrap_or(Value::Null);
    let mut normalized_weekly: Vec<Value> = match value.get("weeklyRestrictionTimes") {
        Some(Value::Array(arr)) => arr.clone(),
        _ => Vec::new(),
    };

    match rtype {
        "Daily" => {
            let Some(day_obj) = value.get("dayRestrictionTimes").and_then(Value::as_object) else {
                return Err(DbError::BadData(format!(
                    "A Daily restriction needs restrictionTimes.value.dayRestrictionTimes: {{\"startTime\": ..., \"endTime\": ...}}, the window the layer is on call each day. For on call around the clock, set {RESTRICTION_TYPE_KEY} to None."
                )));
            };
            let start = parse_written_moment(
                day_obj.get("startTime"),
                "restrictionTimes.value.dayRestrictionTimes.startTime",
            )?;
            let end = parse_written_moment(
                day_obj.get("endTime"),
                "restrictionTimes.value.dayRestrictionTimes.endTime",
            )?;
            if utc_second_of_day(start) == utc_second_of_day(end) {
                return Err(DbError::BadData(
                    "Daily restriction 'From' and 'To' times cannot be the same. Choose a window with a positive duration, or set restrictions to None for 24/7 coverage."
                        .to_string(),
                ));
            }
            normalized_day = Value::Object(day_obj.clone());
        }
        "Weekly" => {
            let Some(weekly_arr) = value
                .get("weeklyRestrictionTimes")
                .and_then(Value::as_array)
            else {
                return Err(DbError::BadData(format!(
                    "A Weekly restriction needs restrictionTimes.value.weeklyRestrictionTimes: a list of windows, each {{\"startDay\", \"startTime\", \"endDay\", \"endTime\"}}. For on call around the clock, set {RESTRICTION_TYPE_KEY} to None."
                )));
            };
            let tz: Option<Tz> = schedule_timezone
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(|s| s.parse::<Tz>().ok());
            let stored_set: Vec<&Value> = stored_weekly_windows
                .map(|slice| slice.iter().collect())
                .unwrap_or_default();

            let mut checked_windows = Vec::with_capacity(weekly_arr.len());
            for (idx, win) in weekly_arr.iter().enumerate() {
                let name = format!("restrictionTimes.value.weeklyRestrictionTimes[{idx}]");
                let Some(win_obj) = win.as_object() else {
                    return Err(DbError::BadData(format!(
                        "{name} must be a window: {{\"startDay\", \"startTime\", \"endDay\", \"endTime\"}}."
                    )));
                };
                let start =
                    parse_written_moment(win_obj.get("startTime"), &format!("{name}.startTime"))?;
                let end = parse_written_moment(win_obj.get("endTime"), &format!("{name}.endTime"))?;
                if utc_second_of_week(start) == utc_second_of_week(end) {
                    return Err(DbError::BadData(format!(
                        "{name} opens and closes at the same moment of the week, so it is never open. Give it an end after its start, or set {RESTRICTION_TYPE_KEY} to None for on call around the clock."
                    )));
                }

                let mut out_win = win_obj.clone();
                let is_unchanged_stored = stored_set.contains(&win);
                if !is_unchanged_stored {
                    for (day_key, dt) in [("startDay", start), ("endDay", end)] {
                        let actual_wd = match tz {
                            Some(zone) => dt.with_timezone(&zone).weekday(),
                            None => dt.weekday(),
                        };
                        match win_obj.get(day_key).filter(|v| !v.is_null()) {
                            None => {
                                out_win.insert(
                                    day_key.to_string(),
                                    Value::String(weekday_name(actual_wd).to_string()),
                                );
                            }
                            Some(raw_day) => {
                                let Some(named_wd) = parse_day_name(raw_day) else {
                                    return Err(DbError::BadData(format!(
                                        "{name}.{day_key} is \"{}\", which is not a day of the week. Choose Monday, Tuesday, Wednesday, Thursday, Friday, Saturday or Sunday.",
                                        display_refused(raw_day)
                                    )));
                                };
                                let agrees = match tz {
                                    Some(_) => actual_wd == named_wd,
                                    None => can_fall_on_day_in_some_tz(dt, named_wd),
                                };
                                if !agrees {
                                    return Err(DbError::BadData(format!(
                                        "{name}.{day_key} names {}, but its time falls on {}. A window is on call on the days it names.",
                                        weekday_name(named_wd),
                                        weekday_name(actual_wd)
                                    )));
                                }
                                out_win.insert(
                                    day_key.to_string(),
                                    Value::String(weekday_name(named_wd).to_string()),
                                );
                            }
                        }
                    }
                }
                checked_windows.push(Value::Object(out_win));
            }
            normalized_weekly = checked_windows;
        }
        _ => {}
    }

    Ok(json!({
        "_type": "RestrictionTimes",
        "value": {
            "restrictionType": rtype,
            "dayRestrictionTimes": normalized_day,
            "weeklyRestrictionTimes": normalized_weekly
        }
    }))
}

async fn read_schedule_timezone(pool: &PgPool, schedule_id: Uuid) -> Option<String> {
    sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT "timezone" FROM "OnCallDutyPolicySchedule"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(schedule_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten()
    .filter(|tz| !tz.trim().is_empty())
}

// ============================================================================
// Schedule Roster Computation + shiftConfigVersion Bump + Calendar Cache Purge
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct ParsedRotation {
    unit: RotationUnit,
    count: i64,
}

#[derive(Debug, Clone, Copy)]
enum RotationUnit {
    Hour,
    Day,
    Week,
    Month,
    Year,
}

fn parse_stored_rotation(val: Option<&Value>) -> ParsedRotation {
    let default = ParsedRotation {
        unit: RotationUnit::Day,
        count: 1,
    };
    let Some(inner) = val
        .and_then(Value::as_object)
        .and_then(|o| o.get("value"))
        .and_then(Value::as_object)
    else {
        return default;
    };
    let unit = match inner.get("intervalType").and_then(Value::as_str) {
        Some("Hour") => RotationUnit::Hour,
        Some("Day") => RotationUnit::Day,
        Some("Week") => RotationUnit::Week,
        Some("Month") => RotationUnit::Month,
        Some("Year") => RotationUnit::Year,
        _ => RotationUnit::Day,
    };
    let count = inner
        .get("intervalCount")
        .and_then(parse_positive_int)
        .unwrap_or(1);
    ParsedRotation { unit, count }
}

fn step_rotation_dt(dt: DateTime<Utc>, rot: ParsedRotation, tz: Tz) -> DateTime<Utc> {
    match rot.unit {
        RotationUnit::Hour => dt + ChronoDuration::hours(rot.count),
        RotationUnit::Day => step_calendar_days(dt, rot.count, tz),
        RotationUnit::Week => step_calendar_days(dt, rot.count * 7, tz),
        RotationUnit::Month => step_calendar_months(dt, rot.count as i32, tz),
        RotationUnit::Year => step_calendar_months(dt, (rot.count * 12) as i32, tz),
    }
}

fn local_to_utc(tz: Tz, naive: NaiveDateTime) -> DateTime<Utc> {
    match tz.from_local_datetime(&naive) {
        chrono::LocalResult::Single(dt) => dt.with_timezone(&Utc),
        chrono::LocalResult::Ambiguous(first, _) => first.with_timezone(&Utc),
        chrono::LocalResult::None => (naive + ChronoDuration::hours(1)).and_utc(),
    }
}

fn step_calendar_days(dt: DateTime<Utc>, days: i64, tz: Tz) -> DateTime<Utc> {
    let local = dt.with_timezone(&tz).naive_local();
    let date = if days >= 0 {
        local.date().checked_add_days(Days::new(days as u64))
    } else {
        local
            .date()
            .checked_sub_days(Days::new(days.unsigned_abs()))
    }
    .unwrap_or(local.date());
    local_to_utc(tz, date.and_time(local.time()))
}

fn step_calendar_months(dt: DateTime<Utc>, months: i32, tz: Tz) -> DateTime<Utc> {
    let local = dt.with_timezone(&tz).naive_local();
    let total_months = local.year() * 12 + (local.month0() as i32) + months;
    let new_year = total_months.div_euclid(12);
    let new_month0 = total_months.rem_euclid(12) as u32;
    let last_day = last_day_of_month(new_year, new_month0 + 1);
    let new_day = local.day().min(last_day);
    let date = NaiveDate::from_ymd_opt(new_year, new_month0 + 1, new_day).unwrap_or(local.date());
    local_to_utc(tz, date.and_time(local.time()))
}

fn last_day_of_month(year: i32, month: u32) -> u32 {
    let next = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)
    };
    next.and_then(|d| d.pred_opt()).map_or(28, |d| d.day())
}

fn period_bounds_at(
    starts_at: DateTime<Utc>,
    hand_off_time: DateTime<Utc>,
    rot: ParsedRotation,
    tz: Tz,
    at: DateTime<Utc>,
) -> (DateTime<Utc>, DateTime<Utc>, usize) {
    let anchor_local = hand_off_time.with_timezone(&tz);
    let start_local = starts_at.with_timezone(&tz);
    let first_boundary = match rot.unit {
        RotationUnit::Hour => starts_at,
        _ => {
            let candidate =
                local_to_utc(tz, start_local.date_naive().and_time(anchor_local.time()));
            if candidate > starts_at {
                candidate
            } else {
                step_rotation_dt(candidate, rot, tz)
            }
        }
    };

    if at < first_boundary {
        return (starts_at, first_boundary, 0);
    }

    let mut period_start = first_boundary;
    let mut period_end = step_rotation_dt(period_start, rot, tz);
    let mut turn_idx: usize = 1;

    // Jump close to `at` in O(1) for large elapsed times before stepping.
    let approx_secs = match rot.unit {
        RotationUnit::Hour => rot.count * 3600,
        RotationUnit::Day => rot.count * 86_400,
        RotationUnit::Week => rot.count * 7 * 86_400,
        RotationUnit::Month => rot.count * 30 * 86_400,
        RotationUnit::Year => rot.count * 365 * 86_400,
    }
    .max(3600);
    let elapsed_secs = (at - period_start).num_seconds();
    if elapsed_secs > approx_secs * 2 {
        let jump = ((elapsed_secs / approx_secs) - 1).max(0);
        if jump > 0 {
            let jumped_rot = ParsedRotation {
                unit: rot.unit,
                count: rot.count.saturating_mul(jump),
            };
            let jumped = step_rotation_dt(period_start, jumped_rot, tz);
            if jumped <= at {
                period_start = jumped;
                period_end = step_rotation_dt(period_start, rot, tz);
                turn_idx = turn_idx.saturating_add(jump as usize);
            }
        }
    }

    for _ in 0..10_000 {
        if at < period_end {
            break;
        }
        period_start = period_end;
        period_end = step_rotation_dt(period_start, rot, tz);
        turn_idx = turn_idx.saturating_add(1);
    }

    (period_start, period_end, turn_idx)
}

fn is_active_under_restriction(restriction: Option<&Value>, tz: Tz, at: DateTime<Utc>) -> bool {
    let Some(rtype) = read_stored_restriction_type(restriction) else {
        return true;
    };
    let Some(inner) = restriction
        .and_then(Value::as_object)
        .and_then(|o| o.get("value"))
        .and_then(Value::as_object)
    else {
        return true;
    };
    let local = at.with_timezone(&tz);
    match rtype.as_str() {
        "None" => true,
        "Daily" => {
            let Some(day) = inner.get("dayRestrictionTimes").and_then(Value::as_object) else {
                return true;
            };
            let (Some(s_dt), Some(e_dt)) = (
                parse_timestamp(day.get("startTime")),
                parse_timestamp(day.get("endTime")),
            ) else {
                return true;
            };
            let s_min = s_dt.with_timezone(&tz).num_seconds_from_midnight();
            let e_min = e_dt.with_timezone(&tz).num_seconds_from_midnight();
            let cur = local.num_seconds_from_midnight();
            if s_min < e_min {
                cur >= s_min && cur < e_min
            } else {
                cur >= s_min || cur < e_min
            }
        }
        "Weekly" => {
            let Some(wins) = inner
                .get("weeklyRestrictionTimes")
                .and_then(Value::as_array)
            else {
                return false;
            };
            let cur_sec =
                local.weekday().num_days_from_monday() * 86_400 + local.num_seconds_from_midnight();
            for win in wins {
                let Some(obj) = win.as_object() else {
                    continue;
                };
                let (Some(s_dt), Some(e_dt)) = (
                    parse_timestamp(obj.get("startTime")),
                    parse_timestamp(obj.get("endTime")),
                ) else {
                    continue;
                };
                let s_loc = s_dt.with_timezone(&tz);
                let e_loc = e_dt.with_timezone(&tz);
                let s_wd = obj
                    .get("startDay")
                    .and_then(parse_day_name)
                    .unwrap_or_else(|| s_loc.weekday());
                let e_wd = obj
                    .get("endDay")
                    .and_then(parse_day_name)
                    .unwrap_or_else(|| e_loc.weekday());
                let s_sec =
                    s_wd.num_days_from_monday() * 86_400 + s_loc.num_seconds_from_midnight();
                let e_sec =
                    e_wd.num_days_from_monday() * 86_400 + e_loc.num_seconds_from_midnight();
                let inside = if s_sec < e_sec {
                    cur_sec >= s_sec && cur_sec < e_sec
                } else {
                    cur_sec >= s_sec || cur_sec < e_sec
                };
                if inside {
                    return true;
                }
            }
            false
        }
        _ => true,
    }
}

struct ShiftCandidate {
    user_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
}

fn next_active_shift_for_layer(
    users: &[Uuid],
    starts_at: DateTime<Utc>,
    hand_off_time: DateTime<Utc>,
    rot: ParsedRotation,
    restriction: Option<&Value>,
    tz: Tz,
    now: DateTime<Utc>,
) -> (Option<ShiftCandidate>, Option<ShiftCandidate>) {
    if users.is_empty() {
        return (None, None);
    }
    let eval_at = now.max(starts_at);
    let (mut p_start, mut p_end, mut turn_idx) =
        period_bounds_at(starts_at, hand_off_time, rot, tz, eval_at);

    let current = if starts_at <= now && is_active_under_restriction(restriction, tz, now) {
        let user_id = users[turn_idx % users.len()];
        Some(ShiftCandidate {
            user_id,
            start: p_start.max(starts_at),
            end: p_end,
        })
    } else {
        None
    };

    // Find next turn starting after `now` (or the first active turn if starts_at > now).
    let next = if starts_at > now {
        Some(ShiftCandidate {
            user_id: users[0],
            start: starts_at,
            end: p_end,
        })
    } else {
        p_start = p_end;
        p_end = step_rotation_dt(p_start, rot, tz);
        turn_idx = turn_idx.saturating_add(1);
        let next_user = users[turn_idx % users.len()];
        Some(ShiftCandidate {
            user_id: next_user,
            start: p_start,
            end: p_end,
        })
    };

    (current, next)
}

/// Refreshes `OnCallDutyPolicySchedule` cached roster fields, increments `shiftConfigVersion`,
/// invalidates `OnDutyPoliciesCache`, and purges calendar feed caches (`A4-T2-07`, `A5-T2-06`).
///
/// When `refresher` is filled (wired by `ou-app` to `ScheduleChangeTeller::tell`), delegates
/// directly to the canonical `ScheduleChangeTeller` without overwriting `currentUserIdOnRoster`
/// ahead of it (preventing hand-off notification suppression).
pub async fn refresh_schedule_roster_via_refresher_or_fallback(
    pool: &PgPool,
    cache: Option<&dyn HookCache>,
    refresher: Option<&ScheduleRosterRefresherRelay>,
    schedule_id: Uuid,
    extra_user_ids: &[Uuid],
) {
    if let Some(teller) = refresher.and_then(ScheduleRosterRefresherRelay::get) {
        if let Ok(Some(project_id)) = sqlx::query_scalar::<_, Uuid>(
            r#"SELECT "projectId" FROM "OnCallDutyPolicySchedule"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(schedule_id)
        .fetch_optional(pool)
        .await
        {
            teller
                .refresh_schedule(project_id, schedule_id, extra_user_ids)
                .await;
            purge_schedule_and_user_caches(pool, cache, project_id, schedule_id, extra_user_ids)
                .await;
            return;
        }
    }
    if let Err(err) = refresh_schedule_roster_inner(pool, cache, schedule_id, extra_user_ids).await
    {
        tracing::error!(
            schedule_id = %schedule_id,
            error = %err,
            "Failed to refresh on-call schedule roster and propagate shiftConfigVersion"
        );
    }
}

/// Refreshes `OnCallDutyPolicySchedule` cached roster fields, increments `shiftConfigVersion`,
/// and purges calendar feed caches (`A4-T2-07`). Best-effort: logs errors without failing the write.
pub async fn refresh_schedule_roster_and_propagate(
    pool: &PgPool,
    cache: Option<&dyn HookCache>,
    schedule_id: Uuid,
    extra_user_ids: &[Uuid],
) {
    refresh_schedule_roster_via_refresher_or_fallback(pool, cache, None, schedule_id, extra_user_ids)
        .await;
}

async fn purge_schedule_and_user_caches(
    pool: &PgPool,
    cache: Option<&dyn HookCache>,
    project_id: Uuid,
    schedule_id: Uuid,
    extra_user_ids: &[Uuid],
) {
    let Some(cache) = cache else {
        return;
    };
    let pid_str = project_id.to_string();
    bump_cache_generations(
        cache,
        ON_DUTY_POLICIES_CACHE_NAMESPACE,
        [pid_str.as_str()],
        DEFAULT_GENERATION_TTL,
    )
    .await;
    let sched_key = oncall_schedule_calendar_cache_key(&schedule_id.to_string());
    let _ = cache.delete(&sched_key).await;
    let proj_key = oncall_project_calendar_cache_key(&pid_str);
    let _ = cache.delete(&proj_key).await;

    let mut all_user_ids: BTreeSet<Uuid> = extra_user_ids.iter().copied().collect();
    if let Ok(layer_users) = sqlx::query_scalar::<_, Uuid>(
        r#"SELECT DISTINCT "userId"
           FROM "OnCallDutyPolicyScheduleLayerUser"
           WHERE "onCallDutyPolicyScheduleId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(schedule_id)
    .fetch_all(pool)
    .await
    {
        all_user_ids.extend(layer_users);
    }
    for uid in all_user_ids {
        let user_key = oncall_user_calendar_cache_key(&pid_str, &uid.to_string());
        let _ = cache.delete(&user_key).await;
    }
}

async fn refresh_schedule_roster_inner(
    pool: &PgPool,
    cache: Option<&dyn HookCache>,
    schedule_id: Uuid,
    extra_user_ids: &[Uuid],
) -> Result<(), DbError> {
    let sched_row = sqlx::query(
        r#"SELECT "projectId", "timezone"
           FROM "OnCallDutyPolicySchedule"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(schedule_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let Some(sched_row) = sched_row else {
        return Ok(());
    };
    let project_id: Uuid = sched_row
        .try_get("projectId")
        .map_err(|e| DbError::Database(e.to_string()))?;
    let tz_str: Option<String> = sched_row.try_get("timezone").ok().flatten();
    let tz: Tz = tz_str
        .as_deref()
        .map(str::trim)
        .and_then(|s| s.parse::<Tz>().ok())
        .unwrap_or(ou_tz::UTC);

    let layer_rows = sqlx::query(
        r#"SELECT "_id", "startsAt", "handOffTime", "rotation", "restrictionTimes",
                  "holidayCalendarId", "order"
           FROM "OnCallDutyPolicyScheduleLayer"
           WHERE "onCallDutyPolicyScheduleId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC NULLS LAST, "_id" ASC"#,
    )
    .bind(schedule_id)
    .fetch_all(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let layer_ids: Vec<Uuid> = layer_rows
        .iter()
        .filter_map(|r| r.try_get::<Uuid, _>("_id").ok())
        .collect();

    let holiday_cal_ids: Vec<Uuid> = layer_rows
        .iter()
        .filter_map(|r| r.try_get::<Option<Uuid>, _>("holidayCalendarId").ok().flatten())
        .collect();
    let mut holiday_ranges_by_cal: BTreeMap<Uuid, Vec<(String, String)>> = BTreeMap::new();
    if !holiday_cal_ids.is_empty() {
        let holiday_rows: Vec<(Uuid, String, String)> = sqlx::query_as(
            r#"SELECT "holidayCalendarId", "startsOn", "endsOn"
               FROM "Holiday"
               WHERE "holidayCalendarId" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
        )
        .bind(&holiday_cal_ids)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
        for (cid, start_on, end_on) in holiday_rows {
            holiday_ranges_by_cal
                .entry(cid)
                .or_default()
                .push((start_on, end_on));
        }
    }

    let mut users_by_layer: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
    let mut all_user_ids: BTreeSet<Uuid> = extra_user_ids.iter().copied().collect();

    if !layer_ids.is_empty() {
        let user_rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "onCallDutyPolicyScheduleLayerId", "userId"
               FROM "OnCallDutyPolicyScheduleLayerUser"
               WHERE "onCallDutyPolicyScheduleLayerId" = ANY($1::uuid[])
                 AND "deletedAt" IS NULL
               ORDER BY "order" ASC NULLS LAST, "_id" ASC"#,
        )
        .bind(&layer_ids)
        .fetch_all(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        for (lid, uid) in user_rows {
            users_by_layer.entry(lid).or_default().push(uid);
            all_user_ids.insert(uid);
        }
    }

    let now = Utc::now();
    let local_date_str = now.with_timezone(&tz).format("%Y-%m-%d").to_string();
    let mut current: Option<ShiftCandidate> = None;
    let mut next: Option<ShiftCandidate> = None;

    for row in &layer_rows {
        let Ok(lid) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let Some(users) = users_by_layer.get(&lid).filter(|u| !u.is_empty()) else {
            continue;
        };
        let starts_at: DateTime<Utc> = row
            .try_get::<Option<DateTime<Utc>>, _>("startsAt")
            .ok()
            .flatten()
            .unwrap_or(now);
        let hand_off_time: DateTime<Utc> = row
            .try_get::<Option<DateTime<Utc>>, _>("handOffTime")
            .ok()
            .flatten()
            .unwrap_or(starts_at);
        let rotation: Option<Value> = row.try_get("rotation").ok().flatten();
        let restriction: Option<Value> = row.try_get("restrictionTimes").ok().flatten();
        let holiday_cal_id: Option<Uuid> = row.try_get("holidayCalendarId").ok().flatten();
        let is_on_holiday = holiday_cal_id.is_some_and(|cid| {
            holiday_ranges_by_cal.get(&cid).is_some_and(|ranges| {
                ranges.iter().any(|(start_on, end_on)| {
                    local_date_str.as_str() >= start_on.as_str()
                        && local_date_str.as_str() <= end_on.as_str()
                })
            })
        });
        let rot = parse_stored_rotation(rotation.as_ref());

        let (mut layer_cur, layer_next) = next_active_shift_for_layer(
            users,
            starts_at,
            hand_off_time,
            rot,
            restriction.as_ref(),
            tz,
            now,
        );
        if is_on_holiday {
            layer_cur = None;
        }
        if current.is_none() {
            current = layer_cur;
        }
        if let Some(cand) = layer_next {
            let take = match &next {
                None => true,
                Some(existing) => cand.start < existing.start,
            };
            if take {
                next = Some(cand);
            }
        }
    }

    // Apply project-wide active user overrides (and policy-scoped overrides when this schedule is
    // attached to exactly one policy, matching `single_attached_policy_id`).
    let attached_policies: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "onCallDutyPolicyId"
           FROM "OnCallDutyPolicyEscalationRuleSchedule"
           WHERE "onCallDutyPolicyScheduleId" = $1
             AND "deletedAt" IS NULL
             AND "onCallDutyPolicyId" IS NOT NULL
           LIMIT 2"#,
    )
    .bind(schedule_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    let single_policy_id: Option<Uuid> = if attached_policies.len() == 1 {
        Some(attached_policies[0])
    } else {
        None
    };

    type OverrideRow = (Option<Uuid>, Uuid, DateTime<Utc>, DateTime<Utc>);
    let overrides: Vec<OverrideRow> = sqlx::query_as(
        r#"SELECT "overrideUserId", "routeAlertsToUserId", "startsAt", "endsAt"
           FROM "OnCallDutyPolicyUserOverride"
           WHERE "projectId" = $1
             AND ("onCallDutyPolicyId" IS NULL OR "onCallDutyPolicyId" = $3)
             AND "deletedAt" IS NULL
             AND "startsAt" <= $2
             AND "endsAt" > $2
           ORDER BY ("onCallDutyPolicyId" IS NOT NULL) DESC, "createdAt" DESC"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(single_policy_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    for (override_user_id, route_to_user_id, o_start, o_end) in overrides {
        let applies = match (override_user_id, &current) {
            (None, _) => true,
            (Some(target), Some(cur)) => cur.user_id == target,
            (Some(_), None) => false,
        };
        if applies {
            current = Some(ShiftCandidate {
                user_id: route_to_user_id,
                start: o_start,
                end: o_end,
            });
            all_user_ids.insert(route_to_user_id);
            break;
        }
    }

    sqlx::query(
        r#"UPDATE "OnCallDutyPolicySchedule"
           SET "currentUserIdOnRoster" = $2,
               "nextUserIdOnRoster" = $3,
               "rosterStartAt" = $4,
               "rosterHandoffAt" = $5,
               "rosterNextStartAt" = $6,
               "rosterNextHandoffAt" = $7,
               "rosterRefreshDueAt" = NOW(),
               "shiftConfigVersion" = COALESCE("shiftConfigVersion", 0) + 1,
               "version" = "version" + 1,
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(schedule_id)
    .bind(current.as_ref().map(|c| c.user_id))
    .bind(next.as_ref().map(|n| n.user_id))
    .bind(current.as_ref().map(|c| c.start))
    .bind(current.as_ref().map(|c| c.end))
    .bind(next.as_ref().map(|n| n.start))
    .bind(next.as_ref().map(|n| n.end))
    .execute(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let extra_vec: Vec<Uuid> = all_user_ids.into_iter().collect();
    purge_schedule_and_user_caches(pool, cache, project_id, schedule_id, &extra_vec).await;

    Ok(())
}

// ============================================================================
// OnCallDutyPolicyScheduleLayerHooks
// ============================================================================

#[derive(Debug, Clone)]
struct DeletedLayerSnapshot {
    id: Uuid,
    schedule_id: Uuid,
    user_ids: Vec<Uuid>,
}

/// `OnCallDutyPolicyScheduleLayer` hooks (`OnCallDutyPolicyScheduleLayerService.ts`, `A4-T2-07`, `A5-T2-06`).
#[derive(Clone, Default)]
pub struct OnCallDutyPolicyScheduleLayerHooks {
    cache: Option<Arc<dyn HookCache>>,
    schedule_roster_refresher: ScheduleRosterRefresherRelay,
}

impl std::fmt::Debug for OnCallDutyPolicyScheduleLayerHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OnCallDutyPolicyScheduleLayerHooks")
            .field("has_cache", &self.cache.is_some())
            .field("refresher", &self.schedule_roster_refresher)
            .finish()
    }
}

impl OnCallDutyPolicyScheduleLayerHooks {
    /// Creates hooks with an optional cache for calendar feed invalidation.
    pub fn new(cache: Option<Arc<dyn HookCache>>) -> Self {
        Self {
            cache,
            schedule_roster_refresher: ScheduleRosterRefresherRelay::new(),
        }
    }

    /// Delegates schedule roster refreshes to the canonical `ScheduleChangeTeller` relay.
    pub fn with_schedule_roster_refresher(
        mut self,
        refresher: ScheduleRosterRefresherRelay,
    ) -> Self {
        self.schedule_roster_refresher = refresher;
        self
    }

    async fn refresh_schedule(&self, pool: &PgPool, schedule_id: Uuid, extra_user_ids: &[Uuid]) {
        refresh_schedule_roster_via_refresher_or_fallback(
            pool,
            self.cache.as_deref(),
            Some(&self.schedule_roster_refresher),
            schedule_id,
            extra_user_ids,
        )
        .await;
    }
}

#[async_trait]
impl ModelHooks for OnCallDutyPolicyScheduleLayerHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let Some(schedule_id_str) = create_by
            .data
            .get("onCallDutyPolicyScheduleId")
            .and_then(relation_id::read)
            .or_else(|| {
                create_by
                    .data
                    .get("onCallDutyPolicySchedule")
                    .and_then(relation_id::read)
            })
        else {
            return Err(DbError::BadData(
                "onCallDutyPolicyScheduleId is required".to_string(),
            ));
        };
        create_by.data.insert(
            "onCallDutyPolicyScheduleId".to_string(),
            Value::String(schedule_id_str.clone()),
        );

        let rotation_in = create_by
            .data
            .get("rotation")
            .filter(|v| !v.is_null())
            .cloned()
            .unwrap_or_else(default_layer_rotation);
        let validated_rot = validate_written_rotation(&rotation_in)?;
        create_by.data.insert("rotation".to_string(), validated_rot);

        let restriction_in = create_by
            .data
            .get("restrictionTimes")
            .filter(|v| !v.is_null())
            .cloned()
            .unwrap_or_else(default_layer_restriction_times);
        let schedule_tz = match (
            ctx.service.primary_pool(),
            Uuid::parse_str(&schedule_id_str).ok(),
        ) {
            (Some(pool), Some(sid)) => read_schedule_timezone(pool, sid).await,
            _ => None,
        };
        let validated_rt = validate_written_restriction_times(
            &restriction_in,
            None,
            schedule_tz.as_deref(),
            None,
        )?;
        create_by
            .data
            .insert("restrictionTimes".to_string(), validated_rt);

        if order_is_unset(&create_by.data) {
            let mut scope = Map::new();
            scope.insert(
                "onCallDutyPolicyScheduleId".to_string(),
                Value::String(schedule_id_str),
            );
            if let Some(pid) = project_id_of(&create_by.data, &create_by.props) {
                scope.insert("projectId".to_string(), Value::String(pid));
            }
            let order = next_append_order(ctx, scope).await?;
            create_by.data.insert("order".to_string(), json!(order));
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let (Some(pool), Some(schedule_id)) = (
            ctx.service.primary_pool(),
            created
                .get("onCallDutyPolicyScheduleId")
                .and_then(relation_id::read)
                .and_then(|s| Uuid::parse_str(&s).ok()),
        ) {
            self.refresh_schedule(pool, schedule_id, &[]).await;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(raw_rot) = update_by
            .data
            .get("rotation")
            .filter(|v| !v.is_null())
            .cloned()
        {
            let validated_rot = validate_written_rotation(&raw_rot)?;
            update_by.data.insert("rotation".to_string(), validated_rot);
        }

        if let Some(raw_rt) = update_by
            .data
            .get("restrictionTimes")
            .filter(|v| !v.is_null())
            .cloned()
        {
            let select = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("onCallDutyPolicyScheduleId".to_string(), Value::Bool(true)),
                ("restrictionTimes".to_string(), Value::Bool(true)),
            ]);
            let layers = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;

            let current_types: BTreeSet<String> = layers
                .iter()
                .map(|l| {
                    read_stored_restriction_type(l.get("restrictionTimes"))
                        .unwrap_or_else(|| "None".to_string())
                })
                .collect();
            let single_current_type = if current_types.len() == 1 {
                current_types.into_iter().next()
            } else {
                None
            };

            let mut checked: Option<Value> = None;
            if layers.is_empty() {
                checked = Some(validate_written_restriction_times(
                    &raw_rt,
                    single_current_type.as_deref(),
                    None,
                    None,
                )?);
            } else {
                for layer in &layers {
                    let schedule_tz = match (
                        ctx.service.primary_pool(),
                        layer
                            .get("onCallDutyPolicyScheduleId")
                            .and_then(relation_id::read)
                            .and_then(|s| Uuid::parse_str(&s).ok()),
                    ) {
                        (Some(pool), Some(sid)) => read_schedule_timezone(pool, sid).await,
                        _ => None,
                    };
                    let stored_weekly = read_stored_weekly_windows(layer.get("restrictionTimes"));
                    let for_layer = validate_written_restriction_times(
                        &raw_rt,
                        single_current_type.as_deref(),
                        schedule_tz.as_deref(),
                        Some(&stored_weekly),
                    )?;
                    if let Some(ref prev) = checked {
                        if prev != &for_layer {
                            return Err(DbError::BadData(
                                "This update writes layers of schedules in different time zones, where a day a window leaves out reads otherwise. Name each window's startDay and endDay."
                                    .to_string(),
                            ));
                        }
                    }
                    checked = Some(for_layer);
                }
            }
            if let Some(validated_rt) = checked {
                update_by
                    .data
                    .insert("restrictionTimes".to_string(), validated_rt);
            }
        }

        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        _on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if updated_ids.is_empty() {
            return Ok(());
        }
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        let schedule_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "onCallDutyPolicyScheduleId"
               FROM "OnCallDutyPolicyScheduleLayer"
               WHERE "_id" = ANY($1::uuid[]) AND "onCallDutyPolicyScheduleId" IS NOT NULL"#,
        )
        .bind(updated_ids)
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        for sid in schedule_ids {
            self.refresh_schedule(pool, sid, &[]).await;
        }
        Ok(())
    }

    async fn on_move_in_list_success(
        &self,
        ctx: HookContext<'_>,
        row: &PgRow,
        changed_rows: &[MovedRow],
        _props: &InteractionProps,
    ) -> Result<(), DbError> {
        if changed_rows.is_empty() {
            return Ok(());
        }
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        let mut schedule_id = row
            .get("onCallDutyPolicyScheduleId")
            .and_then(relation_id::read)
            .and_then(|s| Uuid::parse_str(s.trim()).ok());
        if schedule_id.is_none() {
            let ids: Vec<Uuid> = changed_rows
                .iter()
                .filter_map(|r| Uuid::parse_str(r.id.trim()).ok())
                .collect();
            if !ids.is_empty() {
                schedule_id = sqlx::query_scalar::<_, Option<Uuid>>(
                    r#"SELECT "onCallDutyPolicyScheduleId"
                       FROM "OnCallDutyPolicyScheduleLayer"
                       WHERE "_id" = ANY($1::uuid[]) AND "onCallDutyPolicyScheduleId" IS NOT NULL
                       LIMIT 1"#,
                )
                .bind(&ids)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten()
                .flatten();
            }
        }
        if let Some(sid) = schedule_id {
            self.refresh_schedule(pool, sid, &[]).await;
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if !delete_by.props.is_root && delete_by.query.get("_id").is_none_or(Value::is_null) {
            return Err(DbError::BadData(
                "_id should be present when deleting a schedule layer. Please try the delete with objectId"
                    .to_string(),
            ));
        }

        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("onCallDutyPolicyScheduleId".to_string(), Value::Bool(true)),
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;

        if !delete_by.props.is_root && rows.len() > 1 {
            return Err(DbError::BadData(
                "Delete one schedule layer at a time.".to_string(),
            ));
        }

        let mut snapshots = Vec::new();
        let pool = ctx.service.primary_pool();
        for row in &rows {
            let (Some(id), Some(schedule_id)) = (
                row.get("_id")
                    .and_then(relation_id::read)
                    .and_then(|s| Uuid::parse_str(&s).ok()),
                row.get("onCallDutyPolicyScheduleId")
                    .and_then(relation_id::read)
                    .and_then(|s| Uuid::parse_str(&s).ok()),
            ) else {
                continue;
            };
            let user_ids = if let Some(pool) = pool {
                sqlx::query_scalar::<_, Uuid>(
                    r#"SELECT DISTINCT "userId"
                       FROM "OnCallDutyPolicyScheduleLayerUser"
                       WHERE "onCallDutyPolicyScheduleLayerId" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(id)
                .fetch_all(pool)
                .await
                .unwrap_or_default()
            } else {
                Vec::new()
            };
            snapshots.push(DeletedLayerSnapshot {
                id,
                schedule_id,
                user_ids,
            });
        }

        if snapshots.is_empty() {
            Ok(OnDelete::new(delete_by))
        } else {
            Ok(OnDelete::with_carry_forward(
                delete_by,
                CarryForward::new(snapshots),
            ))
        }
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if deleted_ids.is_empty() {
            return Ok(());
        }
        let Some(snapshots) = on_delete.carry_forward.take::<Vec<DeletedLayerSnapshot>>() else {
            return Ok(());
        };
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        let deleted_set: HashSet<Uuid> = deleted_ids.iter().copied().collect();
        let mut users_by_schedule: BTreeMap<Uuid, BTreeSet<Uuid>> = BTreeMap::new();
        for snap in snapshots {
            if deleted_set.contains(&snap.id) {
                users_by_schedule
                    .entry(snap.schedule_id)
                    .or_default()
                    .extend(snap.user_ids);
            }
        }
        for (sid, users) in users_by_schedule {
            let extra: Vec<Uuid> = users.into_iter().collect();
            self.refresh_schedule(pool, sid, &extra).await;
        }
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.on_delete_success(ctx, on_delete, deleted_ids).await
    }
}

// ============================================================================
// OnCallDutyPolicyScheduleLayerUserHooks
// ============================================================================

#[derive(Debug, Clone)]
struct DeletedLayerUserSnapshot {
    id: Uuid,
    schedule_id: Uuid,
    user_id: Option<Uuid>,
}

/// `OnCallDutyPolicyScheduleLayerUser` hooks
/// (`OnCallDutyPolicyScheduleLayerUserService.ts`, `A4-T2-07`, `A5-T2-06`).
#[derive(Clone, Default)]
pub struct OnCallDutyPolicyScheduleLayerUserHooks {
    cache: Option<Arc<dyn HookCache>>,
    schedule_roster_refresher: ScheduleRosterRefresherRelay,
}

impl std::fmt::Debug for OnCallDutyPolicyScheduleLayerUserHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OnCallDutyPolicyScheduleLayerUserHooks")
            .field("has_cache", &self.cache.is_some())
            .field("refresher", &self.schedule_roster_refresher)
            .finish()
    }
}

impl OnCallDutyPolicyScheduleLayerUserHooks {
    /// Creates hooks with an optional cache for calendar feed invalidation.
    pub fn new(cache: Option<Arc<dyn HookCache>>) -> Self {
        Self {
            cache,
            schedule_roster_refresher: ScheduleRosterRefresherRelay::new(),
        }
    }

    /// Delegates schedule roster refreshes to the canonical `ScheduleChangeTeller` relay.
    pub fn with_schedule_roster_refresher(
        mut self,
        refresher: ScheduleRosterRefresherRelay,
    ) -> Self {
        self.schedule_roster_refresher = refresher;
        self
    }

    async fn refresh_schedule(&self, pool: &PgPool, schedule_id: Uuid, extra_user_ids: &[Uuid]) {
        refresh_schedule_roster_via_refresher_or_fallback(
            pool,
            self.cache.as_deref(),
            Some(&self.schedule_roster_refresher),
            schedule_id,
            extra_user_ids,
        )
        .await;
    }
}

#[async_trait]
impl ModelHooks for OnCallDutyPolicyScheduleLayerUserHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let Some(layer_id) = relation_id::read_consistent(
            &create_by.data,
            &[
                "onCallDutyPolicyScheduleLayerId",
                "onCallDutyPolicyScheduleLayer",
            ],
            "On-Call Duty Policy Schedule Layer",
        )?
        else {
            return Err(DbError::BadData(
                "onCallDutyPolicyScheduleLayerId is required".to_string(),
            ));
        };

        if relation_id::read_consistent(&create_by.data, &["userId", "user"], "User")?.is_none() {
            return Err(DbError::BadData("userId is required".to_string()));
        }

        if order_is_unset(&create_by.data) {
            let mut scope = Map::new();
            scope.insert(
                "onCallDutyPolicyScheduleLayerId".to_string(),
                Value::String(layer_id),
            );
            if let Some(pid) = project_id_of(&create_by.data, &create_by.props) {
                scope.insert("projectId".to_string(), Value::String(pid));
            }
            let order = next_append_order(ctx, scope).await?;
            create_by.data.insert("order".to_string(), json!(order));
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(created);
        };
        let schedule_id = created
            .get("onCallDutyPolicyScheduleId")
            .and_then(relation_id::read)
            .and_then(|s| Uuid::parse_str(&s).ok());
        let user_id = created
            .get("userId")
            .and_then(relation_id::read)
            .and_then(|s| Uuid::parse_str(&s).ok());
        let resolved_sid = match schedule_id {
            Some(sid) => Some(sid),
            None => {
                if let Some(lid) = created
                    .get("onCallDutyPolicyScheduleLayerId")
                    .and_then(relation_id::read)
                    .and_then(|s| Uuid::parse_str(&s).ok())
                {
                    sqlx::query_scalar::<_, Option<Uuid>>(
                        r#"SELECT "onCallDutyPolicyScheduleId" FROM "OnCallDutyPolicyScheduleLayer" WHERE "_id" = $1"#,
                    )
                    .bind(lid)
                    .fetch_optional(pool)
                    .await
                    .ok()
                    .flatten()
                    .flatten()
                } else {
                    None
                }
            }
        };
        if let Some(sid) = resolved_sid {
            let extra: Vec<Uuid> = user_id.into_iter().collect();
            self.refresh_schedule(pool, sid, &extra).await;
        }
        Ok(created)
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        _on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if updated_ids.is_empty() {
            return Ok(());
        }
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        let rows: Vec<(Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
            r#"SELECT lu."onCallDutyPolicyScheduleId", lu."userId"
               FROM "OnCallDutyPolicyScheduleLayerUser" lu
               WHERE lu."_id" = ANY($1::uuid[])"#,
        )
        .bind(updated_ids)
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        let mut users_by_schedule: BTreeMap<Uuid, BTreeSet<Uuid>> = BTreeMap::new();
        for (sid_opt, uid_opt) in rows {
            if let Some(sid) = sid_opt {
                let entry = users_by_schedule.entry(sid).or_default();
                if let Some(uid) = uid_opt {
                    entry.insert(uid);
                }
            }
        }
        for (sid, users) in users_by_schedule {
            let extra: Vec<Uuid> = users.into_iter().collect();
            self.refresh_schedule(pool, sid, &extra).await;
        }
        Ok(())
    }

    async fn on_move_in_list_success(
        &self,
        ctx: HookContext<'_>,
        row: &PgRow,
        changed_rows: &[MovedRow],
        _props: &InteractionProps,
    ) -> Result<(), DbError> {
        if changed_rows.is_empty() {
            return Ok(());
        }
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        let ids: Vec<Uuid> = changed_rows
            .iter()
            .filter_map(|r| Uuid::parse_str(r.id.trim()).ok())
            .collect();
        let rows: Vec<(Option<Uuid>, Option<Uuid>)> = if ids.is_empty() {
            Vec::new()
        } else {
            sqlx::query_as(
                r#"SELECT COALESCE(lu."onCallDutyPolicyScheduleId", l."onCallDutyPolicyScheduleId"),
                          lu."userId"
                   FROM "OnCallDutyPolicyScheduleLayerUser" lu
                   LEFT JOIN "OnCallDutyPolicyScheduleLayer" l
                     ON l."_id" = lu."onCallDutyPolicyScheduleLayerId"
                   WHERE lu."_id" = ANY($1::uuid[])"#,
            )
            .bind(&ids)
            .fetch_all(pool)
            .await
            .unwrap_or_default()
        };
        let fallback_sid = row
            .get("onCallDutyPolicyScheduleId")
            .and_then(relation_id::read)
            .and_then(|s| Uuid::parse_str(s.trim()).ok());
        let mut users_by_schedule: BTreeMap<Uuid, BTreeSet<Uuid>> = BTreeMap::new();
        for (sid_opt, uid_opt) in rows {
            if let Some(sid) = sid_opt.or(fallback_sid) {
                let entry = users_by_schedule.entry(sid).or_default();
                if let Some(uid) = uid_opt {
                    entry.insert(uid);
                }
            }
        }
        if users_by_schedule.is_empty() {
            if let Some(sid) = fallback_sid {
                users_by_schedule.entry(sid).or_default();
            }
        }
        for (sid, users) in users_by_schedule {
            let extra: Vec<Uuid> = users.into_iter().collect();
            self.refresh_schedule(pool, sid, &extra).await;
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if !delete_by.props.is_root && delete_by.query.get("_id").is_none_or(Value::is_null) {
            return Err(DbError::BadData(
                "_id should be present when deleting status page resource. Please try the delete with objectId"
                    .to_string(),
            ));
        }

        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("onCallDutyPolicyScheduleId".to_string(), Value::Bool(true)),
            ("userId".to_string(), Value::Bool(true)),
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;

        if !delete_by.props.is_root && rows.len() > 1 {
            return Err(DbError::BadData(
                "Remove one person from a schedule layer at a time.".to_string(),
            ));
        }

        let snapshots: Vec<DeletedLayerUserSnapshot> = rows
            .iter()
            .filter_map(|row| {
                let id = row
                    .get("_id")
                    .and_then(relation_id::read)
                    .and_then(|s| Uuid::parse_str(&s).ok())?;
                let schedule_id = row
                    .get("onCallDutyPolicyScheduleId")
                    .and_then(relation_id::read)
                    .and_then(|s| Uuid::parse_str(&s).ok())?;
                let user_id = row
                    .get("userId")
                    .and_then(relation_id::read)
                    .and_then(|s| Uuid::parse_str(&s).ok());
                Some(DeletedLayerUserSnapshot {
                    id,
                    schedule_id,
                    user_id,
                })
            })
            .collect();

        if snapshots.is_empty() {
            Ok(OnDelete::new(delete_by))
        } else {
            Ok(OnDelete::with_carry_forward(
                delete_by,
                CarryForward::new(snapshots),
            ))
        }
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if deleted_ids.is_empty() {
            return Ok(());
        }
        let Some(snapshots) = on_delete
            .carry_forward
            .take::<Vec<DeletedLayerUserSnapshot>>()
        else {
            return Ok(());
        };
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        let deleted_set: HashSet<Uuid> = deleted_ids.iter().copied().collect();
        let mut users_by_schedule: BTreeMap<Uuid, BTreeSet<Uuid>> = BTreeMap::new();
        for snap in snapshots {
            if deleted_set.contains(&snap.id) {
                let entry = users_by_schedule.entry(snap.schedule_id).or_default();
                if let Some(uid) = snap.user_id {
                    entry.insert(uid);
                }
            }
        }
        for (sid, users) in users_by_schedule {
            let extra: Vec<Uuid> = users.into_iter().collect();
            self.refresh_schedule(pool, sid, &extra).await;
        }
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.on_delete_success(ctx, on_delete, deleted_ids).await
    }
}
