//! `OnCallRuleHooks` for `IncidentOnCallRule`, `AlertOnCallRule`,
//! `IncidentEpisodeOnCallRule`, and `AlertEpisodeOnCallRule` (`A5-T2-05`):
//! - `OnCallRuleWhenToPageCheck` on real columns (`whenToPage`, `workingHours`,
//!   `workingHoursTimezone`, `aiHoldTimeInMinutes`) across all 4 tables, forbidding
//!   `"After OneUptime AI"` on episode rules (`allows_oneuptime_ai = false`).
//! - `RuleCriteriaOwnerIds.check` on `AlertOnCallRule` (`alertOwners` filter field).
//! - `AiFirstResponderRules.handOffForRules` on `AlertOnCallRule` and `IncidentOnCallRule`
//!   when disabled, switched off `"After OneUptime AI"`, or deleted.

use super::project_id_of;
use crate::deps::AiFirstResponderHandoffRelay;
use async_trait::async_trait;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, TimeZone, Timelike, Utc, Weekday};
use ou_db_pg::metadata::find_table;
use ou_db_pg::on_call_run_feed::{OnCallRunFeedNews, OnCallRunFeedRelay};
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgRow, UpdateBy,
};
use ou_tz::Tz;
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

const WHEN_TO_PAGE_RIGHT_AWAY: &str = "Right Away";
const WHEN_TO_PAGE_WORKING_HOURS: &str = "Working Hours";
const WHEN_TO_PAGE_AFTER_AI: &str = "After OneUptime AI";
const VALID_WHEN_TO_PAGE: &[&str] = &[
    WHEN_TO_PAGE_RIGHT_AWAY,
    WHEN_TO_PAGE_WORKING_HOURS,
    WHEN_TO_PAGE_AFTER_AI,
];

const AI_HOLD_TIME_MIN_MINUTES: i64 = 1;
const AI_HOLD_TIME_MAX_MINUTES: i64 = 30;
const AI_HOLD_HANDED_OFF: &str = "Handed off";
const AI_HOLD_RULE_CHANGED_REASON: &str =
    "The on-call rule no longer lets OneUptime AI respond first.";

const ONEUPTIME_AI_NOT_FOR_EPISODES_MESSAGE: &str = "After OneUptime AI is for alert and incident on-call rules: OneUptime AI investigates alerts and incidents, not episodes.";
const WORKING_HOURS_NOT_SET_MESSAGE: &str = "Set the working hours to page in.";
const WORKING_HOURS_TIMEZONE_NOT_SET_MESSAGE: &str =
    "Choose the time zone the working hours are in.";
const WORKING_HOURS_DAILY_WINDOW_EMPTY_MESSAGE: &str =
    "Working hours must end at a different time than they start.";
const WORKING_HOURS_NO_WEEKLY_WINDOWS_MESSAGE: &str = "Add at least one window of working hours.";
const WORKING_HOURS_WEEKLY_WINDOW_EMPTY_MESSAGE: &str =
    "Each window of working hours must end at a different time than it starts.";
const WORKING_HOURS_IN_DIFFERENT_ZONES_MESSAGE: &str = "This update writes working hours to on-call rules in different time zones, where a day a window leaves out reads otherwise. Name each window's startDay and endDay.";
const WORKING_HOURS_ZONE_CHANGE_DIFFERS_MESSAGE: &str = "This update gives on-call rules with different working hours a new time zone, which keeps each rule's hours on its clock. Change each rule's time zone on its own, or send workingHours with it.";

#[derive(Debug, Clone, Copy)]
pub(super) struct OnCallRuleKind {
    pub(super) allows_oneuptime_ai: bool,
    pub(super) checks_alert_owners: bool,
    pub(super) policy_join: Option<(&'static str, &'static str)>,
}

impl OnCallRuleKind {
    pub(super) const INCIDENT: Self = Self {
        allows_oneuptime_ai: true,
        checks_alert_owners: false,
        policy_join: Some((
            "IncidentOnCallRuleOnCallDutyPolicy",
            "incidentOnCallRuleId",
        )),
    };

    pub(super) const ALERT: Self = Self {
        allows_oneuptime_ai: true,
        checks_alert_owners: true,
        policy_join: Some(("AlertOnCallRuleOnCallDutyPolicy", "alertOnCallRuleId")),
    };

    pub(super) const INCIDENT_EPISODE: Self = Self {
        allows_oneuptime_ai: false,
        checks_alert_owners: false,
        policy_join: None,
    };

    pub(super) const ALERT_EPISODE: Self = Self {
        allows_oneuptime_ai: false,
        checks_alert_owners: false,
        policy_join: None,
    };
}

