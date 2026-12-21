//! RUM Product Analytics endpoints (`/telemetry/rum/product-analytics/*`), using the
//! actual ClickHouse schemas (`RumProductAnalyticsEventV1`, `RumProductAnalyticsSessionV1`,
//! `RumProductAnalyticsUserV1`, `RumSessionV1`) with `visitorId` / `identifiedUserKey`
//! (never the non-existent `personKey` column on `RumProductAnalyticsEventV1`).

use crate::caller::RequestCaller;
use crate::scope::{held_permissions_for_caller, CallerContext, TelemetryServiceFilter};
use crate::telemetry_api::{
    authorize_guarded_caller, extract_opt_string_vec, json_to_f64, json_to_i64, json_to_u64,
    validate_attribute_key,
};
use crate::{AnalyticsApiError, AnalyticsApiState};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::{
    format_clickhouse_datetime, parse_datetime_value, to_array_text,
    validate_and_canonicalize_timezone, ChParamType, ParamOptions, QuerySettings, Statement,
};
use ou_db_pg::{PermissionScope, PlanType};
use ou_wire::{copy_safe_json_value, ExceptionCode};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use uuid::Uuid;

/// ClickHouse expression computing canonical person key on `RumProductAnalyticsEventV1`
/// and `RumProductAnalyticsSessionV1` (matching `RumProductAnalyticsUserV1_mv`).
const PERSON_KEY_EXPR: &str =
    "if(identifiedUserKey != '', concat('u:', identifiedUserKey), concat('v:', visitorId))";

const DEFAULT_RETENTION_MONTHS: u64 = 13;
const RETENTION_MONTHS_OPTIONS: &[u64] = &[3, 6, 13, 25];
const PRODUCT_ANALYTICS_MAX_RANGE_DAYS: i64 = 400;
const PRODUCT_ANALYTICS_SEARCH_MAX_LENGTH: usize = 128;

/// Narrower permissions required to read `identifiedUserLabel` (`SESSION_REPLAY_IDENTITY_PERMISSIONS`).
const SESSION_REPLAY_IDENTITY_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "RumAdmin",
    "ReadRumSessionReplayIdentity",
];

fn normalize_retention_months(value: Option<i32>) -> u64 {
    value
        .and_then(|v| u64::try_from(v).ok())
        .filter(|m| RETENTION_MONTHS_OPTIONS.contains(m))
        .unwrap_or(DEFAULT_RETENTION_MONTHS)
}

fn product_analytics_max_range_days(retention_months: u64) -> i64 {
    let months = if RETENTION_MONTHS_OPTIONS.contains(&retention_months) {
        retention_months
    } else {
        DEFAULT_RETENTION_MONTHS
    };
    if months > DEFAULT_RETENTION_MONTHS {
        (months as i64) * 31
    } else {
        PRODUCT_ANALYTICS_MAX_RANGE_DAYS
    }
}

/// Enforces `RumSession`'s Growth plan gate when `BILLING_ENABLED=true`
/// (`assertSessionReplayPlan` in `TelemetryAPI.ts:6976-7000`).
fn assert_session_replay_plan(
    state: &AnalyticsApiState,
    caller: &CallerContext,
) -> Result<(), AnalyticsApiError> {
    if caller.is_root || caller.is_master_admin || !state.is_billing_enabled() {
        return Ok(());
    }
    if let Some(ref props) = caller.interaction_props {
        if props.is_subscription_unpaid {
            return Err(AnalyticsApiError::Refused(
                ExceptionCode::PaymentRequiredException,
                "Your subscription is unpaid. Please update your billing information.".to_string(),
            ));
        }
        if let Some(plan) = props.current_plan {
            if plan.satisfies(PlanType::Growth) {
                return Ok(());
            }
            return Err(AnalyticsApiError::Refused(
                ExceptionCode::PaymentRequiredException,
                "Please upgrade your plan to Growth to access session replay.".to_string(),
            ));
        }
    }
    if caller.tenant_id.is_some() {
        return Err(AnalyticsApiError::NotAuthorized(
            "Unable to verify your project's billing plan.".to_string(),
        ));
    }
    Ok(())
}

struct PaScope {
    caller: CallerContext,
    project_id: String,
    rum_application_id: String,
    service_filter: TelemetryServiceFilter,
    retention_months: u64,
    body: Map<String, Value>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
}

fn read_optional_pa_time(
    body: &Map<String, Value>,
    key: &str,
) -> Result<Option<DateTime<Utc>>, AnalyticsApiError> {
    let Some(val) = body.get(key) else {
        return Ok(None);
    };
    if val.is_null() || val.as_str().is_some_and(|s| s.trim().is_empty()) {
        return Ok(None);
    }
    parse_datetime_value(val)
        .map(Some)
        .map_err(|_| AnalyticsApiError::BadData(format!("Invalid {key}")))
}

async fn prepare_pa(
    st: &AnalyticsApiState,
    headers: &RequestCaller,
    raw_body: Value,
) -> Result<PaScope, AnalyticsApiError> {
    let (caller, project_id, scope) = authorize_guarded_caller(
        headers,
        Some(&raw_body),
        "RumProductAnalyticsEventV1",
        "Invalid Project ID",
    )
    .await?;
    assert_session_replay_plan(st, &caller)?;

    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let rum_app_id = body
        .get("rumApplicationId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            extract_opt_string_vec(&body, "rumApplicationIds").and_then(|v| v.into_iter().next())
        })
        .ok_or_else(|| AnalyticsApiError::BadData("rumApplicationId is required".to_string()))?;

    let app_uuid = Uuid::parse_str(&rum_app_id)
        .map_err(|_| AnalyticsApiError::BadData("Invalid rumApplicationId".to_string()))?;
    let canonical_app_id = app_uuid.to_string();

    let service_filter =
        scope.to_service_filter(Some(std::slice::from_ref(&canonical_app_id)), None);
    if service_filter.denies_all() {
        return Err(AnalyticsApiError::NotAuthorized(
            "You do not have access to session replays for this application.".to_string(),
        ));
    }

    let retention_months = if let Some(pool) = st.pg_pool() {
        let row: Option<(Option<i32>,)> = sqlx::query_as(
            r#"SELECT "productAnalyticsRetentionInMonths"
               FROM "RumApplication"
               WHERE "_id" = $1::uuid
                 AND "projectId" = $2::uuid
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(&canonical_app_id)
        .bind(&project_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| AnalyticsApiError::Internal(format!("RumApplication lookup failed: {e}")))?;
        let Some((configured_months,)) = row else {
            // Same refusal as out-of-scope so non-existent / cross-project IDs cannot be probed.
            return Err(AnalyticsApiError::NotAuthorized(
                "You do not have access to session replays for this application.".to_string(),
            ));
        };
        normalize_retention_months(configured_months)
    } else {
        DEFAULT_RETENTION_MONTHS
    };

    let now = Utc::now();
    let end = read_optional_pa_time(&body, "endTime")?.unwrap_or(now);
    let start =
        read_optional_pa_time(&body, "startTime")?.unwrap_or_else(|| end - ChronoDuration::days(7));
    if start > end {
        return Err(AnalyticsApiError::BadData(
            "startTime must not be after endTime".to_string(),
        ));
    }
    let max_range_days = product_analytics_max_range_days(retention_months);
    if (end - start) > ChronoDuration::days(max_range_days) {
        return Err(AnalyticsApiError::BadData(format!(
            "A range can cover at most {max_range_days} days."
        )));
    }

    Ok(PaScope {
        caller,
        project_id,
        rum_application_id: canonical_app_id,
        service_filter,
        retention_months,
        body,
        start,
        end,
    })
}

