//! RUM Product Analytics endpoints (`/telemetry/rum/product-analytics/*`), using the
//! actual ClickHouse schemas (`RumProductAnalyticsEventV1`, `RumProductAnalyticsSessionV1`,
//! `RumProductAnalyticsUserV1`, `RumSessionV1`) with `visitorId` / `identifiedUserKey`
//! (never the non-existent `personKey` column on `RumProductAnalyticsEventV1`).

mod events_and_funnels;
mod overview_and_people;

pub use events_and_funnels::{
    rum_pa_event_breakdown, rum_pa_event_names, rum_pa_event_properties, rum_pa_event_trend,
    rum_pa_funnel, rum_pa_retention,
};
pub use overview_and_people::{
    rum_pa_breakdown, rum_pa_people, rum_pa_person, rum_pa_summary, rum_pa_trend,
};

pub(super) use crate::caller::RequestCaller;
pub(super) use crate::scope::{held_permissions_for_caller, CallerContext, TelemetryServiceFilter};
pub(super) use crate::telemetry_api::{
    authorize_guarded_caller, extract_opt_string_vec, json_to_f64, json_to_i64, json_to_u64,
    validate_attribute_key,
};
pub(super) use crate::{AnalyticsApiError, AnalyticsApiState};
pub(super) use axum::extract::State;
pub(super) use axum::http::StatusCode;
pub(super) use axum::response::{IntoResponse, Response};
pub(super) use axum::Json;
pub(super) use chrono::{DateTime, Duration as ChronoDuration, Utc};
pub(super) use ou_db_ch::{
    format_clickhouse_datetime, parse_datetime_value, to_array_text,
    validate_and_canonicalize_timezone, ChParamType, ParamOptions, QuerySettings, Statement,
};
pub(super) use ou_db_pg::{PermissionScope, PlanType};
pub(super) use ou_wire::{copy_safe_json_value, ExceptionCode};
pub(super) use serde_json::{json, Map, Value};
pub(super) use std::collections::{BTreeMap, BTreeSet, HashMap};
pub(super) use std::sync::Arc;
pub(super) use uuid::Uuid;

/// ClickHouse expression computing canonical person key on `RumProductAnalyticsEventV1`
/// and `RumProductAnalyticsSessionV1` (matching `RumProductAnalyticsUserV1_mv`).
pub(super) const PERSON_KEY_EXPR: &str =
    "if(identifiedUserKey != '', concat('u:', identifiedUserKey), concat('v:', visitorId))";

pub(super) const DEFAULT_RETENTION_MONTHS: u64 = 13;
pub(super) const RETENTION_MONTHS_OPTIONS: &[u64] = &[3, 6, 13, 25];
pub(super) const PRODUCT_ANALYTICS_MAX_RANGE_DAYS: i64 = 400;
pub(super) const PRODUCT_ANALYTICS_SEARCH_MAX_LENGTH: usize = 128;

/// Narrower permissions required to read `identifiedUserLabel` (`SESSION_REPLAY_IDENTITY_PERMISSIONS`).
pub(super) const SESSION_REPLAY_IDENTITY_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "RumAdmin",
    "ReadRumSessionReplayIdentity",
];

pub(super) fn normalize_retention_months(value: Option<i32>) -> u64 {
    value
        .and_then(|v| u64::try_from(v).ok())
        .filter(|m| RETENTION_MONTHS_OPTIONS.contains(m))
        .unwrap_or(DEFAULT_RETENTION_MONTHS)
}

pub(super) fn product_analytics_max_range_days(retention_months: u64) -> i64 {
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
pub(super) fn assert_session_replay_plan(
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

pub(super) struct PaScope {
    caller: CallerContext,
    project_id: String,
    rum_application_id: String,
    service_filter: TelemetryServiceFilter,
    retention_months: u64,
    body: Map<String, Value>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
}

pub(super) fn read_optional_pa_time(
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

pub(super) async fn prepare_pa(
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

pub(super) fn append_pa_app_filter(stmt: &mut Statement, pa: &PaScope) {
    pa.service_filter
        .append_to_statement(stmt, "rumApplicationId");
    stmt.push_sql(" AND rumApplicationId = ");
    stmt.push_param(ChParamType::String, pa.rum_application_id.clone());
}

/// Evaluates whether the caller may read raw `identifiedUserLabel` values for
/// `pa.rum_application_id` (`canReadIdentifiedUserLabel` in `TelemetryAPI.ts:7317-7340`),
/// honoring table-wide blocks, label-scoped blocks, label-scoped grants, and Owned grants.
pub(super) async fn can_read_identified_user_label(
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

pub(super) async fn fetch_identified_user_labels(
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

pub(super) fn append_event_ref_filter(stmt: &mut Statement, event: &Map<String, Value>) {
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

pub(super) fn field_ref_column_expr(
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

pub(super) fn append_segment_filters(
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