#[derive(Debug, Clone)]
pub(super) struct OnCallRuleHooks {
    pub(super) kind: OnCallRuleKind,
    pub(super) postgres: Option<PgPool>,
    pub(super) handoff_relay: AiFirstResponderHandoffRelay,
    pub(super) run_feed_relay: OnCallRunFeedRelay,
}

#[derive(Debug, Clone)]
struct DeletedRulePolicySnapshot {
    rule_id: Uuid,
    project_id: Uuid,
    policy_ids: Vec<Uuid>,
}

struct DeletedRulesCarry(Vec<DeletedRulePolicySnapshot>);

fn parse_known_tz(raw: Option<&str>) -> Option<Tz> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    trimmed.parse::<Tz>().ok()
}

fn parse_timestamp(val: Option<&Value>) -> Option<DateTime<Utc>> {
    let raw = match val? {
        Value::String(s) => s.as_str(),
        Value::Object(map) => map.get("value").and_then(Value::as_str)?,
        _ => return None,
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(trimmed)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn parse_day_of_week(val: &str) -> Option<Weekday> {
    match val.trim() {
        "Sunday" => Some(Weekday::Sun),
        "Monday" => Some(Weekday::Mon),
        "Tuesday" => Some(Weekday::Tue),
        "Wednesday" => Some(Weekday::Wed),
        "Thursday" => Some(Weekday::Thu),
        "Friday" => Some(Weekday::Fri),
        "Saturday" => Some(Weekday::Sat),
        _ => None,
    }
}

fn weekday_name(wd: Weekday) -> &'static str {
    match wd {
        Weekday::Sun => "Sunday",
        Weekday::Mon => "Monday",
        Weekday::Tue => "Tuesday",
        Weekday::Wed => "Wednesday",
        Weekday::Thu => "Thursday",
        Weekday::Fri => "Friday",
        Weekday::Sat => "Saturday",
    }
}

fn read_restriction_inner(val: &Value) -> Option<&Map<String, Value>> {
    let outer = val.as_object()?;
    if let Some(inner) = outer.get("value").and_then(Value::as_object) {
        return Some(inner);
    }
    if outer.contains_key("restrictionType") || outer.contains_key("restictionType") {
        return Some(outer);
    }
    None
}

fn read_restriction_type(inner: &Map<String, Value>) -> Option<&str> {
    inner
        .get("restrictionType")
        .or_else(|| inner.get("restictionType"))
        .and_then(Value::as_str)
}

fn check_ai_hold_time(data: &PgRow) -> Result<(), DbError> {
    let Some(val) = data.get("aiHoldTimeInMinutes") else {
        return Ok(());
    };
    if val.is_null() {
        return Ok(());
    }
    if let Some(s) = val.as_str() {
        if s.trim().is_empty() {
            return Ok(());
        }
    }
    let parsed: Option<i64> = match val {
        Value::Number(n) => n.as_i64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && f.fract() == 0.0)
                .map(|f| f as i64)
        }),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    };
    match parsed {
        Some(m) if (AI_HOLD_TIME_MIN_MINUTES..=AI_HOLD_TIME_MAX_MINUTES).contains(&m) => Ok(()),
        _ => Err(DbError::BadData(format!(
            "OneUptime AI Hold Time In Minutes is a whole number from {AI_HOLD_TIME_MIN_MINUTES} to {AI_HOLD_TIME_MAX_MINUTES}."
        ))),
    }
}