fn append_pa_app_filter(stmt: &mut Statement, pa: &PaScope) {
    pa.service_filter
        .append_to_statement(stmt, "rumApplicationId");
    stmt.push_sql(" AND rumApplicationId = ");
    stmt.push_param(ChParamType::String, pa.rum_application_id.clone());
}

/// Evaluates whether the caller may read raw `identifiedUserLabel` values for
/// `pa.rum_application_id` (`canReadIdentifiedUserLabel` in `TelemetryAPI.ts:7317-7340`),
/// honoring table-wide blocks, label-scoped blocks, label-scoped grants, and Owned grants.
async fn can_read_identified_user_label(
    st: &AnalyticsApiState,
    pa: &PaScope,
) -> Result<bool, AnalyticsApiError> {
    if pa.caller.is_root || pa.caller.is_master_admin {
        return Ok(true);
    }
    let held = held_permissions_for_caller(&pa.caller, Some(&pa.project_id));
    if SESSION_REPLAY_IDENTITY_PERMISSIONS
        .iter()
        .any(|p| held.blocked.contains(*p))
    {
        return Ok(false);
    }
    let allow_rows = held.matching_allow_rows(SESSION_REPLAY_IDENTITY_PERMISSIONS, None);
    if allow_rows.is_empty() {
        return Ok(false);
    }
    let blocked_labels: BTreeSet<String> = held
        .matching_labelled_block_ids(SESSION_REPLAY_IDENTITY_PERMISSIONS, None)
        .into_iter()
        .map(|id| id.to_string().to_lowercase())
        .collect();
    let has_project_wide = allow_rows.iter().any(|row| row.is_project_wide());
    if blocked_labels.is_empty() && has_project_wide {
        return Ok(true);
    }
    let Some(pool) = st.pg_pool() else {
        return Ok(false);
    };

    let app_labels: BTreeSet<String> = sqlx::query_scalar::<_, String>(
        r#"SELECT j."labelId"::text
           FROM "RumApplicationLabel" j
           INNER JOIN "Label" l
             ON l."_id" = j."labelId" AND l."deletedAt" IS NULL
           WHERE j."rumApplicationId" = $1::uuid"#,
    )
    .bind(&pa.rum_application_id)
    .fetch_all(pool)
    .await
    .map_err(|e| AnalyticsApiError::Internal(format!("RumApplicationLabel lookup failed: {e}")))?
    .into_iter()
    .map(|id| id.to_lowercase())
    .collect();

    if app_labels.iter().any(|id| blocked_labels.contains(id)) {
        return Ok(false);
    }
    if has_project_wide {
        return Ok(true);
    }

    let granted_labels: BTreeSet<String> = allow_rows
        .iter()
        .filter(|row| row.scope != Some(PermissionScope::Owned))
        .flat_map(|row| row.label_ids.iter())
        .map(|id| id.trim().to_lowercase())
        .collect();
    if app_labels.iter().any(|id| granted_labels.contains(id)) {
        return Ok(true);
    }

    let owned_rows: Vec<_> = allow_rows
        .iter()
        .filter(|row| row.scope == Some(PermissionScope::Owned))
        .collect();
    if owned_rows.is_empty() {
        return Ok(false);
    }
    let owned_team_ids: Vec<String> = owned_rows
        .iter()
        .filter_map(|row| row.team_id.as_deref())
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(ToString::to_string)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let is_owner: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
             SELECT 1 FROM "RumApplicationOwnerUser"
             WHERE "projectId" = $1::uuid
               AND "rumApplicationId" = $2::uuid
               AND "userId" = $3::uuid
               AND "deletedAt" IS NULL
             UNION ALL
             SELECT 1 FROM "RumApplicationOwnerTeam"
             WHERE "projectId" = $1::uuid
               AND "rumApplicationId" = $2::uuid
               AND "teamId" = ANY($4::uuid[])
               AND "deletedAt" IS NULL
           )"#,
    )
    .bind(&pa.project_id)
    .bind(&pa.rum_application_id)
    .bind(pa.caller.user_id.as_deref())
    .bind(&owned_team_ids)
    .fetch_one(pool)
    .await
    .map_err(|e| AnalyticsApiError::Internal(format!("RumApplication owner lookup failed: {e}")))?;

    Ok(is_owner)
}

async fn fetch_identified_user_labels(
    st: &AnalyticsApiState,
    pa: &PaScope,
    user_keys: &[String],
) -> Result<HashMap<String, String>, AnalyticsApiError> {
    if user_keys.is_empty() {
        return Ok(HashMap::new());
    }
    let mut stmt = Statement::from_sql(
        "SELECT identifiedUserKey AS paUserKey, \
         argMax(identifiedUserLabel, startTime) AS paLabelText FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumSessionV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut stmt, pa);
    stmt.push_sql(" AND identifiedUserKey IN ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(user_keys));
    stmt.push_sql(
        " AND retentionDate >= now() AND identifiedUserLabel != '' \
         GROUP BY identifiedUserKey",
    );

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let mut out = HashMap::with_capacity(rows.len());
    for row in &rows {
        let Some(obj) = row.as_object() else {
            continue;
        };
        let key = obj.get("paUserKey").and_then(Value::as_str).unwrap_or("");
        let label = obj.get("paLabelText").and_then(Value::as_str).unwrap_or("");
        if !key.is_empty() && !label.is_empty() {
            out.insert(key.to_string(), label.to_string());
        }
    }
    Ok(out)
}

fn append_event_ref_filter(stmt: &mut Statement, event: &Map<String, Value>) {
    if let Some(kind) = event
        .get("kind")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        stmt.push_sql(" AND kind = ");
        stmt.push_text_param(kind, ParamOptions::plain());
        if kind != "session" {
            if let Some(name) = event
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                stmt.push_sql(" AND name = ");
                stmt.push_text_param(name, ParamOptions::plain());
            }
        }
    }
}

fn field_ref_column_expr(
    field: &str,
    key: &str,
    stmt: &mut Statement,
) -> Result<(), AnalyticsApiError> {
    match field {
        "deviceType" => {
            stmt.push_sql("deviceType");
        }
        "browser" | "browserName" => {
            stmt.push_sql("browserName");
        }
        "operatingSystem" | "osName" => {
            stmt.push_sql("osName");
        }
        "country" | "countryCode" => {
            stmt.push_sql("countryCode");
        }
        "appVersion" => {
            stmt.push_sql("appVersion");
        }
        "page" => {
            stmt.push_sql("page");
        }
        "entryPage" => {
            stmt.push_sql("entryPage");
        }
        "property" => {
            validate_attribute_key(key)?;
            stmt.push_sql("properties[");
            stmt.push_text_param(key, ParamOptions::plain());
            stmt.push_sql("]");
        }
        "userProperty" => {
            validate_attribute_key(key)?;
            stmt.push_sql("userProperties[");
            stmt.push_text_param(key, ParamOptions::plain());
            stmt.push_sql("]");
        }
        other => {
            return Err(AnalyticsApiError::BadData(format!(
                "Unsupported product analytics field: {other}"
            )));
        }
    }
    Ok(())
}

