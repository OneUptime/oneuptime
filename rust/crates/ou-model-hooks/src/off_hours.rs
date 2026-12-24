//! When an off-hours schedule's resources run (`Types/Cloud/CloudOffHours`), and the hooks
//! of a schedule (`CloudOffHoursScheduleService`): its hours, days, time zone and tag are
//! checked as they are written, so a schedule never reads its hours one way and stops
//! resources another. A new schedule runs its resources Monday to Friday, 08:00 to 19:00,
//! in UTC, unless it says otherwise. One that is switched on, or given others to stop, begins
//! anew: its next run is its first.

use crate::common::select_of;
use crate::js;
use async_trait::async_trait;
use ou_db_pg::{
    relation_id, CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy,
};
use serde_json::Value;
use uuid::Uuid;

/// The days resources run on, as a new schedule starts.
pub const CLOUD_OFF_HOURS_DEFAULT_DAYS: [&str; 5] =
    ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday"];
/// When resources start, as a new schedule starts.
pub const CLOUD_OFF_HOURS_DEFAULT_START: &str = "08:00";
/// When resources stop, as a new schedule starts.
pub const CLOUD_OFF_HOURS_DEFAULT_STOP: &str = "19:00";
/// The zone a schedule's hours are read in when it names none.
pub const CLOUD_OFF_HOURS_DEFAULT_TIMEZONE: &str = "UTC";
/// The week, Monday first.
pub const CLOUD_OFF_HOURS_WEEK: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

/// The columns a write of a schedule is checked on.
const SCHEDULE_COLUMNS: [&str; 6] = [
    "timezone",
    "startTime",
    "stopTime",
    "workingDays",
    "tagKey",
    "tagValue",
];

/// The switches with which a schedule stops more once they are on.
const SWITCHES: [&str; 3] = ["isEnabled", "stopsInstances", "stopsDatabases"];
/// The tag that picks a schedule's resources.
const TAG: [&str; 2] = ["tagKey", "tagValue"];
/// The one account a schedule reads, or none for every account.
const ACCOUNT: &str = "cloudAccountId";

/// `readCloudOffHoursClock`: "08:00" as minutes after midnight, or `None` when it is not a
/// time on a 24-hour clock.
pub fn read_clock(value: &Value) -> Option<u32> {
    let text = js::trim(value.as_str()?);
    let (hours, minutes) = text.split_once(':')?;
    let two_digits = |part: &str| part.len() == 2 && part.bytes().all(|b| b.is_ascii_digit());
    if !two_digits(hours) || !two_digits(minutes) {
        return None;
    }
    let hours: u32 = hours.parse().ok()?;
    let minutes: u32 = minutes.parse().ok()?;
    (hours < 24 && minutes < 60).then_some(hours * 60 + minutes)
}

/// `isCloudOffHoursDay`.
pub fn is_day(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|day| CLOUD_OFF_HOURS_WEEK.contains(&day))
}

/// `isKnownCloudOffHoursTimezone`: a time zone of the tz database, by its name in any case.
pub fn is_known_timezone(value: &Value) -> bool {
    value.as_str().is_some_and(|name| {
        let name = js::trim(name);
        ou_tz::TZ_VARIANTS
            .iter()
            .any(|zone| zone.name().eq_ignore_ascii_case(name))
    })
}

/// `getCloudOffHoursScheduleProblem`: why a schedule cannot be saved with `values` - the
/// columns a write sends - or `None` when it can.
pub fn schedule_problem(values: &PgRow) -> Option<String> {
    if values
        .get("timezone")
        .is_some_and(|zone| !is_known_timezone(zone))
    {
        return Some(
            "Choose the time zone the working hours are in, such as Europe/Berlin.".to_string(),
        );
    }
    for (column, what, example) in [
        ("startTime", "start", "08:00"),
        ("stopTime", "stop", "19:00"),
    ] {
        if values
            .get(column)
            .is_some_and(|time| read_clock(time).is_none())
        {
            return Some(format!(
                "Write the {what} time on a 24-hour clock, such as {example}."
            ));
        }
    }
    if let (Some(start), Some(stop)) = (values.get("startTime"), values.get("stopTime")) {
        if read_clock(start) == read_clock(stop) {
            return Some("Resources must stop at a different time than they start.".to_string());
        }
    }
    if let Some(days) = values.get("workingDays").filter(|days| !days.is_null()) {
        let fits = days
            .as_array()
            .is_some_and(|days| (1..=7).contains(&days.len()) && days.iter().all(is_day));
        if !fits {
            return Some("Pick the days resources run, from Monday to Sunday.".to_string());
        }
    }
    for (column, what, max) in [("tagKey", "tag key", 128), ("tagValue", "tag value", 256)] {
        let Some(value) = values.get(column) else {
            continue;
        };
        let fits = value
            .as_str()
            .is_some_and(|text| !js::trim(text).is_empty() && js::length(text) <= max);
        if !fits {
            return Some(format!(
                "Write the {what} that picks the resources, at most {max} characters."
            ));
        }
    }
    None
}