fn check_working_hours_problem(hours: Option<&Value>, timezone: Option<&str>) -> Option<String> {
    let Some(hours_val) = hours.filter(|v| !v.is_null()) else {
        return Some(WORKING_HOURS_NOT_SET_MESSAGE.to_string());
    };
    let Some(inner) = read_restriction_inner(hours_val) else {
        return Some(WORKING_HOURS_NOT_SET_MESSAGE.to_string());
    };
    let Some(rtype) = read_restriction_type(inner) else {
        return Some(WORKING_HOURS_NOT_SET_MESSAGE.to_string());
    };
    if rtype == "None" {
        return Some(WORKING_HOURS_NOT_SET_MESSAGE.to_string());
    }
    let Some(tz) = parse_known_tz(timezone) else {
        return Some(WORKING_HOURS_TIMEZONE_NOT_SET_MESSAGE.to_string());
    };
    match rtype {
        "Daily" => {
            let Some(day) = inner.get("dayRestrictionTimes").and_then(Value::as_object) else {
                return Some(WORKING_HOURS_NOT_SET_MESSAGE.to_string());
            };
            let (Some(start), Some(end)) = (
                parse_timestamp(day.get("startTime")),
                parse_timestamp(day.get("endTime")),
            ) else {
                return Some(WORKING_HOURS_NOT_SET_MESSAGE.to_string());
            };
            let s_local = start.with_timezone(&tz);
            let e_local = end.with_timezone(&tz);
            let s_min = s_local.hour() * 60 + s_local.minute();
            let e_min = e_local.hour() * 60 + e_local.minute();
            if s_min == e_min {
                return Some(WORKING_HOURS_DAILY_WINDOW_EMPTY_MESSAGE.to_string());
            }
            None
        }
        "Weekly" => {
            let Some(windows) = inner
                .get("weeklyRestrictionTimes")
                .and_then(Value::as_array)
            else {
                return Some(WORKING_HOURS_NO_WEEKLY_WINDOWS_MESSAGE.to_string());
            };
            if windows.is_empty() {
                return Some(WORKING_HOURS_NO_WEEKLY_WINDOWS_MESSAGE.to_string());
            }
            for win in windows {
                let Some(obj) = win.as_object() else {
                    return Some(WORKING_HOURS_WEEKLY_WINDOW_EMPTY_MESSAGE.to_string());
                };
                let (Some(start), Some(end)) = (
                    parse_timestamp(obj.get("startTime")),
                    parse_timestamp(obj.get("endTime")),
                ) else {
                    return Some(WORKING_HOURS_WEEKLY_WINDOW_EMPTY_MESSAGE.to_string());
                };
                let s_local = start.with_timezone(&tz);
                let e_local = end.with_timezone(&tz);
                let s_wd = obj
                    .get("startDay")
                    .and_then(Value::as_str)
                    .and_then(parse_day_of_week)
                    .unwrap_or_else(|| s_local.weekday());
                let e_wd = obj
                    .get("endDay")
                    .and_then(Value::as_str)
                    .and_then(parse_day_of_week)
                    .unwrap_or_else(|| e_local.weekday());
                let s_min = s_wd.num_days_from_monday() * 1440
                    + s_local.hour() * 60
                    + s_local.minute();
                let e_min = e_wd.num_days_from_monday() * 1440
                    + e_local.hour() * 60
                    + e_local.minute();
                if s_min == e_min {
                    return Some(WORKING_HOURS_WEEKLY_WINDOW_EMPTY_MESSAGE.to_string());
                }
            }
            None
        }
        _ => Some(WORKING_HOURS_NOT_SET_MESSAGE.to_string()),
    }
}

fn check_when_to_page_values(
    when_to_page: Option<&str>,
    working_hours: Option<&Value>,
    working_hours_tz: Option<&str>,
    allows_oneuptime_ai: bool,
) -> Result<(), DbError> {
    let effective = when_to_page
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(WHEN_TO_PAGE_RIGHT_AWAY);
    if !VALID_WHEN_TO_PAGE.contains(&effective) {
        return Err(DbError::BadData(format!(
            "When to Page is {}.",
            VALID_WHEN_TO_PAGE
                .iter()
                .map(|v| format!("\"{v}\""))
                .collect::<Vec<_>>()
                .join(" or ")
        )));
    }
    if effective == WHEN_TO_PAGE_AFTER_AI && !allows_oneuptime_ai {
        return Err(DbError::BadData(
            ONEUPTIME_AI_NOT_FOR_EPISODES_MESSAGE.to_string(),
        ));
    }
    if effective == WHEN_TO_PAGE_WORKING_HOURS {
        if let Some(problem) = check_working_hours_problem(working_hours, working_hours_tz) {
            return Err(DbError::BadData(problem));
        }
    }
    Ok(())
}

fn same_stored_window(a: &Map<String, Value>, b: &Map<String, Value>) -> bool {
    let a_sd = a.get("startDay").and_then(Value::as_str);
    let b_sd = b.get("startDay").and_then(Value::as_str);
    let a_ed = a.get("endDay").and_then(Value::as_str);
    let b_ed = b.get("endDay").and_then(Value::as_str);
    let a_st = parse_timestamp(a.get("startTime"));
    let b_st = parse_timestamp(b.get("startTime"));
    let a_et = parse_timestamp(a.get("endTime"));
    let b_et = parse_timestamp(b.get("endTime"));
    a_sd == b_sd && a_ed == b_ed && a_st == b_st && a_et == b_et
}