fn append_segment_filters(
    stmt: &mut Statement,
    filters: Option<&Value>,
) -> Result<(), AnalyticsApiError> {
    let Some(arr) = filters.and_then(Value::as_array) else {
        return Ok(());
    };
    for item in arr.iter().take(5) {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(field) = obj.get("field").and_then(Value::as_str) else {
            continue;
        };
        let key = obj.get("key").and_then(Value::as_str).unwrap_or("");
        let value = obj.get("value").and_then(Value::as_str).unwrap_or("");
        stmt.push_sql(" AND ");
        field_ref_column_expr(field, key, stmt)?;
        stmt.push_sql(" = ");
        stmt.push_text_param(value, ParamOptions::plain());
    }
    Ok(())
}

fn zero_period_dto() -> Value {
    json!({
        "activeUsers": 0,
        "signedInUsers": 0,
        "anonymousUsers": 0,
        "newUsers": 0,
        "returningUsers": 0,
        "sessions": 0,
        "signedInSessions": 0,
        "finishedSessions": 0,
        "medianSessionMs": 0,
        "averagePagesPerSession": 0,
        "errorSessions": 0,
        "frustratedSessions": 0,
        "sessionLengths": [0, 0, 0, 0, 0, 0, 0],
    })
}

async fn query_period_summary(
    st: &AnalyticsApiState,
    pa: &PaScope,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<Value, AnalyticsApiError> {
    // Aggregate session metrics from `RumProductAnalyticsSessionV1` (FINAL/GROUP BY merge)
    // and fall back cleanly to 0s when empty.
    let mut stmt = Statement::from_sql(format!(
        "SELECT \
           uniqExactIf({PERSON_KEY_EXPR}, identifiedUserKey != '' OR visitorId != '') AS activeUsers, \
           uniqExactIf(identifiedUserKey, identifiedUserKey != '') AS signedInUsers, \
           uniqExactIf(visitorId, identifiedUserKey = '' AND visitorId != '') AS anonymousUsers, \
           count() AS sessions, \
           countIf(identifiedUserKey != '') AS signedInSessions, \
           countIf(isFinalized = 1) AS finishedSessions, \
           toFloat64(coalesce(quantileExact(0.5)(durationMs), 0)) AS medianSessionMs, \
           toFloat64(coalesce(avg(pageCount), 0)) AS averagePagesPerSession, \
           countIf(errorCount > 0) AS errorSessions, \
           countIf(frustrationCount > 0) AS frustratedSessions, \
           countIf(durationMs < 10000) AS len0, \
           countIf(durationMs >= 10000 AND durationMs < 30000) AS len1, \
           countIf(durationMs >= 30000 AND durationMs < 60000) AS len2, \
           countIf(durationMs >= 60000 AND durationMs < 180000) AS len3, \
           countIf(durationMs >= 180000 AND durationMs < 600000) AS len4, \
           countIf(durationMs >= 600000 AND durationMs < 1800000) AS len5, \
           countIf(durationMs >= 1800000) AS len6 \
         FROM (SELECT \
           sessionId, \
           max(durationMs) AS durationMs, \
           max(pageCount) AS pageCount, \
           max(errorCount) AS errorCount, \
           max(frustrationCount) AS frustrationCount, \
           max(identifiedUserKey) AS identifiedUserKey, \
           max(visitorId) AS visitorId, \
           max(isFinalized) AS isFinalized \
         FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsSessionV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut stmt, pa);
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    stmt.push_sql(" GROUP BY projectId, rumApplicationId, startTime, sessionId)");

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let Some(obj) = rows.first().and_then(Value::as_object) else {
        return Ok(zero_period_dto());
    };
    let active = json_to_u64(obj.get("activeUsers"));

    // New vs returning from `RumProductAnalyticsUserV1` (firstSeen inside [start, end]).
    let mut new_stmt = Statement::from_sql("SELECT countIf(firstSeen >= ");
    new_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    new_stmt.push_sql(" AND firstSeen <= ");
    new_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    new_stmt.push_sql(") AS newUsers, countIf(firstSeen < ");
    new_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    new_stmt.push_sql(") AS returningUsers FROM (SELECT personKey, min(firstSeen) AS firstSeen, max(lastSeen) AS lastSeen FROM ");
    new_stmt.push_identifier(st.client.database());
    new_stmt.push_sql(".RumProductAnalyticsUserV1 WHERE projectId = ");
    new_stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut new_stmt, pa);
    new_stmt.push_sql(" GROUP BY personKey HAVING lastSeen >= ");
    new_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    new_stmt.push_sql(" AND firstSeen <= ");
    new_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    new_stmt.push_sql(")");

    let (new_users, returning_users) = match st
        .client
        .query_statement_json_values(&new_stmt, &QuerySettings::interactive())
        .await
    {
        Ok(urows) => urows
            .first()
            .map(|r| {
                (
                    json_to_u64(r.get("newUsers")),
                    json_to_u64(r.get("returningUsers")),
                )
            })
            .unwrap_or((active, 0)),
        Err(_) => (active, 0),
    };

    Ok(json!({
        "activeUsers": active,
        "signedInUsers": json_to_u64(obj.get("signedInUsers")),
        "anonymousUsers": json_to_u64(obj.get("anonymousUsers")),
        "newUsers": new_users,
        "returningUsers": returning_users,
        "sessions": json_to_u64(obj.get("sessions")),
        "signedInSessions": json_to_u64(obj.get("signedInSessions")),
        "finishedSessions": json_to_u64(obj.get("finishedSessions")),
        "medianSessionMs": json_to_f64(obj.get("medianSessionMs")).round() as i64,
        "averagePagesPerSession": (json_to_f64(obj.get("averagePagesPerSession")) * 100.0).round() / 100.0,
        "errorSessions": json_to_u64(obj.get("errorSessions")),
        "frustratedSessions": json_to_u64(obj.get("frustratedSessions")),
        "sessionLengths": [
            json_to_u64(obj.get("len0")),
            json_to_u64(obj.get("len1")),
            json_to_u64(obj.get("len2")),
            json_to_u64(obj.get("len3")),
            json_to_u64(obj.get("len4")),
            json_to_u64(obj.get("len5")),
            json_to_u64(obj.get("len6")),
        ],
    }))
}

/// `POST /telemetry/rum/product-analytics/summary`
pub async fn rum_pa_summary(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let pa = prepare_pa(&st, &h, raw_body).await?;
    let dormant_days = pa
        .body
        .get("dormantAfterDays")
        .and_then(Value::as_i64)
        .filter(|d| matches!(d, 7 | 14 | 30 | 60 | 90))
        .unwrap_or(30);
    let span = pa.end - pa.start;
    let prev_end = pa.start;
    let prev_start = prev_end - span;

    let current = query_period_summary(&st, &pa, pa.start, pa.end).await?;
    let previous = query_period_summary(&st, &pa, prev_start, prev_end).await?;

    let dormant_cutoff = Utc::now() - ChronoDuration::days(dormant_days);
    let mut totals_stmt = Statement::from_sql("SELECT count() AS totalUsers, countIf(lastSeen < ");
    totals_stmt.push_param(
        ChParamType::DateTime,
        format_clickhouse_datetime(dormant_cutoff),
    );
    totals_stmt.push_sql(
        ") AS dormantUsers, toUnixTimestamp64Milli(min(firstSeen)) AS dataStartedAt \
         FROM (SELECT personKey, min(firstSeen) AS firstSeen, max(lastSeen) AS lastSeen FROM ",
    );
    totals_stmt.push_identifier(st.client.database());
    totals_stmt.push_sql(".RumProductAnalyticsUserV1 WHERE projectId = ");
    totals_stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut totals_stmt, &pa);
    totals_stmt.push_sql(" GROUP BY personKey)");

    let (total_users, dormant_users, data_started_at) = match st
        .client
        .query_statement_json_values(&totals_stmt, &QuerySettings::interactive())
        .await
    {
        Ok(rows) => rows
            .first()
            .map(|r| {
                let tot = json_to_u64(r.get("totalUsers"));
                let dorm = json_to_u64(r.get("dormantUsers"));
                let started = if tot > 0 {
                    json_to_i64(r.get("dataStartedAt")).filter(|&ms| ms > 0)
                } else {
                    None
                };
                (tot, dorm, started)
            })
            .unwrap_or((0, 0, None)),
        Err(_) => (0, 0, None),
    };

    Ok((
        StatusCode::OK,
        Json(json!({
            "current": current,
            "previous": previous,
            "previousStartTime": prev_start.timestamp_millis(),
            "previousEndTime": prev_end.timestamp_millis(),
            "totalUsers": total_users,
            "dormantUsers": dormant_users,
            "dormantAfterDays": dormant_days,
            "dataStartedAt": data_started_at,
            "retentionMonths": pa.retention_months,
        })),
    )
        .into_response())
}

/// `POST /telemetry/rum/product-analytics/trend`
pub async fn rum_pa_trend(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let pa = prepare_pa(&st, &h, raw_body).await?;
    let span_secs = (pa.end - pa.start).num_seconds().max(60);
    let bucket_mins: u64 = if span_secs <= 24 * 3600 { 60 } else { 1440 };

    let mut stmt = Statement::from_sql(format!(
        "SELECT toStartOfInterval(startTime, INTERVAL {bucket_mins} MINUTE) AS bucket, \
         uniqExactIf({PERSON_KEY_EXPR}, identifiedUserKey != '' OR visitorId != '') AS users, \
         count() AS sessions \
         FROM (SELECT startTime, sessionId, max(identifiedUserKey) AS identifiedUserKey, max(visitorId) AS visitorId FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsSessionV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut stmt, &pa);
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.start));
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.end));
    stmt.push_sql(
        " GROUP BY projectId, rumApplicationId, startTime, sessionId) \
         GROUP BY bucket ORDER BY bucket ASC LIMIT 1000",
    );

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let buckets: Vec<Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let time = o
                .get("bucket")
                .and_then(|v| parse_datetime_value(v).ok())
                .map(|dt| dt.to_rfc3339())
                .unwrap_or_else(|| {
                    o.get("bucket")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string()
                });
            json!({
                "time": time,
                "users": json_to_u64(o.get("users")),
                "sessions": json_to_u64(o.get("sessions")),
            })
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "buckets": buckets,
            "bucketSizeInMinutes": bucket_mins,
        })),
    )
        .into_response())
}