/// `(value || fallback).trim()`: a value a create left out, or sent empty, is `fallback`. A
/// value that is not text, on which Node's `trim()` throws a TypeError (a 500), is left to
/// the check, which refuses it as the schedule's problem.
fn text_or(value: Option<&Value>, fallback: &str) -> Value {
    match value.filter(|_| !js::is_falsy(value)) {
        None => Value::String(fallback.to_string()),
        Some(Value::String(text)) => Value::String(js::trim(text).to_string()),
        Some(other) => other.clone(),
    }
}

fn assert_fits(values: &PgRow) -> Result<(), DbError> {
    schedule_problem(values).map_or(Ok(()), |problem| Err(DbError::BadData(problem)))
}

/// Whether a schedule held as `before` begins anew with what an update writes: it is switched
/// on, or picks others from then on. A value written as it was changes nothing.
fn begins_anew(before: &PgRow, written: &PgRow) -> bool {
    let is_on = |schedule: &PgRow, switch: &str| schedule.get(switch) == Some(&Value::Bool(true));
    let account_of = |schedule: &PgRow| {
        let account = schedule.get(ACCOUNT).and_then(relation_id::read);
        account.map(|id| id.to_ascii_lowercase())
    };
    SWITCHES
        .iter()
        .any(|switch| is_on(written, switch) && !is_on(before, switch))
        || TAG.iter().any(|column| {
            written.contains_key(*column) && written.get(*column) != before.get(*column)
        })
        || (written.contains_key(ACCOUNT) && account_of(written) != account_of(before))
}

/// Takes the last run off each of `schedules` that begins anew with the update: with none it
/// does what a new schedule does, and its next run outside working hours stops what it picks.
fn forget_last_runs(schedules: &[PgRow], update_by: &mut UpdateBy) {
    let begin_anew: Vec<String> = schedules
        .iter()
        .filter(|schedule| begins_anew(schedule, &update_by.data))
        .filter_map(|schedule| relation_id::read(schedule.get("_id")?))
        .filter_map(|id| Some(format!("'{}'", Uuid::parse_str(&id).ok()?)))
        .collect();
    if !begin_anew.is_empty() {
        let last_run = format!(
            r#"CASE WHEN "_id" IN ({}) THEN NULL ELSE "lastRunAt" END"#,
            begin_anew.join(", ")
        );
        update_by
            .row_write_sql
            .insert("lastRunAt".to_string(), last_run);
    }
}

/// The hooks of `CloudOffHoursSchedule`.
#[derive(Debug, Clone, Copy, Default)]
pub struct CloudOffHoursScheduleHooks;