fn read_stored_weekly_windows(hours: Option<&Value>) -> Vec<Map<String, Value>> {
    hours
        .and_then(read_restriction_inner)
        .and_then(|inner| inner.get("weeklyRestrictionTimes"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_object().cloned())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

/// Validates weekly window days against `timezone`, filling omitted `startDay`/`endDay`
/// from the timestamp's weekday in `timezone` (`WeeklyWindowDays.holdWrittenValueToTheirDays`).
fn hold_hours_to_their_days(
    hours: &Value,
    timezone: Option<&str>,
    held_before: &[Map<String, Value>],
) -> Result<Value, DbError> {
    let Some(tz) = parse_known_tz(timezone) else {
        return Ok(hours.clone());
    };
    let tz_name = timezone.map(str::trim).unwrap_or("UTC");
    let mut cloned = hours.clone();
    let Some(outer) = cloned.as_object_mut() else {
        return Ok(cloned);
    };
    let inner_opt = if outer.get("value").is_some_and(Value::is_object) {
        outer.get_mut("value").and_then(Value::as_object_mut)
    } else if outer.contains_key("restrictionType") || outer.contains_key("restictionType") {
        Some(outer)
    } else {
        None
    };
    let Some(inner) = inner_opt else {
        return Ok(cloned);
    };
    let Some(windows) = inner
        .get_mut("weeklyRestrictionTimes")
        .and_then(Value::as_array_mut)
    else {
        return Ok(cloned);
    };

    for (idx, win) in windows.iter_mut().enumerate() {
        let Some(obj) = win.as_object_mut() else {
            continue;
        };
        if held_before.iter().any(|prev| same_stored_window(prev, obj)) {
            continue;
        }
        let n = idx + 1;
        for (day_key, time_key) in [("startDay", "startTime"), ("endDay", "endTime")] {
            let Some(dt) = parse_timestamp(obj.get(time_key)) else {
                continue;
            };
            let actual_wd = dt.with_timezone(&tz).weekday();
            if let Some(day_str) = obj
                .get(day_key)
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                let Some(named_wd) = parse_day_of_week(day_str) else {
                    return Err(DbError::BadData(format!(
                        "A window of working hours is on the days it names: workingHours window {n} has invalid {day_key} \"{day_str}\"."
                    )));
                };
                if actual_wd != named_wd {
                    return Err(DbError::BadData(format!(
                        "A window of working hours is on the days it names: workingHours window {n} names {day_key} {} but {time_key} falls on {} in the rule's time zone ({tz_name}).",
                        weekday_name(named_wd),
                        weekday_name(actual_wd)
                    )));
                }
            } else {
                obj.insert(
                    day_key.to_string(),
                    Value::String(weekday_name(actual_wd).to_string()),
                );
            }
        }
    }
    Ok(cloned)
}

fn move_dt_to_timezone(dt: DateTime<Utc>, from_tz: Tz, to_tz: Tz) -> DateTime<Utc> {
    let local = dt.with_timezone(&from_tz).naive_local();
    match to_tz.from_local_datetime(&local) {
        chrono::LocalResult::Single(mapped) => mapped.with_timezone(&Utc),
        chrono::LocalResult::Ambiguous(first, _) => first.with_timezone(&Utc),
        chrono::LocalResult::None => {
            // Spring-forward gap: advance by 1 hour on wall clock as moment-timezone does.
            let shifted = local + ChronoDuration::hours(1);
            to_tz
                .from_local_datetime(&shifted)
                .earliest()
                .map(|m| m.with_timezone(&Utc))
                .unwrap_or(dt)
        }
    }
}

fn move_working_hours_to_timezone(
    hours: &Value,
    from_tz_str: &str,
    to_tz_str: &str,
) -> Option<Value> {
    let from_tz = parse_known_tz(Some(from_tz_str))?;
    let to_tz = parse_known_tz(Some(to_tz_str))?;
    let mut cloned = hours.clone();
    let outer = cloned.as_object_mut()?;
    let inner = if outer.get("value").is_some_and(Value::is_object) {
        outer.get_mut("value").and_then(Value::as_object_mut)?
    } else {
        outer
    };
    if let Some(day) = inner
        .get_mut("dayRestrictionTimes")
        .and_then(Value::as_object_mut)
    {
        for key in ["startTime", "endTime"] {
            if let Some(dt) = parse_timestamp(day.get(key)) {
                let moved = move_dt_to_timezone(dt, from_tz, to_tz);
                day.insert(key.to_string(), Value::String(moved.to_rfc3339()));
            }
        }
    }
    if let Some(windows) = inner
        .get_mut("weeklyRestrictionTimes")
        .and_then(Value::as_array_mut)
    {
        for win in windows.iter_mut() {
            if let Some(obj) = win.as_object_mut() {
                for key in ["startTime", "endTime"] {
                    if let Some(dt) = parse_timestamp(obj.get(key)) {
                        let moved = move_dt_to_timezone(dt, from_tz, to_tz);
                        obj.insert(key.to_string(), Value::String(moved.to_rfc3339()));
                    }
                }
            }
        }
    }
    Some(cloned)
}

fn collect_alert_owner_ids_named(criteria: Option<&Value>) -> HashSet<String> {
    let mut out = HashSet::new();
    let Some(filters) = criteria
        .and_then(Value::as_object)
        .and_then(|o| o.get("filters"))
        .and_then(Value::as_array)
    else {
        return out;
    };
    for filter in filters {
        let Some(obj) = filter.as_object() else {
            continue;
        };
        if obj.get("field").and_then(Value::as_str) != Some("alertOwners") {
            continue;
        }
        match obj.get("value") {
            Some(Value::Array(arr)) => {
                for v in arr {
                    if let Some(s) = v.as_str() {
                        let trimmed = s.trim().to_ascii_lowercase();
                        if !trimmed.is_empty() {
                            out.insert(trimmed);
                        }
                    }
                }
            }
            Some(Value::String(s)) => {
                let trimmed = s.trim().to_ascii_lowercase();
                if !trimmed.is_empty() {
                    out.insert(trimmed);
                }
            }
            _ => {}
        }
    }
    out
}

fn names_alert_owners(criteria: Option<&Value>) -> bool {
    criteria
        .and_then(Value::as_object)
        .and_then(|o| o.get("filters"))
        .and_then(Value::as_array)
        .is_some_and(|filters| {
            filters.iter().any(|f| {
                f.as_object()
                    .and_then(|o| o.get("field"))
                    .and_then(Value::as_str)
                    == Some("alertOwners")
            })
        })
}

async fn check_alert_owner_criteria(
    ctx: &HookContext<'_>,
    project_id: &str,
    criteria: &mut Value,
    kept_ids: &HashSet<String>,
) -> Result<(), DbError> {
    let Some(filters) = criteria
        .as_object_mut()
        .and_then(|o| o.get_mut("filters"))
        .and_then(Value::as_array_mut)
    else {
        return Ok(());
    };
    let mut to_find: Vec<String> = Vec::new();
    for filter in filters.iter_mut() {
        let Some(obj) = filter.as_object_mut() else {
            continue;
        };
        if obj.get("field").and_then(Value::as_str) != Some("alertOwners") {
            continue;
        }
        if let Some(Value::Array(arr)) = obj.get_mut("value") {
            let mut normalized = Vec::with_capacity(arr.len());
            for item in arr.iter() {
                if let Some(s) = item.as_str() {
                    let id = s.trim().to_ascii_lowercase();
                    if !kept_ids.contains(&id) && Uuid::parse_str(&id).is_ok() {
                        to_find.push(id.clone());
                    }
                    normalized.push(Value::String(id));
                }
            }
            *arr = normalized;
        }
    }
    if to_find.is_empty() {
        return Ok(());
    }

    let mut found: HashSet<String> = HashSet::new();
    let root = InteractionProps::root_no_hooks();
    if let Some(team_table) = find_table("Team") {
        let mut tq = Map::new();
        tq.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        tq.insert(
            "_id".to_string(),
            serde_json::json!({ "_type": "Includes", "value": to_find }),
        );
        let tsel = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        let teams = ctx
            .service
            .find_by(
                team_table,
                tq,
                Some(&tsel),
                None,
                0,
                u32::try_from(to_find.len()).unwrap_or(u32::MAX),
                &root,
                false,
            )
            .await?;
        for row in teams.rows {
            if let Some(id) = row.get("_id").and_then(relation_id::read) {
                found.insert(id.to_ascii_lowercase());
            }
        }
    }
    let remaining: Vec<String> = to_find
        .iter()
        .filter(|id| !found.contains(*id))
        .cloned()
        .collect();
    if !remaining.is_empty() {
        if let Some(tm_table) = find_table("TeamMember") {
            let mut mq = Map::new();
            mq.insert(
                "projectId".to_string(),
                Value::String(project_id.to_string()),
            );
            mq.insert(
                "userId".to_string(),
                serde_json::json!({ "_type": "Includes", "value": remaining }),
            );
            mq.insert("hasAcceptedInvitation".to_string(), Value::Bool(true));
            let msel = Map::from_iter([("userId".to_string(), Value::Bool(true))]);
            let members = ctx
                .service
                .find_by(
                    tm_table,
                    mq,
                    Some(&msel),
                    None,
                    0,
                    u32::try_from(remaining.len()).unwrap_or(u32::MAX),
                    &root,
                    false,
                )
                .await?;
            for row in members.rows {
                if let Some(uid) = row.get("userId").and_then(relation_id::read) {
                    found.insert(uid.to_ascii_lowercase());
                }
            }
        }
    }
    for id in &to_find {
        if !found.contains(id) {
            return Err(DbError::BadData(format!(
                "An owner condition names a person or team that is not in this project: {id}. Pick people and teams of the project."
            )));
        }
    }
    Ok(())
}

fn is_stopping_ai_holds(data: &PgRow) -> bool {
    if data.get("isEnabled") == Some(&Value::Bool(false)) {
        return true;
    }
    if let Some(wtp) = data.get("whenToPage") {
        if wtp.as_str().map(str::trim) != Some(WHEN_TO_PAGE_AFTER_AI) {
            return true;
        }
    }
    false
}

async fn load_rule_policies(
    pool: &PgPool,
    rule_table: &str,
    join_table: &str,
    rule_fk_col: &str,
    rule_ids: &[Uuid],
) -> Vec<DeletedRulePolicySnapshot> {
    if rule_ids.is_empty() {
        return Vec::new();
    }
    let proj_sql = format!(
        r#"SELECT "_id", "projectId" FROM "{rule_table}"
           WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#
    );
    let rule_projects: Vec<(Uuid, Uuid)> =
        sqlx::query_as(sqlx::AssertSqlSafe(proj_sql.as_str()))
            .bind(rule_ids)
            .fetch_all(pool)
            .await
            .unwrap_or_default();

    let join_sql = format!(
        r#"SELECT "{rule_fk_col}", "onCallDutyPolicyId" FROM "{join_table}"
           WHERE "{rule_fk_col}" = ANY($1::uuid[])"#
    );
    let pairs: Vec<(Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(join_sql.as_str()))
        .bind(rule_ids)
        .fetch_all(pool)
        .await
        .unwrap_or_default();

    let mut policies_by_rule: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (rid, pid) in pairs {
        policies_by_rule.entry(rid).or_default().push(pid);
    }

    rule_projects
        .into_iter()
        .map(|(rule_id, project_id)| DeletedRulePolicySnapshot {
            rule_id,
            project_id,
            policy_ids: policies_by_rule.remove(&rule_id).unwrap_or_default(),
        })
        .collect()
}

impl OnCallRuleHooks {
    async fn hand_off_for_snapshots(
        &self,
        pool: Option<&PgPool>,
        snapshots: &[DeletedRulePolicySnapshot],
    ) {
        let mut by_project: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
        for snap in snapshots {
            let entry = by_project.entry(snap.project_id).or_default();
            for &pid in &snap.policy_ids {
                entry.insert(pid);
            }
        }
        for (project_id, policy_set) in by_project {
            if policy_set.is_empty() {
                continue;
            }
            let policy_ids: Vec<Uuid> = policy_set.into_iter().collect();
            if let Some(relay) = self.handoff_relay.get() {
                relay
                    .hand_off_for_policies(project_id, &policy_ids, AI_HOLD_RULE_CHANGED_REASON)
                    .await;
                continue;
            }
            let Some(pool) = pool else {
                continue;
            };
            let now = Utc::now();
            match sqlx::query_scalar::<_, Uuid>(
                r#"UPDATE "OnCallDutyPolicyExecutionLog"
                   SET "status" = 'Scheduled',
                       "pagingStartsAt" = $3,
                       "aiHoldOutcome" = $4,
                       "pagingStartedEarlyReason" = $5,
                       "statusMessage" = $5,
                       "version" = "version" + 1,
                       "updatedAt" = $3
                   WHERE "projectId" = $1
                     AND "onCallDutyPolicyId" = ANY($2::uuid[])
                     AND "status" = 'Waiting'
                     AND "aiHoldOutcome" = 'Holding'
                     AND "deletedAt" IS NULL
                   RETURNING "_id""#,
            )
            .bind(project_id)
            .bind(&policy_ids)
            .bind(now)
            .bind(AI_HOLD_HANDED_OFF)
            .bind(AI_HOLD_RULE_CHANGED_REASON)
            .fetch_all(pool)
            .await
            {
                Ok(released_ids) => {
                    for run_id in released_ids {
                        self.run_feed_relay
                            .tell_run(run_id, OnCallRunFeedNews::StartedFromWaiting)
                            .await;
                    }
                }
                Err(err) => {
                    tracing::error!(
                        project_id = %project_id,
                        error = %err,
                        "OnCallRuleHooks: failed handing off AI first-responder holds"
                    );
                }
            }
        }
    }
}

#[async_trait]
impl ModelHooks for OnCallRuleHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        check_ai_hold_time(&create_by.data)?;
        let when_to_page = create_by
            .data
            .get("whenToPage")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let working_hours_tz = create_by
            .data
            .get("workingHoursTimezone")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        check_when_to_page_values(
            when_to_page.as_deref(),
            create_by.data.get("workingHours"),
            working_hours_tz.as_deref(),
            self.kind.allows_oneuptime_ai,
        )?;
        if let Some(hours) = create_by
            .data
            .get("workingHours")
            .filter(|v| !v.is_null())
            .cloned()
        {
            let held = hold_hours_to_their_days(&hours, working_hours_tz.as_deref(), &[])?;
            create_by.data.insert("workingHours".to_string(), held);
        }

        if self.kind.checks_alert_owners && !create_by.props.is_root {
            if let Some(project_id) = project_id_of(&create_by.data, &create_by.props) {
                if let Some(mut criteria) = create_by.data.get("criteria").cloned() {
                    if names_alert_owners(Some(&criteria)) {
                        check_alert_owner_criteria(
                            &ctx,
                            &project_id,
                            &mut criteria,
                            &HashSet::new(),
                        )
                        .await?;
                        create_by.data.insert("criteria".to_string(), criteria);
                    }
                }
            }
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        check_ai_hold_time(&update_by.data)?;

        let writes_when = update_by.data.contains_key("whenToPage");
        let writes_hours_key = update_by.data.contains_key("workingHours");
        let writes_tz = update_by.data.contains_key("workingHoursTimezone");
        let writes_any_when_col = writes_when || writes_hours_key || writes_tz;
        let writes_hours_val = update_by
            .data
            .get("workingHours")
            .is_some_and(|v| !v.is_null());
        let written_tz = update_by
            .data
            .get("workingHoursTimezone")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let written_when = update_by
            .data
            .get("whenToPage")
            .and_then(Value::as_str)
            .map(ToString::to_string);

        let is_zone_written_alone =
            !writes_hours_key && writes_tz && parse_known_tz(written_tz.as_deref()).is_some();

        let checks_owners = self.kind.checks_alert_owners
            && !update_by.props.is_root
            && names_alert_owners(update_by.data.get("criteria"));

        if writes_any_when_col || checks_owners {
            let mut sel = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("projectId".to_string(), Value::Bool(true)),
                ("whenToPage".to_string(), Value::Bool(true)),
                ("workingHours".to_string(), Value::Bool(true)),
                ("workingHoursTimezone".to_string(), Value::Bool(true)),
            ]);
            if checks_owners {
                sel.insert("criteria".to_string(), Value::Bool(true));
            }
            let stored_rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &sel)
                .await?;

            if is_zone_written_alone {
                if let Some(ref target_tz) = written_tz {
                    let moved: Vec<Option<Value>> = stored_rows
                        .iter()
                        .map(|row| {
                            let stored_tz =
                                row.get("workingHoursTimezone").and_then(Value::as_str)?;
                            if parse_known_tz(Some(stored_tz)).is_none()
                                || stored_tz.trim() == target_tz.trim()
                            {
                                return None;
                            }
                            let stored_hours =
                                row.get("workingHours").filter(|v| !v.is_null())?;
                            move_working_hours_to_timezone(stored_hours, stored_tz, target_tz)
                        })
                        .collect();
                    if moved.iter().any(Option::is_some) {
                        let first_json = serde_json::to_string(&moved[0]).unwrap_or_default();
                        if moved
                            .iter()
                            .any(|m| serde_json::to_string(m).unwrap_or_default() != first_json)
                        {
                            return Err(DbError::BadData(
                                WORKING_HOURS_ZONE_CHANGE_DIFFERS_MESSAGE.to_string(),
                            ));
                        }
                        if let Some(ref m0) = moved[0] {
                            update_by
                                .data
                                .insert("workingHours".to_string(), m0.clone());
                        }
                    }
                }
            }

            if writes_any_when_col {
                if stored_rows.is_empty() {
                    check_when_to_page_values(
                        written_when.as_deref(),
                        update_by.data.get("workingHours"),
                        written_tz.as_deref(),
                        self.kind.allows_oneuptime_ai,
                    )?;
                } else {
                    for row in &stored_rows {
                        let eff_when = if writes_when {
                            written_when.as_deref()
                        } else {
                            row.get("whenToPage").and_then(Value::as_str)
                        };
                        let eff_hours = if update_by.data.contains_key("workingHours") {
                            update_by.data.get("workingHours")
                        } else {
                            row.get("workingHours")
                        };
                        let eff_tz = if writes_tz {
                            written_tz.as_deref()
                        } else {
                            row.get("workingHoursTimezone").and_then(Value::as_str)
                        };
                        check_when_to_page_values(
                            eff_when,
                            eff_hours,
                            eff_tz,
                            self.kind.allows_oneuptime_ai,
                        )?;
                    }
                }

                if writes_hours_val {
                    if let Some(hours_val) = update_by.data.get("workingHours").cloned() {
                        if stored_rows.is_empty() {
                            let held =
                                hold_hours_to_their_days(&hours_val, written_tz.as_deref(), &[])?;
                            update_by.data.insert("workingHours".to_string(), held);
                        } else {
                            let mut first_held: Option<Value> = None;
                            for row in &stored_rows {
                                let eff_tz = if writes_tz {
                                    written_tz.as_deref()
                                } else {
                                    row.get("workingHoursTimezone").and_then(Value::as_str)
                                };
                                let stored_tz =
                                    row.get("workingHoursTimezone").and_then(Value::as_str);
                                let held_before = if stored_tz == eff_tz {
                                    read_stored_weekly_windows(row.get("workingHours"))
                                } else {
                                    Vec::new()
                                };
                                let held =
                                    hold_hours_to_their_days(&hours_val, eff_tz, &held_before)?;
                                if let Some(ref prev) = first_held {
                                    if serde_json::to_string(prev).ok()
                                        != serde_json::to_string(&held).ok()
                                    {
                                        return Err(DbError::BadData(
                                            WORKING_HOURS_IN_DIFFERENT_ZONES_MESSAGE.to_string(),
                                        ));
                                    }
                                } else {
                                    first_held = Some(held);
                                }
                            }
                            if let Some(held) = first_held {
                                update_by.data.insert("workingHours".to_string(), held);
                            }
                        }
                    }
                }
            }

            if checks_owners {
                if let Some(mut criteria) = update_by.data.get("criteria").cloned() {
                    for row in &stored_rows {
                        let Some(pid) = row.get("projectId").and_then(relation_id::read) else {
                            continue;
                        };
                        let kept = collect_alert_owner_ids_named(row.get("criteria"));
                        check_alert_owner_criteria(&ctx, &pid, &mut criteria, &kept).await?;
                    }
                    update_by.data.insert("criteria".to_string(), criteria);
                }
            }
        }

        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some((join_table, rule_fk_col)) = self.kind.policy_join else {
            return Ok(());
        };
        if updated_ids.is_empty() || !is_stopping_ai_holds(&on_update.update_by.data) {
            return Ok(());
        }
        let pool = self.postgres.as_ref().or_else(|| ctx.service.primary_pool());
        if let Some(pool) = pool {
            let snapshots = load_rule_policies(
                pool,
                ctx.table.table_name,
                join_table,
                rule_fk_col,
                updated_ids,
            )
            .await;
            self.hand_off_for_snapshots(Some(pool), &snapshots).await;
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let Some((join_table, rule_fk_col)) = self.kind.policy_join else {
            return Ok(OnDelete::new(delete_by));
        };
        let sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &sel)
            .await?;
        let rule_ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|r| {
                r.get("_id")
                    .and_then(relation_id::read)
                    .and_then(|s| Uuid::parse_str(s.trim()).ok())
            })
            .collect();
        let pool = self.postgres.as_ref().or_else(|| ctx.service.primary_pool());
        let snapshots = match pool {
            Some(pool) => {
                load_rule_policies(pool, ctx.table.table_name, join_table, rule_fk_col, &rule_ids)
                    .await
            }
            None => Vec::new(),
        };
        if snapshots.is_empty() {
            Ok(OnDelete::new(delete_by))
        } else {
            Ok(OnDelete::with_carry_forward(
                delete_by,
                CarryForward::new(DeletedRulesCarry(snapshots)),
            ))
        }
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(DeletedRulesCarry(snapshots)) = on_delete.carry_forward.take::<DeletedRulesCarry>()
        else {
            return Ok(());
        };
        if deleted_ids.is_empty() {
            return Ok(());
        }
        let deleted_set: HashSet<Uuid> = deleted_ids.iter().copied().collect();
        let removed: Vec<DeletedRulePolicySnapshot> = snapshots
            .into_iter()
            .filter(|s| deleted_set.contains(&s.rule_id))
            .collect();
        let pool = self.postgres.as_ref().or_else(|| ctx.service.primary_pool());
        self.hand_off_for_snapshots(pool, &removed).await;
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