/// `POST /telemetry/rum/product-analytics/breakdown`
pub async fn rum_pa_breakdown(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let pa = prepare_pa(&st, &h, raw_body).await?;
    let dimension = pa
        .body
        .get("dimension")
        .or_else(|| pa.body.get("by"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("deviceType");

    let (select_dim, is_pages_array) = match dimension {
        "deviceType" => ("max(deviceType)", false),
        "browser" | "browserName" => ("max(browserName)", false),
        "operatingSystem" | "osName" => ("max(osName)", false),
        "country" | "countryCode" => ("max(countryCode)", false),
        "appVersion" => ("max(appVersion)", false),
        "entryPage" => ("max(entryPage)", false),
        "page" => ("groupUniqArrayArray(pages)", true),
        other => {
            return Err(AnalyticsApiError::BadData(format!(
                "Unsupported product analytics breakdown dimension: {other}"
            )));
        }
    };

    let limit: usize = 50;
    let dim_outer = if is_pages_array {
        "arrayJoin(dimVal)"
    } else {
        "dimVal"
    };
    let mut stmt = Statement::from_sql(format!(
        "SELECT {dim_outer} AS value, \
         uniqExactIf({PERSON_KEY_EXPR}, identifiedUserKey != '' OR visitorId != '') AS users, \
         count() AS sessions \
         FROM (SELECT sessionId, {select_dim} AS dimVal, \
           max(identifiedUserKey) AS identifiedUserKey, max(visitorId) AS visitorId FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsSessionV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut stmt, &pa);
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.start));
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.end));
    stmt.push_sql(&format!(
        " GROUP BY projectId, rumApplicationId, startTime, sessionId) \
         WHERE value != '' GROUP BY value ORDER BY users DESC, sessions DESC LIMIT {}",
        limit + 1
    ));

    let mut rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let has_more = rows.len() > limit;
    if has_more {
        rows.truncate(limit);
    }

    let mut total_users: u64 = 0;
    let mut total_sessions: u64 = 0;
    let items: Vec<Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let users = json_to_u64(o.get("users"));
            let sessions = json_to_u64(o.get("sessions"));
            total_users = total_users.saturating_add(users);
            total_sessions = total_sessions.saturating_add(sessions);
            json!({
                "value": o.get("value").and_then(Value::as_str).unwrap_or(""),
                "users": users,
                "sessions": sessions,
            })
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "dimension": dimension,
            "rows": items,
            "hasMore": has_more,
            "totalUsers": total_users,
            "totalSessions": total_sessions,
        })),
    )
        .into_response())
}