#[async_trait]
impl ModelHooks for CloudOffHoursScheduleHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let days = match data.get("workingDays") {
            Some(Value::Array(days)) if !days.is_empty() => Value::Array(days.clone()),
            _ => Value::from(CLOUD_OFF_HOURS_DEFAULT_DAYS.to_vec()),
        };
        let written = [
            (
                "timezone",
                text_or(data.get("timezone"), CLOUD_OFF_HOURS_DEFAULT_TIMEZONE),
            ),
            (
                "startTime",
                text_or(data.get("startTime"), CLOUD_OFF_HOURS_DEFAULT_START),
            ),
            (
                "stopTime",
                text_or(data.get("stopTime"), CLOUD_OFF_HOURS_DEFAULT_STOP),
            ),
            ("workingDays", days),
            ("tagKey", text_or(data.get("tagKey"), "")),
            ("tagValue", text_or(data.get("tagValue"), "")),
        ];
        let mut values = PgRow::new();
        for (column, value) in written {
            data.insert(column.to_string(), value.clone());
            values.insert(column.to_string(), value);
        }
        assert_fits(&values)?;
        Ok(OnCreate::new(create_by))
    }

    /// An edit is checked for what it writes; a stop time written alone is checked against
    /// itself (the start it is compared with is read by the form, which writes both).
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let data = &mut update_by.data;
        let mut written = PgRow::new();
        for column in SCHEDULE_COLUMNS {
            let Some(value) = data.get(column) else {
                continue;
            };
            let value = match value {
                Value::String(text) => Value::String(js::trim(text).to_string()),
                other => other.clone(),
            };
            data.insert(column.to_string(), value.clone());
            written.insert(column.to_string(), value);
        }
        assert_fits(&written)?;
        let compared = [&["_id", ACCOUNT][..], &SWITCHES, &TAG].concat();
        let schedules = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select_of(&compared))
            .await?;
        forget_last_runs(&schedules, &mut update_by);
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn values(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_schedule_s_hours_days_zone_and_tag_are_checked() {
        assert_eq!(read_clock(&json!(" 08:05 ")), Some(485));
        assert_eq!(read_clock(&json!("23:59")), Some(1439));
        for not_a_time in [
            json!("24:00"),
            json!("8:00"),
            json!("08:60"),
            json!("0800"),
            json!("a8:00"),
            json!(800),
        ] {
            assert_eq!(read_clock(&not_a_time), None, "{not_a_time}");
        }
        assert!(is_known_timezone(&json!(" europe/berlin ")));
        assert!(!is_known_timezone(&json!("Mars/Olympus")));
        assert!(!is_known_timezone(&json!(1)));

        let fits = values(json!({
            "timezone": "UTC", "startTime": "08:00", "stopTime": "19:00",
            "workingDays": ["Monday"], "tagKey": "env", "tagValue": "dev"
        }));
        assert_eq!(schedule_problem(&fits), None);
        let problem = |change: Value| {
            let mut written = fits.clone();
            written.extend(values(change));
            schedule_problem(&written)
        };
        assert_eq!(
            problem(json!({"timezone": "Nowhere"})).as_deref(),
            Some("Choose the time zone the working hours are in, such as Europe/Berlin.")
        );
        assert_eq!(
            problem(json!({"startTime": "8"})).as_deref(),
            Some("Write the start time on a 24-hour clock, such as 08:00.")
        );
        assert_eq!(
            problem(json!({"stopTime": "late"})).as_deref(),
            Some("Write the stop time on a 24-hour clock, such as 19:00.")
        );
        assert_eq!(
            problem(json!({"stopTime": "08:00"})).as_deref(),
            Some("Resources must stop at a different time than they start.")
        );
        for days in [
            json!([]),
            json!(["Funday"]),
            json!("Monday"),
            Value::from(vec!["Monday"; 8]),
        ] {
            assert_eq!(
                problem(json!({ "workingDays": days })).as_deref(),
                Some("Pick the days resources run, from Monday to Sunday.")
            );
        }
        assert_eq!(problem(json!({"workingDays": null})), None);
        assert_eq!(
            problem(json!({"tagKey": " "})).as_deref(),
            Some("Write the tag key that picks the resources, at most 128 characters.")
        );
        assert_eq!(
            problem(json!({"tagValue": "v".repeat(257)})).as_deref(),
            Some("Write the tag value that picks the resources, at most 256 characters.")
        );
        assert!(problem(json!({"tagValue": 5})).is_some());
        assert_eq!(
            schedule_problem(&values(json!({"stopTime": "19:00"}))),
            None
        );
    }

    #[test]
    fn a_value_left_out_is_the_default_and_one_not_text_is_left_to_the_check() {
        assert_eq!(text_or(None, "UTC"), json!("UTC"));
        assert_eq!(text_or(Some(&json!("")), "UTC"), json!("UTC"));
        assert_eq!(
            text_or(Some(&json!(" Asia/Tokyo ")), "UTC"),
            json!("Asia/Tokyo")
        );
        assert_eq!(text_or(Some(&json!(7)), "UTC"), json!(7));
    }
}
