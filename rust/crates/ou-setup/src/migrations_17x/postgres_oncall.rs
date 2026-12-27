//! Rust ports of the 3 on-call PostgreSQL (plus optional ClickHouse audit-log)
//! data migrations introduced in OneUptime `17.x`:
//!
//! - `EndOnCallTimeLogsOfDeletedPolicies` (`#11023`)
//! - `RepairScheduleLayerRestrictionTypes` (`#11269`)
//! - `MoveWeeklyWindowsOntoTheirDays` (`#11455`)

use crate::error_text;
use crate::migrations_18x::clickhouse::{escape_ch_literal, table_exists};
use crate::migrations_18x::postgres_working_hours::{
    describe_windows, read_weekly_windows, StoredHoursRead, StoredWindowState,
};
use crate::migrations_18x::ClickHouseMigrationContext;
use chrono::{DateTime, Datelike, NaiveDateTime, Timelike, Utc};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use uuid::Uuid;

const PAGE_SIZE: i64 = 500;
const FIRST_ID: Uuid = Uuid::nil();

// ============================================================================
// 1. EndOnCallTimeLogsOfDeletedPolicies (#11023)
// ============================================================================

const READ_OPEN_LOGS_OF_DELETED_POLICIES_SQL: &str = r#"SELECT "log"."_id" AS "id", "log"."projectId" AS "projectId", "log"."onCallDutyPolicyId" AS "policyId", "log"."startsAt" AS "startsAt" FROM "OnCallDutyPolicyTimeLog" AS "log" WHERE "log"."_id" > $1::uuid AND "log"."endsAt" IS NULL AND "log"."deletedAt" IS NULL AND "log"."onCallDutyPolicyId" IS NOT NULL AND NOT EXISTS (SELECT 1 FROM "OnCallDutyPolicy" AS "policy" WHERE "policy"."_id" = "log"."onCallDutyPolicyId") ORDER BY "log"."_id" ASC LIMIT $2"#;

const READ_LAST_STINT_STARTS_SQL: &str = r#"SELECT "projectId" AS "projectId", "onCallDutyPolicyId" AS "policyId", MAX(LEAST("startsAt", "createdAt")) AS "lastStartedAt" FROM "OnCallDutyPolicyTimeLog" WHERE "onCallDutyPolicyId" = ANY($1::uuid[]) GROUP BY "projectId", "onCallDutyPolicyId""#;

const END_LOGS_SQL: &str = r#"UPDATE "OnCallDutyPolicyTimeLog" AS "log" SET "endsAt" = "ended"."endsAt", "updatedAt" = now(), "version" = "log"."version" + 1 FROM unnest($1::uuid[], $2::timestamptz[]) AS "ended"("id", "endsAt") WHERE "log"."_id" = "ended"."id" AND "log"."endsAt" IS NULL AND "log"."deletedAt" IS NULL AND NOT EXISTS (SELECT 1 FROM "OnCallDutyPolicy" AS "policy" WHERE "policy"."_id" = "log"."onCallDutyPolicyId") RETURNING "log"."_id" AS "id""#;