/// `POST /telemetry/rum/product-analytics/people`
pub async fn rum_pa_people(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let pa = prepare_pa(&st, &h, raw_body).await?;
    let filter = pa
        .body
        .get("filter")
        .and_then(Value::as_str)
        .unwrap_or("active");
    let raw_search = pa.body.get("search");
    let search = match raw_search {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) if s.len() <= PRODUCT_ANALYTICS_SEARCH_MAX_LENGTH => {
            s.trim().to_string()
        }
        _ => {
            return Err(AnalyticsApiError::BadData(format!(
                "search must be text of at most {PRODUCT_ANALYTICS_SEARCH_MAX_LENGTH} characters."
            )));
        }
    };
    let dormant_days = pa
        .body
        .get("dormantAfterDays")
        .and_then(Value::as_i64)
        .filter(|d| matches!(d, 7 | 14 | 30 | 60 | 90))
        .unwrap_or(30);
    let limit = pa
        .body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 200) as usize;
    let offset = pa
        .body
        .get("offset")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(10_000);

    let include_label = can_read_identified_user_label(&st, &pa).await?;
    if !search.is_empty() && !include_label {
        return Err(AnalyticsApiError::BadData(
            "Your role cannot see who signed-in users are, so it cannot search them by name."
                .to_string(),
        ));
    }

    let db = st.client.database();
    let is_in_range_filter = matches!(
        filter,
        "active" | "new" | "returning" | "signed-in" | "anonymous"
    );
    let now = Utc::now();
    let dormant_cutoff = now - ChronoDuration::days(dormant_days);

    // Combine folded in-range sessions (exact `sessionsInRange` + active presence)
    // with `RumProductAnalyticsUserV1` history (`firstSeen`, `lastSeen`, `totalSessions`),
    // matching Node's `RumProductAnalyticsReadService.listPeople`.
    let push_visits =
        |stmt: &mut Statement, win_start: DateTime<Utc>, win_end: DateTime<Utc>, in_range: bool| {
            stmt.push_sql("SELECT paPersonKey, ");
            stmt.push_sql(if in_range {
                "1 AS paInRange, toUInt64(count()) AS paRangeSessions"
            } else {
                "0 AS paInRange, toUInt64(0) AS paRangeSessions"
            });
            stmt.push_sql(
                ", min(startTime) AS paFirst, max(startTime) AS paLast, \
             toUInt64(0) AS paKeptSessions, \
             argMax(paDev, startTime) AS paDevice, \
             argMax(paCountry, startTime) AS paCountry \
             FROM (SELECT startTime, sessionId, \
             if(max(identifiedUserKey) != '', concat('u:', max(identifiedUserKey)), \
             if(max(visitorId) != '', concat('v:', max(visitorId)), '')) AS paPersonKey, \
             max(deviceType) AS paDev, max(countryCode) AS paCountry FROM ",
            );
            stmt.push_identifier(db);
            stmt.push_sql(".RumProductAnalyticsSessionV1 WHERE projectId = ");
            stmt.push_param(ChParamType::String, pa.project_id.clone());
            append_pa_app_filter(stmt, &pa);
            stmt.push_sql(" AND startTime >= ");
            stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(win_start));
            stmt.push_sql(" AND startTime <= ");
            stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(win_end));
            stmt.push_sql(
                " GROUP BY projectId, rumApplicationId, startTime, sessionId) \
             WHERE paPersonKey != '' GROUP BY paPersonKey",
            );
        };

    let mut stmt = Statement::from_sql(
        "SELECT paPersonKey AS personKey, \
         max(paInRange) AS paActive, \
         toUnixTimestamp64Milli(min(paFirst)) AS firstSeenAt, \
         toUnixTimestamp64Milli(max(paLast)) AS lastSeenAt, \
         toUInt64(sum(paRangeSessions)) AS sessionsInRange, \
         toUInt64(greatest(max(paKeptSessions), sum(paRangeSessions))) AS totalSessions, \
         argMax(paDevice, paLast) AS deviceType, \
         argMax(paCountry, paLast) AS countryCode FROM (",
    );
    push_visits(&mut stmt, pa.start, pa.end, true);
    if !is_in_range_filter {
        stmt.push_sql(" UNION ALL ");
        push_visits(&mut stmt, dormant_cutoff, now, false);
    }
    stmt.push_sql(
        " UNION ALL SELECT personKey AS paPersonKey, \
         0 AS paInRange, \
         toUInt64(0) AS paRangeSessions, \
         min(firstSeen) AS paFirst, \
         max(lastSeen) AS paLast, \
         toUInt64(uniqMerge(sessions)) AS paKeptSessions, \
         argMaxMerge(deviceType) AS paDevice, \
         argMaxMerge(countryCode) AS paCountry FROM ",
    );
    stmt.push_identifier(db);
    stmt.push_sql(".RumProductAnalyticsUserV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut stmt, &pa);
    stmt.push_sql(" GROUP BY personKey)");

    if !search.is_empty() && include_label {
        stmt.push_sql(
            " WHERE paPersonKey GLOBAL IN (\
             SELECT DISTINCT concat('u:', identifiedUserKey) FROM ",
        );
        stmt.push_identifier(db);
        stmt.push_sql(".RumSessionV1 WHERE projectId = ");
        stmt.push_param(ChParamType::String, pa.project_id.clone());
        append_pa_app_filter(&mut stmt, &pa);
        stmt.push_sql(
            " AND retentionDate >= now() AND identifiedUserKey != '' \
             AND identifiedUserLabel != '' AND positionCaseInsensitiveUTF8(identifiedUserLabel, ",
        );
        stmt.push_text_param(&search, ParamOptions::plain());
        stmt.push_sql(") > 0)");
    }

    stmt.push_sql(" GROUP BY paPersonKey");
    match filter {
        "new" => {
            stmt.push_sql(" HAVING paActive = 1 AND min(paFirst) >= ");
            stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.start));
        }
        "returning" => {
            stmt.push_sql(" HAVING paActive = 1 AND min(paFirst) < ");
            stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.start));
        }
        "signed-in" => {
            stmt.push_sql(" HAVING paActive = 1 AND startsWith(paPersonKey, 'u:')");
        }
        "anonymous" => {
            stmt.push_sql(" HAVING paActive = 1 AND startsWith(paPersonKey, 'v:')");
        }
        "dormant" => {
            stmt.push_sql(" HAVING max(paLast) < ");
            stmt.push_param(
                ChParamType::DateTime,
                format_clickhouse_datetime(dormant_cutoff),
            );
        }
        "all" => {}
        _ => {
            stmt.push_sql(" HAVING paActive = 1");
        }
    }
    stmt.push_sql(&format!(
        " ORDER BY lastSeenAt DESC, personKey DESC LIMIT {} OFFSET {}",
        limit + 1,
        offset
    ));

    let mut rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let has_more = rows.len() > limit;
    if has_more {
        rows.truncate(limit);
    }

    let mut identified_keys: Vec<String> = Vec::new();
    if include_label {
        for o in rows.iter().filter_map(Value::as_object) {
            if let Some(rest) = o
                .get("personKey")
                .and_then(Value::as_str)
                .and_then(|pk| pk.strip_prefix("u:"))
            {
                if !rest.is_empty() {
                    identified_keys.push(rest.to_string());
                }
            }
        }
    }
    let labels_by_key = if include_label {
        fetch_identified_user_labels(&st, &pa, &identified_keys).await?
    } else {
        HashMap::new()
    };

    let start_ms = pa.start.timestamp_millis();
    let end_ms = pa.end.timestamp_millis();
    let people: Vec<Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let pk = o.get("personKey").and_then(Value::as_str).unwrap_or("");
            let (kind, ident, vis) = if let Some(rest) = pk.strip_prefix("u:") {
                ("identified", rest, "")
            } else if let Some(rest) = pk.strip_prefix("v:") {
                ("visitor", "", rest)
            } else {
                ("visitor", "", pk)
            };
            let first_ms = json_to_i64(o.get("firstSeenAt")).unwrap_or(0);
            let last_ms = json_to_i64(o.get("lastSeenAt")).unwrap_or(0);
            let sessions_in_range = json_to_u64(o.get("sessionsInRange"));
            let total_sessions = json_to_u64(o.get("totalSessions"));
            let mut item = Map::new();
            item.insert("personKey".into(), json!(pk));
            item.insert("kind".into(), json!(kind));
            item.insert("identifiedUserKey".into(), json!(ident));
            item.insert("visitorId".into(), json!(vis));
            if include_label && kind == "identified" {
                let label = labels_by_key.get(ident).map(String::as_str).unwrap_or("");
                item.insert("identifiedUserLabel".into(), json!(label));
            }
            item.insert("firstSeenAt".into(), json!(first_ms));
            item.insert("lastSeenAt".into(), json!(last_ms));
            item.insert("sessionsInRange".into(), json!(sessions_in_range));
            item.insert("totalSessions".into(), json!(total_sessions));
            item.insert(
                "deviceType".into(),
                json!(o.get("deviceType").and_then(Value::as_str).unwrap_or("")),
            );
            item.insert(
                "countryCode".into(),
                json!(o.get("countryCode").and_then(Value::as_str).unwrap_or("")),
            );
            item.insert(
                "isNew".into(),
                json!(first_ms >= start_ms && first_ms <= end_ms),
            );
            Value::Object(item)
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "people": people,
            "hasMore": has_more,
            "includesLabels": include_label,
            "retentionMonths": pa.retention_months,
        })),
    )
        .into_response())
}

/// `POST /telemetry/rum/product-analytics/person`
pub async fn rum_pa_person(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let pa = prepare_pa(&st, &h, raw_body).await?;
    let person_key = pa
        .body
        .get("personKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("personKey is required".to_string()))?
        .to_string();
    let limit = pa
        .body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 200) as usize;
    let offset = pa
        .body
        .get("offset")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(10_000);
    let include_label = can_read_identified_user_label(&st, &pa).await?;

    let mut user_stmt = Statement::from_sql(
        "SELECT personKey, \
         toUnixTimestamp64Milli(min(firstSeen)) AS firstSeenAt, \
         toUnixTimestamp64Milli(max(lastSeen)) AS lastSeenAt, \
         uniqMerge(sessions) AS totalSessions, \
         argMaxMerge(deviceType) AS deviceType, \
         argMaxMerge(countryCode) AS countryCode FROM ",
    );
    user_stmt.push_identifier(st.client.database());
    user_stmt.push_sql(".RumProductAnalyticsUserV1 WHERE projectId = ");
    user_stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut user_stmt, &pa);
    user_stmt.push_sql(" AND personKey = ");
    user_stmt.push_text_param(&person_key, ParamOptions::plain());
    user_stmt.push_sql(" GROUP BY personKey LIMIT 1");

    let user_rows = st
        .client
        .query_statement_json_values(&user_stmt, &QuerySettings::interactive())
        .await?;

    let mut person_json = user_rows.first().and_then(Value::as_object).map(|o| {
        let (kind, ident, vis) = if let Some(rest) = person_key.strip_prefix("u:") {
            ("identified", rest, "")
        } else if let Some(rest) = person_key.strip_prefix("v:") {
            ("visitor", "", rest)
        } else {
            ("visitor", "", person_key.as_str())
        };
        let total = json_to_u64(o.get("totalSessions"));
        json!({
            "personKey": person_key,
            "kind": kind,
            "identifiedUserKey": ident,
            "visitorId": vis,
            "firstSeenAt": json_to_i64(o.get("firstSeenAt")).unwrap_or(0),
            "lastSeenAt": json_to_i64(o.get("lastSeenAt")).unwrap_or(0),
            "sessionsInRange": 0,
            "totalSessions": total,
            "deviceType": o.get("deviceType").and_then(Value::as_str).unwrap_or(""),
            "countryCode": o.get("countryCode").and_then(Value::as_str).unwrap_or(""),
            "isNew": false,
        })
    });
    if include_label {
        if let Some(Value::Object(ref mut obj)) = person_json {
            if obj.get("kind").and_then(Value::as_str) == Some("identified") {
                let ident = obj
                    .get("identifiedUserKey")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let labels =
                    fetch_identified_user_labels(&st, &pa, std::slice::from_ref(&ident)).await?;
                let label = labels.get(&ident).map(String::as_str).unwrap_or("");
                obj.insert("identifiedUserLabel".into(), json!(label));
            }
        }
    }

    let mut sess_stmt = Statement::from_sql(
        "SELECT sessionId, \
         toUnixTimestamp64Milli(startTime) AS startedAt, \
         max(durationMs) AS durationMs, \
         max(pageCount) AS pageCount, \
         max(entryPage) AS entryPage, \
         groupUniqArrayArray(pages) AS pages, \
         max(deviceType) AS deviceType, \
         max(browserName) AS browserName, \
         max(osName) AS osName, \
         max(countryCode) AS countryCode, \
         max(appVersion) AS appVersion, \
         max(errorCount) AS errorCount, \
         max(frustrationCount) AS frustrationCount, \
         max(isFinalized) AS isFinalized, \
         toUInt8(max(replayRetentionDate) >= now()) AS isReplayKept \
         FROM ",
    );
    sess_stmt.push_identifier(st.client.database());
    sess_stmt.push_sql(".RumProductAnalyticsSessionV1 WHERE projectId = ");
    sess_stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut sess_stmt, &pa);
    sess_stmt.push_sql(
        " GROUP BY projectId, rumApplicationId, startTime, sessionId \
         HAVING if(max(identifiedUserKey) != '', concat('u:', max(identifiedUserKey)), concat('v:', max(visitorId))) = ",
    );
    sess_stmt.push_text_param(&person_key, ParamOptions::plain());
    sess_stmt.push_sql(&format!(
        " ORDER BY startTime DESC LIMIT {} OFFSET {}",
        limit + 1,
        offset
    ));

    let mut sess_rows = st
        .client
        .query_statement_json_values(&sess_stmt, &QuerySettings::interactive())
        .await?;
    let has_more = sess_rows.len() > limit;
    if has_more {
        sess_rows.truncate(limit);
    }

    let sessions: Vec<Value> = sess_rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "sessionId": o.get("sessionId").and_then(Value::as_str).unwrap_or(""),
                "startedAt": json_to_i64(o.get("startedAt")).unwrap_or(0),
                "durationMs": json_to_i64(o.get("durationMs")).unwrap_or(0),
                "pageCount": json_to_u64(o.get("pageCount")),
                "entryPage": o.get("entryPage").and_then(Value::as_str).unwrap_or(""),
                "pages": o.get("pages").cloned().unwrap_or_else(|| json!([])),
                "deviceType": o.get("deviceType").and_then(Value::as_str).unwrap_or(""),
                "browserName": o.get("browserName").and_then(Value::as_str).unwrap_or(""),
                "osName": o.get("osName").and_then(Value::as_str).unwrap_or(""),
                "countryCode": o.get("countryCode").and_then(Value::as_str).unwrap_or(""),
                "appVersion": o.get("appVersion").and_then(Value::as_str).unwrap_or(""),
                "errorCount": json_to_u64(o.get("errorCount")),
                "frustrationCount": json_to_u64(o.get("frustrationCount")),
                "isFinished": json_to_u64(o.get("isFinalized")) > 0 || o.get("isFinalized").and_then(Value::as_bool).unwrap_or(false),
                "isReplayKept": json_to_u64(o.get("isReplayKept")) > 0,
            })
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "person": person_json,
            "sessions": sessions,
            "hasMore": has_more,
            "includesLabels": include_label,
            "retentionMonths": pa.retention_months,
        })),
    )
        .into_response())
}

/// `POST /telemetry/rum/product-analytics/event-names`
pub async fn rum_pa_event_names(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let pa = prepare_pa(&st, &h, raw_body).await?;
    let mut stmt = Statement::from_sql(format!(
        "SELECT kind, name, count() AS count, \
         uniqExactIf({PERSON_KEY_EXPR}, identifiedUserKey != '' OR visitorId != '') AS users FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsEventV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut stmt, &pa);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.end));
    stmt.push_sql(" GROUP BY kind, name ORDER BY count DESC LIMIT 200");

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await?;
    let events: Vec<Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "kind": o.get("kind").and_then(Value::as_str).unwrap_or(""),
                "name": o.get("name").and_then(Value::as_str).unwrap_or(""),
                "count": json_to_u64(o.get("count")),
                "users": json_to_u64(o.get("users")),
            })
        })
        .collect();
    Ok((StatusCode::OK, Json(json!({ "eventNames": events }))).into_response())
}