const ON_CALL_POLICY_AUDIT_RESOURCE_TYPES: &[&str] = &["On-Call Policy", "On-Call Duty Policy"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimeLogEnd {
    PolicyDeleted,
    LastStintStarted,
    OwnStart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PlacedEnd {
    pub end: TimeLogEnd,
    pub ends_at: DateTime<Utc>,
}

/// Pure port of `EndOnCallTimeLogsOfDeletedPolicies.placeEnd`.
pub(crate) fn place_end(
    starts_at: DateTime<Utc>,
    deletions: Option<&[DateTime<Utc>]>,
    last_stint_started_at: Option<DateTime<Utc>>,
) -> PlacedEnd {
    if let Some(deletions) = deletions.filter(|d| !d.is_empty()) {
        let mut sorted = deletions.to_vec();
        sorted.sort();
        let chosen = sorted
            .into_iter()
            .find(|t| *t >= starts_at)
            .unwrap_or(starts_at);
        return PlacedEnd {
            end: TimeLogEnd::PolicyDeleted,
            ends_at: chosen,
        };
    }

    if let Some(last) = last_stint_started_at {
        if last > starts_at {
            return PlacedEnd {
                end: TimeLogEnd::LastStintStarted,
                ends_at: last,
            };
        }
    }

    PlacedEnd {
        end: TimeLogEnd::OwnStart,
        ends_at: starts_at,
    }
}

async fn read_policy_deletions_from_audit_log(
    ctx: ClickHouseMigrationContext<'_>,
    policies: &[(Uuid, Uuid)],
) -> Result<HashMap<(Uuid, Uuid), Vec<DateTime<Utc>>>, String> {
    if policies.is_empty() {
        return Ok(HashMap::new());
    }
    let db = ctx.target.database();
    let project_ids: BTreeSet<String> = policies
        .iter()
        .map(|(p, _)| p.to_string().to_lowercase())
        .collect();
    let policy_ids: BTreeSet<String> = policies
        .iter()
        .map(|(_, pol)| pol.to_string().to_lowercase())
        .collect();

    let fmt_list = |items: &BTreeSet<String>| -> String {
        items
            .iter()
            .map(|s| format!("'{}'", escape_ch_literal(s)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let resource_types = ON_CALL_POLICY_AUDIT_RESOURCE_TYPES
        .iter()
        .map(|s| format!("'{}'", escape_ch_literal(s)))
        .collect::<Vec<_>>()
        .join(", ");

    let sql = format!(
        "SELECT projectId AS deletedPolicyProjectId, \
                lower(toString(resourceId)) AS deletedPolicyId, \
                groupArray(toUnixTimestamp(createdAt)) AS deletedAtSeconds \
         FROM {db}.AuditLogV2 \
         WHERE projectId IN ({}) \
           AND action = 'Delete' \
           AND resourceType IN ({resource_types}) \
           AND lower(toString(resourceId)) IN ({}) \
         GROUP BY deletedPolicyProjectId, deletedPolicyId \
         SETTINGS max_execution_time = 30",
        fmt_list(&project_ids),
        fmt_list(&policy_ids),
    );

    let rows = ctx
        .client
        .reading_from_primary()
        .query_json_rows::<Value>(&sql)
        .await
        .map_err(|err| err.to_string())?;

    let mut deletions: HashMap<(Uuid, Uuid), Vec<DateTime<Utc>>> = HashMap::new();
    for row in rows {
        let Some(proj_str) = row.get("deletedPolicyProjectId").and_then(Value::as_str) else {
            continue;
        };
        let Some(pol_str) = row.get("deletedPolicyId").and_then(Value::as_str) else {
            continue;
        };
        let (Ok(project_id), Ok(policy_id)) = (Uuid::parse_str(proj_str), Uuid::parse_str(pol_str))
        else {
            continue;
        };
        let Some(seconds) = row.get("deletedAtSeconds").and_then(Value::as_array) else {
            continue;
        };
        let mut times = Vec::new();
        for sec in seconds {
            let secs = sec
                .as_i64()
                .or_else(|| sec.as_u64().and_then(|v| i64::try_from(v).ok()))
                .or_else(|| sec.as_str().and_then(|s| s.parse::<i64>().ok()));
            if let Some(secs) = secs.filter(|&s| s > 0) {
                if let Some(dt) = DateTime::<Utc>::from_timestamp(secs, 0) {
                    times.push(dt);
                }
            }
        }
        if !times.is_empty() {
            let entry = deletions.entry((project_id, policy_id)).or_default();
            entry.extend(times);
            entry.sort();
        }
    }

    Ok(deletions)
}

/// `EndOnCallTimeLogsOfDeletedPolicies` (`#11023`).
pub(super) async fn end_on_call_time_logs_of_deleted_policies(
    pool: &PgPool,
    ch: Option<ClickHouseMigrationContext<'_>>,
) -> Result<(), String> {
    let mut audit_log_available = match ch {
        Some(ctx) => match table_exists(ctx, "AuditLogV2").await {
            Ok(exists) => exists,
            Err(err) => {
                tracing::warn!(
                    "EndOnCallTimeLogsOfDeletedPolicies: could not check AuditLogV2 in ClickHouse ({err}); ending logs from Postgres history instead."
                );
                false
            }
        },
        None => false,
    };

    let mut last_id = FIRST_ID;
    let mut total_read: usize = 0;
    let mut total_ended: usize = 0;
    let mut by_deleted: usize = 0;
    let mut by_last_stint: usize = 0;
    let mut by_own_start: usize = 0;

    loop {
        let rows = sqlx::query(READ_OPEN_LOGS_OF_DELETED_POLICIES_SQL)
            .bind(last_id)
            .bind(PAGE_SIZE)
            .fetch_all(pool)
            .await
            .map_err(error_text)?;

        if rows.is_empty() {
            break;
        }

        let page_len = rows.len();
        let mut logs: Vec<(Uuid, Uuid, Uuid, DateTime<Utc>)> = Vec::with_capacity(page_len);
        for row in &rows {
            let id: Uuid = row.try_get("id").map_err(error_text)?;
            let project_id: Uuid = row.try_get("projectId").map_err(error_text)?;
            let policy_id: Uuid = row.try_get("policyId").map_err(error_text)?;
            let starts_at: DateTime<Utc> = row.try_get("startsAt").map_err(error_text)?;
            last_id = id;
            logs.push((id, project_id, policy_id, starts_at));
        }

        total_read += logs.len();

        let mut unique_policies: Vec<(Uuid, Uuid)> = Vec::new();
        let mut seen_policies: HashSet<(Uuid, Uuid)> = HashSet::new();
        let mut unique_policy_ids: Vec<Uuid> = Vec::new();
        let mut seen_policy_ids: HashSet<Uuid> = HashSet::new();
        for &(_, project_id, policy_id, _) in &logs {
            if seen_policies.insert((project_id, policy_id)) {
                unique_policies.push((project_id, policy_id));
            }
            if seen_policy_ids.insert(policy_id) {
                unique_policy_ids.push(policy_id);
            }
        }

        let stint_rows = sqlx::query(READ_LAST_STINT_STARTS_SQL)
            .bind(&unique_policy_ids)
            .fetch_all(pool)
            .await
            .map_err(error_text)?;

        let mut last_stint_starts: HashMap<(Uuid, Uuid), DateTime<Utc>> = HashMap::new();
        for row in stint_rows {
            let project_id: Uuid = row.try_get("projectId").map_err(error_text)?;
            let policy_id: Uuid = row.try_get("policyId").map_err(error_text)?;
            let last_started_at: Option<DateTime<Utc>> =
                row.try_get("lastStartedAt").map_err(error_text)?;
            if let Some(ts) = last_started_at {
                last_stint_starts.insert((project_id, policy_id), ts);
            }
        }

        let deletions = if audit_log_available {
            if let Some(ctx) = ch {
                match read_policy_deletions_from_audit_log(ctx, &unique_policies).await {
                    Ok(map) => map,
                    Err(err) => {
                        audit_log_available = false;
                        tracing::warn!(
                            "EndOnCallTimeLogsOfDeletedPolicies: could not read AuditLogV2 ({err}); ending remaining logs from Postgres history instead."
                        );
                        HashMap::new()
                    }
                }
            } else {
                HashMap::new()
            }
        } else {
            HashMap::new()
        };

        let mut log_ids: Vec<Uuid> = Vec::with_capacity(logs.len());
        let mut ends_at_list: Vec<DateTime<Utc>> = Vec::with_capacity(logs.len());
        let mut placed_list: Vec<PlacedEnd> = Vec::with_capacity(logs.len());

        for &(id, project_id, policy_id, starts_at) in &logs {
            let key = (project_id, policy_id);
            let placed = place_end(
                starts_at,
                deletions.get(&key).map(Vec::as_slice),
                last_stint_starts.get(&key).copied(),
            );
            log_ids.push(id);
            ends_at_list.push(placed.ends_at);
            placed_list.push(placed);
        }

        let ended_ids: Vec<Uuid> = sqlx::query_scalar(END_LOGS_SQL)
            .bind(&log_ids)
            .bind(&ends_at_list)
            .fetch_all(pool)
            .await
            .map_err(error_text)?;
        let ended_set: HashSet<Uuid> = ended_ids.into_iter().collect();

        for (idx, &(id, _, _, _)) in logs.iter().enumerate() {
            if !ended_set.contains(&id) {
                continue;
            }
            total_ended += 1;
            match placed_list[idx].end {
                TimeLogEnd::PolicyDeleted => by_deleted += 1,
                TimeLogEnd::LastStintStarted => by_last_stint += 1,
                TimeLogEnd::OwnStart => by_own_start += 1,
            }
        }

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }

    tracing::info!(
        "EndOnCallTimeLogsOfDeletedPolicies: read {total_read} open log(s), ended {total_ended} ({by_deleted} by audit log deletion, {by_last_stint} by last stint start, {by_own_start} at own start)."
    );
    Ok(())
}

// ============================================================================
// 2. RepairScheduleLayerRestrictionTypes (#11269)
// ============================================================================

const READ_REPAIR_LAYERS_SQL: &str = r#"SELECT "_id" AS "id", "projectId" AS "projectId", "onCallDutyPolicyScheduleId" AS "scheduleId", "restrictionTimes" AS "restrictionTimes", "rotation" AS "rotation" FROM "OnCallDutyPolicyScheduleLayer" WHERE "_id" > $1::uuid AND "deletedAt" IS NULL ORDER BY "_id" ASC LIMIT $2"#;

const RESPELL_LAYER_SQL: &str = r#"UPDATE "OnCallDutyPolicyScheduleLayer" SET "restrictionTimes" = $2::jsonb, "rotation" = $3::jsonb WHERE "_id" = $1::uuid AND "deletedAt" IS NULL AND "restrictionTimes" = $4::jsonb AND "rotation" = $5::jsonb RETURNING "_id" AS "id""#;

const REPAIR_LAYER_SQL: &str = r#"UPDATE "OnCallDutyPolicyScheduleLayer" SET "restrictionTimes" = $2::jsonb, "rotation" = $3::jsonb, "updatedAt" = now(), "version" = "version" + 1 WHERE "_id" = $1::uuid AND "deletedAt" IS NULL AND "restrictionTimes" = $4::jsonb AND "rotation" = $5::jsonb RETURNING "_id" AS "id""#;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StoredRestrictionRead {
    pub stored: Value,
    pub type_before: Option<&'static str>,
    pub type_now: &'static str,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StoredRotationRead {
    pub stored: Value,
    pub interval_before: String,
    pub interval_now: &'static str,
}

fn parse_restriction_type(value: Option<&Value>) -> Option<&'static str> {
    match value?.as_str()? {
        "Daily" => Some("Daily"),
        "Weekly" => Some("Weekly"),
        "None" => Some("None"),
        _ => None,
    }
}

fn parse_moment(value: Option<&Value>) -> Option<DateTime<Utc>> {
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

fn utc_second_of_day(dt: DateTime<Utc>) -> u32 {
    dt.hour() * 3600 + dt.minute() * 60 + dt.second()
}

fn utc_second_of_week(dt: DateTime<Utc>) -> u32 {
    dt.weekday().num_days_from_sunday() * 86_400 + utc_second_of_day(dt)
}

fn is_usable_day_window(value: Option<&Value>) -> bool {
    let Some(obj) = value.and_then(Value::as_object) else {
        return false;
    };
    let (Some(start), Some(end)) = (
        parse_moment(obj.get("startTime")),
        parse_moment(obj.get("endTime")),
    ) else {
        return false;
    };
    utc_second_of_day(start) != utc_second_of_day(end)
}

fn is_usable_weekly_window(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    let (Some(start), Some(end)) = (
        parse_moment(obj.get("startTime")),
        parse_moment(obj.get("endTime")),
    ) else {
        return false;
    };
    utc_second_of_week(start) != utc_second_of_week(end)
}

fn infer_restriction_type(value: &Map<String, Value>) -> &'static str {
    if let Some(weekly) = value
        .get("weeklyRestrictionTimes")
        .and_then(Value::as_array)
    {
        if weekly.iter().any(is_usable_weekly_window) {
            return "Weekly";
        }
    }
    if is_usable_day_window(value.get("dayRestrictionTimes")) {
        return "Daily";
    }
    "None"
}

/// Pure port of `RepairScheduleLayerRestrictionTypes.readStoredRestriction`.
pub(crate) fn read_stored_restriction(raw: &Value) -> Option<StoredRestrictionRead> {
    let obj = raw.as_object()?;
    if obj.get("_type").and_then(Value::as_str) != Some("RestrictionTimes") {
        return None;
    }
    let val = obj.get("value")?.as_object()?;
    let type_before = parse_restriction_type(val.get("restictionType"));
    let type_now = parse_restriction_type(val.get("restrictionType"))
        .or(type_before)
        .unwrap_or_else(|| infer_restriction_type(val));

    let day_restriction_times = val
        .get("dayRestrictionTimes")
        .cloned()
        .unwrap_or(Value::Null);
    let weekly_restriction_times = val
        .get("weeklyRestrictionTimes")
        .and_then(|v| if v.is_null() { None } else { Some(v.clone()) })
        .unwrap_or_else(|| Value::Array(Vec::new()));

    let stored = json!({
        "_type": "RestrictionTimes",
        "value": {
            "restrictionType": type_now,
            "dayRestrictionTimes": day_restriction_times,
            "weeklyRestrictionTimes": weekly_restriction_times,
        }
    });

    Some(StoredRestrictionRead {
        stored,
        type_before,
        type_now,
    })
}

/// Pure port of `readIntervalWord`.
pub(crate) fn read_interval_word(value: &str) -> Option<&'static str> {
    match value.trim().to_ascii_lowercase().as_str() {
        "hour" | "hours" | "hourly" => Some("Hour"),
        "day" | "days" | "daily" => Some("Day"),
        "week" | "weeks" | "weekly" => Some("Week"),
        "month" | "months" | "monthly" => Some("Month"),
        "year" | "years" | "yearly" | "annual" | "annually" => Some("Year"),
        _ => None,
    }
}

fn is_canonical_interval(value: &Value) -> bool {
    matches!(
        value.as_str(),
        Some("Hour" | "Day" | "Week" | "Month" | "Year")
    )
}

/// Pure port of `RepairScheduleLayerRestrictionTypes.readStoredRotation`.
pub(crate) fn read_stored_rotation(raw: &Value) -> Option<StoredRotationRead> {
    let obj = raw.as_object()?;
    if obj.get("_type").and_then(Value::as_str) != Some("Recurring") {
        return None;
    }
    let val = obj.get("value")?.as_object()?;
    let interval = val.get("intervalType")?;
    if interval.is_null() || is_canonical_interval(interval) {
        return None;
    }

    let interval_now = interval
        .as_str()
        .and_then(read_interval_word)
        .unwrap_or("Day");
    let interval_before = match interval {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };

    let mut next_val = val.clone();
    next_val.insert(
        "intervalType".to_string(),
        Value::String(interval_now.to_string()),
    );

    Some(StoredRotationRead {
        stored: json!({
            "_type": "Recurring",
            "value": Value::Object(next_val),
        }),
        interval_before,
        interval_now,
    })
}

async fn mark_schedules_changed(pool: &PgPool, migration_name: &str, schedule_ids: &[Uuid]) {
    if schedule_ids.is_empty() {
        return;
    }
    if let Err(err) = sqlx::query(
        r#"UPDATE "OnCallDutyPolicySchedule"
           SET "shiftConfigVersion" = COALESCE("shiftConfigVersion", 0) + 1,
               "rosterRefreshDueAt" = now(),
               "updatedAt" = now()
           WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
    )
    .bind(schedule_ids)
    .execute(pool)
    .await
    {
        tracing::warn!(
            "{migration_name}: could not bump shiftConfigVersion on changed schedules ({err}); the worker's next roster refresh will reconcile them."
        );
    }
}

/// `RepairScheduleLayerRestrictionTypes` (`#11269`).
pub(super) async fn repair_schedule_layer_restriction_types(pool: &PgPool) -> Result<(), String> {
    let mut changed_schedules: BTreeSet<Uuid> = BTreeSet::new();
    let mut respelled: usize = 0;
    let mut repaired: usize = 0;
    let mut after = FIRST_ID;

    loop {
        let rows = sqlx::query(READ_REPAIR_LAYERS_SQL)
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
            let project_id: Option<Uuid> = row.try_get("projectId").map_err(error_text)?;
            let schedule_id: Option<Uuid> = row.try_get("scheduleId").map_err(error_text)?;
            let raw_restriction: Value = row
                .try_get::<Option<Value>, _>("restrictionTimes")
                .map_err(error_text)?
                .unwrap_or(Value::Null);
            let raw_rotation: Value = row
                .try_get::<Option<Value>, _>("rotation")
                .map_err(error_text)?
                .unwrap_or(Value::Null);
            after = id;

            let restriction = read_stored_restriction(&raw_restriction);
            let rotation = read_stored_rotation(&raw_rotation);

            let restriction_stored = restriction.as_ref().map_or(&raw_restriction, |r| &r.stored);
            let rotation_stored = rotation.as_ref().map_or(&raw_rotation, |r| &r.stored);

            let needs_write =
                restriction_stored != &raw_restriction || rotation_stored != &raw_rotation;
            let restriction_pages_otherwise = restriction
                .as_ref()
                .is_some_and(|r| r.type_before != Some(r.type_now));
            let rotation_pages_otherwise =
                rotation.as_ref().is_some_and(|r| r.interval_now != "Day");
            let is_told_again = restriction_pages_otherwise || rotation.is_some();

            if !needs_write && !is_told_again {
                continue;
            }

            if needs_write {
                let sql = if restriction_pages_otherwise || rotation_pages_otherwise {
                    REPAIR_LAYER_SQL
                } else {
                    RESPELL_LAYER_SQL
                };
                let written: Vec<Uuid> = sqlx::query_scalar(sql)
                    .bind(id)
                    .bind(restriction_stored)
                    .bind(rotation_stored)
                    .bind(&raw_restriction)
                    .bind(&raw_rotation)
                    .fetch_all(pool)
                    .await
                    .map_err(error_text)?;
                if written.is_empty() {
                    continue;
                }
            }

            if !is_told_again {
                respelled += 1;
                continue;
            }

            repaired += 1;
            tracing::info!(
                "RepairScheduleLayerRestrictionTypes: repaired layer {id} (schedule {schedule_id:?}, project {project_id:?}): restriction {}, rotation {}.",
                restriction.as_ref().map_or_else(
                    || "unchanged".to_string(),
                    |r| format!("{} -> {}", r.type_before.unwrap_or("(none read)"), r.type_now)
                ),
                rotation.as_ref().map_or_else(
                    || "unchanged".to_string(),
                    |r| format!("{} -> {}", r.interval_before, r.interval_now)
                ),
            );
            if let Some(sid) = schedule_id {
                changed_schedules.insert(sid);
            }
        }

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }

    let schedule_ids: Vec<Uuid> = changed_schedules.into_iter().collect();
    mark_schedules_changed(pool, "RepairScheduleLayerRestrictionTypes", &schedule_ids).await;

    tracing::info!(
        "RepairScheduleLayerRestrictionTypes: {repaired} layer(s) repaired across {} schedule(s); {respelled} layer(s) respelled.",
        schedule_ids.len()
    );
    Ok(())
}

// ============================================================================
// 3. MoveWeeklyWindowsOntoTheirDays (#11455)
// ============================================================================

const READ_WEEKLY_LAYERS_SQL: &str = r#"SELECT "layer"."_id" AS "id", "layer"."projectId" AS "projectId", "layer"."onCallDutyPolicyScheduleId" AS "scheduleId", "layer"."restrictionTimes" AS "restrictionTimes", "schedule"."timezone" AS "timezone" FROM "OnCallDutyPolicyScheduleLayer" "layer" LEFT JOIN "OnCallDutyPolicySchedule" "schedule" ON "schedule"."_id" = "layer"."onCallDutyPolicyScheduleId" WHERE "layer"."_id" > $1::uuid AND "layer"."deletedAt" IS NULL ORDER BY "layer"."_id" ASC LIMIT $2"#;

const FILL_IN_DAYS_SQL: &str = r#"UPDATE "OnCallDutyPolicyScheduleLayer" SET "restrictionTimes" = $2::jsonb WHERE "_id" = $1::uuid AND "deletedAt" IS NULL AND "restrictionTimes" = $3::jsonb RETURNING "_id" AS "id""#;

const MOVE_ONTO_DAYS_SQL: &str = r#"UPDATE "OnCallDutyPolicyScheduleLayer" SET "restrictionTimes" = $2::jsonb, "updatedAt" = now(), "version" = "version" + 1 WHERE "_id" = $1::uuid AND "deletedAt" IS NULL AND "restrictionTimes" = $3::jsonb RETURNING "_id" AS "id""#;

/// Reads a stored layer restriction in its schedule's timezone, or without one when the schedule
/// has none, returning canonical `toDatabaseJSON` (`restrictionType` only) whenever any window
/// changed.
pub(crate) fn read_stored_layer_weekly_windows(
    raw: &Value,
    timezone: Option<&str>,
) -> Option<StoredHoursRead> {
    let zone = timezone.map(str::trim).filter(|zone| !zone.is_empty());
    let mut read = read_weekly_windows(raw, zone)?;
    if let Some(updated) = read.stored.take() {
        // Normalize to `toDatabaseJSON` (`restrictionType` without legacy typo).
        let canonical = read_stored_restriction(&updated)
            .map(|r| r.stored)
            .unwrap_or(updated);
        read.stored = Some(canonical);
    }
    Some(read)
}

/// `MoveWeeklyWindowsOntoTheirDays` (`#11455`).
pub(super) async fn move_weekly_windows_onto_their_days(pool: &PgPool) -> Result<(), String> {
    let mut changed_schedules: BTreeMap<Uuid, Option<Uuid>> = BTreeMap::new();
    let mut moved: usize = 0;
    let mut filled_in: usize = 0;
    let mut to_check: usize = 0;
    let mut after = FIRST_ID;

    loop {
        let rows = sqlx::query(READ_WEEKLY_LAYERS_SQL)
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
            let project_id: Option<Uuid> = row.try_get("projectId").map_err(error_text)?;
            let schedule_id: Option<Uuid> = row.try_get("scheduleId").map_err(error_text)?;
            let raw_restriction: Value = row
                .try_get::<Option<Value>, _>("restrictionTimes")
                .map_err(error_text)?
                .unwrap_or(Value::Null);
            let timezone: Option<String> = row.try_get("timezone").map_err(error_text)?;
            after = id;

            let Some(read) =
                read_stored_layer_weekly_windows(&raw_restriction, timezone.as_deref())
            else {
                continue;
            };

            let windows_to_check = describe_windows(&read.repair, StoredWindowState::ToCheck);
            if !windows_to_check.is_empty() {
                to_check += 1;
                tracing::info!(
                    "MoveWeeklyWindowsOntoTheirDays: layer {id} (schedule {schedule_id:?}, project {project_id:?}) keeps weekly windows to check in {}: {windows_to_check}.",
                    read.timezone
                );
            }

            let Some(stored) = read.stored else {
                continue;
            };

            let sql = if read.pages_otherwise {
                MOVE_ONTO_DAYS_SQL
            } else {
                FILL_IN_DAYS_SQL
            };
            let written: Vec<Uuid> = sqlx::query_scalar(sql)
                .bind(id)
                .bind(&stored)
                .bind(&raw_restriction)
                .fetch_all(pool)
                .await
                .map_err(error_text)?;

            if written.is_empty() {
                continue;
            }

            if !read.pages_otherwise {
                filled_in += 1;
                continue;
            }

            moved += 1;
            tracing::info!(
                "MoveWeeklyWindowsOntoTheirDays: moved weekly windows of layer {id} (schedule {schedule_id:?}, project {project_id:?}) in {}: {}.",
                read.timezone,
                describe_windows(&read.repair, StoredWindowState::MovedOntoItsDays)
            );
            if let Some(sid) = schedule_id {
                changed_schedules.insert(sid, project_id);
            }
        }

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }

    let schedule_ids: Vec<Uuid> = changed_schedules.keys().copied().collect();
    mark_schedules_changed(pool, "MoveWeeklyWindowsOntoTheirDays", &schedule_ids).await;

    tracing::info!(
        "MoveWeeklyWindowsOntoTheirDays: {moved} layer(s) moved across {} schedule(s); {filled_in} layer(s) had days filled in; {to_check} layer(s) have windows to check.",
        schedule_ids.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn dt(y: i32, m: u32, d: u32, h: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, 0, 0)
            .single()
            .unwrap_or(DateTime::<Utc>::MIN_UTC)
    }

    #[test]
    fn place_end_prefers_audit_deletion_then_last_stint_then_own_start() {
        let start = dt(2026, 1, 10, 10);
        let del_before = dt(2026, 1, 9, 10);
        let del_after = dt(2026, 1, 12, 10);
        let stint = dt(2026, 1, 11, 10);

        let p = place_end(start, Some(&[del_before, del_after]), Some(stint));
        assert_eq!(p.end, TimeLogEnd::PolicyDeleted);
        assert_eq!(p.ends_at, del_after);

        let p_only_before = place_end(start, Some(&[del_before]), Some(stint));
        assert_eq!(p_only_before.end, TimeLogEnd::PolicyDeleted);
        assert_eq!(p_only_before.ends_at, start);

        let p_stint = place_end(start, None, Some(stint));
        assert_eq!(p_stint.end, TimeLogEnd::LastStintStarted);
        assert_eq!(p_stint.ends_at, stint);

        let p_own = place_end(start, None, Some(del_before));
        assert_eq!(p_own.end, TimeLogEnd::OwnStart);
        assert_eq!(p_own.ends_at, start);
    }

    #[test]
    fn repair_restriction_reads_typo_and_infers_missing_type() {
        let typo = json!({
            "_type": "RestrictionTimes",
            "value": {
                "restictionType": "Daily",
                "dayRestrictionTimes": {
                    "startTime": "2026-01-05T09:00:00.000Z",
                    "endTime": "2026-01-05T17:00:00.000Z"
                },
                "weeklyRestrictionTimes": []
            }
        });
        let read = read_stored_restriction(&typo);
        assert!(read.is_some());
        if let Some(read) = read {
            assert_eq!(read.type_before, Some("Daily"));
            assert_eq!(read.type_now, "Daily");
            assert_eq!(read.stored["value"]["restrictionType"], "Daily");
            assert!(read.stored["value"].get("restictionType").is_none());
        }

        let inferred = json!({
            "_type": "RestrictionTimes",
            "value": {
                "dayRestrictionTimes": null,
                "weeklyRestrictionTimes": [
                    {
                        "startDay": "Monday",
                        "endDay": "Monday",
                        "startTime": "2026-01-05T09:00:00.000Z",
                        "endTime": "2026-01-05T17:00:00.000Z"
                    }
                ]
            }
        });
        let read2 = read_stored_restriction(&inferred);
        assert!(read2.is_some());
        if let Some(read2) = read2 {
            assert_eq!(read2.type_before, None);
            assert_eq!(read2.type_now, "Weekly");
        }
    }

    /// Set in New York on a Wednesday in January, in a release that dated a new window on the day
    /// it was made: the start was then set, and so dated on the Sunday it names; the end was not.
    #[test]
    fn a_window_goes_to_the_days_it_names_as_whoever_set_it_reads_them(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let layer = |start: &str, end: &str| {
            json!({
                "_type": "RestrictionTimes",
                "value": {
                    "restictionType": "Weekly",
                    "dayRestrictionTimes": null,
                    "weeklyRestrictionTimes": [{
                        "startDay": "Sunday",
                        "endDay": "Monday",
                        "startTime": {"_type": "DateTime", "value": start},
                        "endTime": {"_type": "DateTime", "value": end}
                    }]
                }
            })
        };
        let new_york = Some("America/New_York");
        let (sunday_20, sunday_19_utc) = ("2026-01-05T01:00:00.000Z", "2026-01-04T19:00:00.000Z");
        let (monday_1, wednesday_1) = ("2026-01-05T06:00:00.000Z", "2026-01-07T06:00:00.000Z");
        // The zone of the schedule, the start and the end as stored, and as they are to be.
        for (zone, start, end, moved) in [
            // Sunday 20:00 in New York is a Monday in UTC. Only the end is on no Monday anywhere.
            (None, sunday_20, wednesday_1, Some((sunday_20, monday_1))),
            (
                new_york,
                sunday_20,
                wednesday_1,
                Some((sunday_20, monday_1)),
            ),
            // Nothing says that a day is wrong which is right somewhere.
            (None, sunday_20, monday_1, None),
            (new_york, sunday_19_utc, monday_1, None),
        ] {
            let read = read_stored_layer_weekly_windows(&layer(start, end), zone)
                .ok_or("a weekly layer is read")?;
            let window = read
                .stored
                .map(|stored| stored["value"]["weeklyRestrictionTimes"][0].clone());
            let expected = moved.map(|(start, end)| {
                layer(start, end)["value"]["weeklyRestrictionTimes"][0].clone()
            });
            assert_eq!(window, expected, "{zone:?} {start} {end}");
            assert_eq!(read.pages_otherwise, moved.is_some());
        }
        Ok(())
    }

    #[test]
    fn repair_rotation_maps_words_and_defaults_unknown_to_day() {
        let weekly = json!({
            "_type": "Recurring",
            "value": { "intervalType": "Weekly", "intervalCount": { "_type": "PositiveNumber", "value": 1 } }
        });
        let r = read_stored_rotation(&weekly);
        assert!(r.is_some());
        if let Some(r) = r {
            assert_eq!(r.interval_before, "Weekly");
            assert_eq!(r.interval_now, "Week");
            assert_eq!(r.stored["value"]["intervalType"], "Week");
        }

        let canonical = json!({
            "_type": "Recurring",
            "value": { "intervalType": "Week" }
        });
        assert!(read_stored_rotation(&canonical).is_none());
    }
}