/// `POST /telemetry/rum/product-analytics/event-trend`
pub async fn rum_pa_event_trend(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let pa = prepare_pa(&st, &h, raw_body).await?;
    let span_secs = (pa.end - pa.start).num_seconds().max(60);
    let bucket_mins: u64 = if span_secs <= 24 * 3600 { 60 } else { 1440 };

    let mut stmt = Statement::from_sql(format!(
        "SELECT toStartOfInterval(time, INTERVAL {bucket_mins} MINUTE) AS bucket, \
         count() AS events, \
         uniqExactIf({PERSON_KEY_EXPR}, identifiedUserKey != '' OR visitorId != '') AS users FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsEventV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut stmt, &pa);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.end));
    if let Some(ev) = pa.body.get("event").and_then(Value::as_object) {
        append_event_ref_filter(&mut stmt, ev);
    }
    append_segment_filters(&mut stmt, pa.body.get("filters"))?;
    stmt.push_sql(" GROUP BY bucket ORDER BY bucket ASC LIMIT 1000");

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let buckets: Vec<Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let time = o
                .get("bucket")
                .and_then(|v| parse_datetime_value(v).ok())
                .map(|dt| dt.to_rfc3339())
                .unwrap_or_default();
            json!({
                "time": time,
                "events": json_to_u64(o.get("events")),
                "users": json_to_u64(o.get("users")),
            })
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "buckets": buckets,
            "bucketSizeInMinutes": bucket_mins,
        })),
    )
        .into_response())
}

/// `POST /telemetry/rum/product-analytics/event-breakdown`
pub async fn rum_pa_event_breakdown(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let pa = prepare_pa(&st, &h, raw_body).await?;
    let breakdown = pa.body.get("breakdown").and_then(Value::as_object);
    let field = breakdown
        .and_then(|b| b.get("field"))
        .and_then(Value::as_str)
        .or_else(|| pa.body.get("by").and_then(Value::as_str))
        .unwrap_or("page")
        .to_string();
    let key = breakdown
        .and_then(|b| b.get("key"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let limit = pa
        .body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 50) as usize;

    let mut stmt = Statement::from_sql("SELECT ");
    field_ref_column_expr(&field, &key, &mut stmt)?;
    stmt.push_sql(&format!(
        " AS value, count() AS events, \
         uniqExactIf({PERSON_KEY_EXPR}, identifiedUserKey != '' OR visitorId != '') AS users FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsEventV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut stmt, &pa);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.end));
    if let Some(ev) = pa.body.get("event").and_then(Value::as_object) {
        append_event_ref_filter(&mut stmt, ev);
    }
    append_segment_filters(&mut stmt, pa.body.get("filters"))?;
    stmt.push_sql(&format!(
        " GROUP BY value HAVING value != '' ORDER BY events DESC, users DESC LIMIT {}",
        limit + 1
    ));

    let mut rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let has_more = rows.len() > limit;
    if has_more {
        rows.truncate(limit);
    }

    let mut total_events: u64 = 0;
    let mut total_users: u64 = 0;
    let items: Vec<Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let events = json_to_u64(o.get("events"));
            let users = json_to_u64(o.get("users"));
            total_events = total_events.saturating_add(events);
            total_users = total_users.saturating_add(users);
            json!({
                "value": o.get("value").and_then(Value::as_str).unwrap_or(""),
                "events": events,
                "users": users,
            })
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "field": field,
            "key": key,
            "rows": items,
            "hasMore": has_more,
            "totalEvents": total_events,
            "totalUsers": total_users,
        })),
    )
        .into_response())
}

/// `POST /telemetry/rum/product-analytics/event-properties`
pub async fn rum_pa_event_properties(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let pa = prepare_pa(&st, &h, raw_body).await?;
    let mut stmt =
        Statement::from_sql("SELECT DISTINCT arrayJoin(mapKeys(properties)) AS propertyKey FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsEventV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut stmt, &pa);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.end));
    if let Some(ev) = pa.body.get("event").and_then(Value::as_object) {
        append_event_ref_filter(&mut stmt, ev);
    }
    stmt.push_sql(" ORDER BY propertyKey ASC LIMIT 200");

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await?;
    let keys: Vec<String> = rows
        .iter()
        .filter_map(|r| {
            r.get("propertyKey")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .collect();
    Ok((StatusCode::OK, Json(json!({ "properties": keys }))).into_response())
}

#[derive(Debug, Clone)]
struct ParsedStep {
    kind: String,
    name: String,
}

fn parse_funnel_steps(body: &Map<String, Value>) -> Result<Vec<ParsedStep>, AnalyticsApiError> {
    let arr = body
        .get("steps")
        .and_then(Value::as_array)
        .ok_or_else(|| AnalyticsApiError::BadData("steps is required for funnel query".into()))?;
    if arr.is_empty() || arr.len() > 6 {
        return Err(AnalyticsApiError::BadData(
            "steps must contain between 1 and 6 items".into(),
        ));
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            out.push(ParsedStep {
                kind: "custom".to_string(),
                name: s.to_string(),
            });
        } else if let Some(obj) = item.as_object() {
            let kind = obj
                .get("kind")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("custom")
                .to_string();
            let name = if kind == "session" {
                String::new()
            } else {
                obj.get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string()
            };
            out.push(ParsedStep { kind, name });
        }
    }
    if out.is_empty() {
        return Err(AnalyticsApiError::BadData(
            "steps is required for funnel query".into(),
        ));
    }
    Ok(out)
}

/// `POST /telemetry/rum/product-analytics/funnel`
pub async fn rum_pa_funnel(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let pa = prepare_pa(&st, &h, raw_body).await?;
    let steps = parse_funnel_steps(&pa.body)?;
    let window_ms: i64 = pa
        .body
        .get("windowMs")
        .and_then(Value::as_i64)
        .filter(|w| {
            matches!(
                w,
                3_600_000 | 86_400_000 | 604_800_000 | 1_209_600_000 | 2_592_000_000
            )
        })
        .unwrap_or(86_400_000);

    // Query matching step events per person ordered by timestamp (`visitorId` / `identifiedUserKey`).
    let mut stmt = Statement::from_sql(format!(
        "SELECT {PERSON_KEY_EXPR} AS pkey, kind, name, \
         toUnixTimestamp64Milli(time) AS tsMs FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsEventV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut stmt, &pa);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.end));
    stmt.push_sql(" AND (identifiedUserKey != '' OR visitorId != '')");
    append_segment_filters(&mut stmt, pa.body.get("filters"))?;
    stmt.push_sql(" AND (");
    for (idx, step) in steps.iter().enumerate() {
        if idx > 0 {
            stmt.push_sql(" OR ");
        }
        stmt.push_sql("(kind = ");
        stmt.push_text_param(&step.kind, ParamOptions::plain());
        if step.kind != "session" && !step.name.is_empty() {
            stmt.push_sql(" AND name = ");
            stmt.push_text_param(&step.name, ParamOptions::plain());
        }
        stmt.push_sql(")");
    }
    stmt.push_sql(") ORDER BY pkey ASC, tsMs ASC LIMIT 200000");

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;

    let mut events_by_person: HashMap<String, Vec<(String, String, i64)>> = HashMap::new();
    for r in &rows {
        let Some(o) = r.as_object() else {
            continue;
        };
        let pkey = o.get("pkey").and_then(Value::as_str).unwrap_or("");
        if pkey.is_empty() {
            continue;
        }
        let kind = o
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let name = o
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let ts = json_to_i64(o.get("tsMs")).unwrap_or(0);
        events_by_person
            .entry(pkey.to_string())
            .or_default()
            .push((kind, name, ts));
    }

    let mut step_people: Vec<u64> = vec![0; steps.len()];
    let mut step_deltas: Vec<Vec<i64>> = vec![Vec::new(); steps.len()];

    for events in events_by_person.values() {
        // Greedy sequential match from earliest step-0 occurrence within `window_ms`.
        let mut step_times: Vec<i64> = Vec::with_capacity(steps.len());
        let mut first_ts: Option<i64> = None;
        for (kind, name, ts) in events {
            let next_idx = step_times.len();
            if next_idx >= steps.len() {
                break;
            }
            let target = &steps[next_idx];
            let matches = kind == &target.kind
                && (target.kind == "session" || target.name.is_empty() || name == &target.name);
            if matches {
                if let Some(start_ts) = first_ts {
                    if ts - start_ts > window_ms {
                        continue;
                    }
                } else {
                    first_ts = Some(*ts);
                }
                step_times.push(*ts);
            }
        }
        for (idx, &ts) in step_times.iter().enumerate() {
            step_people[idx] = step_people[idx].saturating_add(1);
            if idx > 0 {
                step_deltas[idx].push((ts - step_times[idx - 1]).max(0));
            }
        }
    }

    let first_count = step_people.first().copied().unwrap_or(0);
    let mut steps_out = Vec::with_capacity(steps.len());
    for (idx, step) in steps.iter().enumerate() {
        let people = step_people[idx];
        let prev_people = if idx == 0 {
            people
        } else {
            step_people[idx - 1]
        };
        let conv_start = if first_count > 0 {
            (((people as f64) / (first_count as f64)) * 10_000.0).round() / 100.0
        } else {
            0.0
        };
        let conv_prev = if idx == 0 {
            if people > 0 {
                100.0
            } else {
                0.0
            }
        } else if prev_people > 0 {
            (((people as f64) / (prev_people as f64)) * 10_000.0).round() / 100.0
        } else {
            0.0
        };
        let dropped_off = prev_people.saturating_sub(people);
        let median_ms = if idx == 0 || step_deltas[idx].is_empty() {
            Value::Null
        } else {
            let d = &mut step_deltas[idx];
            d.sort_unstable();
            json!(d[d.len() / 2])
        };
        steps_out.push(json!({
            "kind": step.kind,
            "name": step.name,
            "people": people,
            "conversionFromStart": conv_start,
            "conversionFromPrevious": conv_prev,
            "droppedOff": dropped_off,
            "medianMsFromPrevious": median_ms,
        }));
    }

    Ok((
        StatusCode::OK,
        Json(json!({
            "windowMs": window_ms,
            "steps": steps_out,
        })),
    )
        .into_response())
}

/// `POST /telemetry/rum/product-analytics/retention`
pub async fn rum_pa_retention(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let pa = prepare_pa(&st, &h, raw_body).await?;
    let period = pa
        .body
        .get("period")
        .and_then(Value::as_str)
        .filter(|p| matches!(*p, "day" | "week" | "month"))
        .unwrap_or("week");
    let tz_raw = pa
        .body
        .get("timeZone")
        .and_then(Value::as_str)
        .unwrap_or("UTC");
    let tz = validate_and_canonicalize_timezone(tz_raw).unwrap_or_else(|_| "UTC".to_string());

    let bucket_expr = match period {
        "day" => format!("toStartOfDay(time, '{}')", tz.replace('\'', "")),
        "month" => format!("toStartOfMonth(time, '{}')", tz.replace('\'', "")),
        _ => format!("toStartOfWeek(time, 1, '{}')", tz.replace('\'', "")),
    };

    let mut stmt = Statement::from_sql(format!(
        "SELECT {PERSON_KEY_EXPR} AS pkey, toString({bucket_expr}) AS periodKey, kind, name FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsEventV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, pa.project_id.clone());
    append_pa_app_filter(&mut stmt, &pa);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(pa.end));
    stmt.push_sql(" AND (identifiedUserKey != '' OR visitorId != '')");
    append_segment_filters(&mut stmt, pa.body.get("filters"))?;
    stmt.push_sql(" GROUP BY pkey, periodKey, kind, name ORDER BY periodKey ASC LIMIT 200000");

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;

    let start_ev = pa.body.get("startEvent").and_then(Value::as_object);
    let return_ev = pa.body.get("returnEvent").and_then(Value::as_object);
    let matches_ev = |ev: Option<&Map<String, Value>>, kind: &str, name: &str| -> bool {
        let Some(e) = ev else {
            return true;
        };
        let ek = e.get("kind").and_then(Value::as_str).unwrap_or("");
        let en = e.get("name").and_then(Value::as_str).unwrap_or("");
        (ek.is_empty() || ek == kind) && (ek == "session" || en.is_empty() || en == name)
    };

    let mut periods_set: BTreeMap<String, usize> = BTreeMap::new();
    let mut person_start_period: HashMap<String, String> = HashMap::new();
    let mut person_return_periods: HashMap<String, Vec<String>> = HashMap::new();

    for r in &rows {
        let Some(o) = r.as_object() else {
            continue;
        };
        let pkey = o.get("pkey").and_then(Value::as_str).unwrap_or("");
        let p_period = o.get("periodKey").and_then(Value::as_str).unwrap_or("");
        let kind = o.get("kind").and_then(Value::as_str).unwrap_or("");
        let name = o.get("name").and_then(Value::as_str).unwrap_or("");
        if pkey.is_empty() || p_period.is_empty() {
            continue;
        }
        periods_set.entry(p_period.to_string()).or_insert(0);
        if matches_ev(start_ev, kind, name) {
            let entry = person_start_period
                .entry(pkey.to_string())
                .or_insert_with(|| p_period.to_string());
            if p_period < entry.as_str() {
                *entry = p_period.to_string();
            }
        }
        if matches_ev(return_ev, kind, name) {
            person_return_periods
                .entry(pkey.to_string())
                .or_default()
                .push(p_period.to_string());
        }
    }

    let ordered_periods: Vec<String> = periods_set.keys().cloned().collect();
    let period_index: HashMap<String, usize> = ordered_periods
        .iter()
        .enumerate()
        .map(|(i, p)| (p.clone(), i))
        .collect();

    let mut cohort_members: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for (person, start_p) in &person_start_period {
        if let Some(&idx) = period_index.get(start_p) {
            cohort_members.entry(idx).or_default().push(person.clone());
        }
    }

    let total_periods = ordered_periods.len();
    let mut cohorts_out = Vec::with_capacity(cohort_members.len());
    for (c_idx, members) in cohort_members {
        let people = members.len() as u64;
        let max_offset = total_periods.saturating_sub(c_idx);
        let mut returning: Vec<Value> = Vec::with_capacity(max_offset);
        for offset in 0..max_offset {
            let target_period = &ordered_periods[c_idx + offset];
            let returned = members
                .iter()
                .filter(|m| {
                    person_return_periods
                        .get(*m)
                        .is_some_and(|ps| ps.iter().any(|p| p == target_period))
                })
                .count() as u64;
            returning.push(json!(returned));
        }
        cohorts_out.push(json!({
            "start": ordered_periods[c_idx],
            "people": people,
            "returning": returning,
        }));
    }

    Ok((
        StatusCode::OK,
        Json(json!({
            "period": period,
            "timeZone": tz,
            "cohorts": cohorts_out,
        })),
    )
        .into_response())
}
