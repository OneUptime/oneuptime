//! RUM Product Analytics endpoints (`/telemetry/rum/product-analytics/*`), using the
//! actual ClickHouse schemas (`RumProductAnalyticsEventV1`, `RumProductAnalyticsSessionV1`,
//! `RumProductAnalyticsUserV1`, `RumSessionV1`) with `visitorId` / `identifiedUserKey`
//! (never the non-existent `personKey` column on `RumProductAnalyticsEventV1`).

mod events_and_funnels;
mod overview_and_people;
mod question;

pub use events_and_funnels::{
    rum_pa_event_breakdown, rum_pa_event_names, rum_pa_event_properties, rum_pa_event_trend,
    rum_pa_funnel, rum_pa_retention,
};
pub use overview_and_people::{
    rum_pa_breakdown, rum_pa_people, rum_pa_person, rum_pa_summary, rum_pa_trend,
};

pub(super) use crate::caller::RequestCaller;
pub(super) use crate::session_replay::access::{
    ReplayApplication, ReplayReader, ASK_FOR_SESSION_REPLAY_IDENTITY,
    SESSION_REPLAY_LIST_PERMISSIONS,
};
pub(super) use crate::session_replay::body::{read_limit, read_object_id};
use crate::session_replay::kept_recordings;
pub(super) use crate::telemetry_api::{json_to_f64, json_to_i64, json_to_u64};
pub(super) use crate::{AnalyticsApiError, AnalyticsApiState};
pub(super) use axum::extract::State;
pub(super) use axum::http::StatusCode;
pub(super) use axum::response::{IntoResponse, Response};
pub(super) use axum::Json;
pub(super) use chrono::{DateTime, Duration as ChronoDuration, Utc};
pub(super) use ou_db_ch::{
    format_clickhouse_datetime64, parse_datetime_value, to_array_text,
    validate_and_canonicalize_timezone, ChParamType, ParamOptions, QuerySettings, Statement,
};
pub(super) use ou_model_hooks::rum_pages;
pub(super) use ou_model_hooks::rum_questions::{EventField, EventRef, SegmentFilter};
pub(super) use ou_wire::copy_safe_json_value;
pub(super) use serde_json::{json, Map, Value};
pub(super) use std::collections::{BTreeSet, HashMap};
pub(super) use std::sync::Arc;

/// ClickHouse expression computing canonical person key from folded `paUserKey` / `paVisitorId`.
pub(super) const FOLDED_PERSON_KEY_SQL: &str =
    "if(paUserKey != '', concat('u:', paUserKey), if(paVisitorId != '', concat('v:', paVisitorId), ''))";

pub(super) const DEFAULT_RETENTION_MONTHS: u64 = 13;
pub(super) const RETENTION_MONTHS_OPTIONS: &[u64] = &[3, 6, 13, 25];
pub(super) const PRODUCT_ANALYTICS_MAX_RANGE_DAYS: i64 = 400;
pub(super) const PRODUCT_ANALYTICS_WEEKLY_WINDOW_DAYS: i64 = 7;
pub(super) const PRODUCT_ANALYTICS_MONTHLY_WINDOW_DAYS: i64 = 30;
pub(super) const PRODUCT_ANALYTICS_BREAKDOWN_LIMIT: u32 = 50;
pub(super) const PRODUCT_ANALYTICS_EVENT_NAMES_LIMIT: usize = 200;
pub(super) const PRODUCT_ANALYTICS_PROPERTY_KEYS_LIMIT: usize = 50;
pub(super) const PRODUCT_ANALYTICS_FUNNEL_MAX_STARTS: usize = 100;
pub(super) const PRODUCT_ANALYTICS_FUNNEL_MAX_TIMES_PER_STEP: usize = 1000;
/// `SESSION_REPLAY_MAX_SESSION_MS` (4 hours): identity stitching scan padding on both edges.
pub(super) const IDENTITY_PAD_MS: i64 = 4 * 60 * 60 * 1000;

/// Session length buckets `[from_ms, to_ms)` matching `PRODUCT_ANALYTICS_SESSION_LENGTH_BUCKETS`.
pub(super) const SESSION_LENGTH_BUCKETS: &[(i64, Option<i64>)] = &[
    (0, Some(10_000)),
    (10_000, Some(30_000)),
    (30_000, Some(60_000)),
    (60_000, Some(180_000)),
    (180_000, Some(600_000)),
    (600_000, Some(1_800_000)),
    (1_800_000, None),
];

pub(super) fn retention_max_cohorts(period: &str) -> usize {
    match period {
        "day" => 32,
        "month" => 13,
        _ => 26,
    }
}

pub(super) fn push_dt64(stmt: &mut Statement, dt: DateTime<Utc>) {
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(dt));
}

/// Executes a parameterized ClickHouse `Statement` (which may carry `WITH TOTALS`) using
/// `FORMAT JSON` and returns `(data_rows, totals_row)`. Gracefully tolerates empty or
/// `JSONEachRow` mock responses in unit/router tests.
pub(super) async fn query_rows_and_totals(
    st: &AnalyticsApiState,
    mut stmt: Statement,
    settings: &QuerySettings,
) -> Result<(Vec<Value>, Option<Map<String, Value>>), AnalyticsApiError> {
    stmt.push_sql(&settings.to_sql_clause());
    stmt.push_sql(" FORMAT JSON");
    let text = st.client.execute_statement(&stmt, settings).await?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok((Vec::new(), None));
    }
    if let Ok(Value::Object(mut obj)) = serde_json::from_str::<Value>(trimmed) {
        if let Some(Value::Array(data)) = obj.remove("data") {
            let totals = obj.remove("totals").and_then(|v| match v {
                Value::Object(m) => Some(m),
                _ => None,
            });
            return Ok((data, totals));
        }
        return Ok((vec![Value::Object(obj)], None));
    }
    let mut rows = Vec::new();
    for line in trimmed.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Ok(val) = serde_json::from_str::<Value>(line) {
            rows.push(val);
        }
    }
    Ok((rows, None))
}

pub(super) fn has_path_spellings(text: &str) -> bool {
    text.bytes().any(|b| b == b'%' || b >= 0x80)
}

pub(super) fn path_spelling_sql(expr: &str) -> String {
    format!(
        "normalizeUTF8NFC(toValidUTF8(decodeURLComponent(replaceRegexpAll({expr}, '%([0-7][0-9A-Fa-f])', '%EF%BF%BF%\\\\1'))))"
    )
}

pub(super) fn has_path_spellings_sql(expr: &str) -> String {
    format!("(position({expr}, '%') > 0 OR length({expr}) != lengthUTF8({expr}))")
}

pub(super) fn path_spelling_key_sql(expr: &str) -> String {
    format!(
        "if({}, {}, {expr})",
        has_path_spellings_sql(expr),
        path_spelling_sql(expr)
    )
}

pub(super) fn append_same_path_condition(stmt: &mut Statement, expr: &str, value: &str) {
    stmt.push_sql("(");
    stmt.push_sql(expr);
    stmt.push_sql(" = ");
    stmt.push_text_param(value, ParamOptions::plain());
    if has_path_spellings(value) {
        stmt.push_sql(&format!(
            " OR ({} AND {} = normalizeUTF8NFC(toValidUTF8(decodeURLComponent(replaceRegexpAll(",
            has_path_spellings_sql(expr),
            path_spelling_sql(expr),
        ));
        stmt.push_text_param(value, ParamOptions::plain());
        stmt.push_sql(", '%([0-7][0-9A-Fa-f])', '%EF%BF%BF%\\\\1')))))");
    }
    stmt.push_sql(")");
}

/// ClickHouse expression matching `productAnalyticsPageOfUrlSql` in `RumProductAnalyticsSession.ts`.
pub(super) fn product_analytics_page_of_url_sql(url: &str) -> String {
    let fragment = format!("fragment({url})");
    let route = format!(
        "splitByChar('?', multiIf(startsWith({fragment}, '/'), {fragment}, startsWith({fragment}, '!/'), substring({fragment}, 2), ''))[1]"
    );
    let path = format!("path({url})");
    format!(
        "if({route} = '', {path}, concat(if(endsWith({path}, '/'), substring({path}, 1, length({path}) - 1), {path}), {route}))"
    )
}

pub(super) fn pages_of_urls_sql(pages_expr: &str) -> String {
    format!(
        "arrayMap(paUrl -> {}, {pages_expr})",
        product_analytics_page_of_url_sql("paUrl")
    )
}

pub(super) fn normalize_pa_page(raw: &str) -> String {
    rum_pages::page(raw)
}

pub(super) fn append_event_ref_condition(stmt: &mut Statement, event: &EventRef) {
    stmt.push_sql("kind = ");
    stmt.push_text_param(event.kind, ParamOptions::plain());
    stmt.push_sql(" AND ");
    if event.kind == "page" {
        append_same_path_condition(stmt, "name", &event.name);
    } else {
        stmt.push_sql("name = ");
        stmt.push_text_param(&event.name, ParamOptions::plain());
    }
}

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

/// One product analytics request: who asks, the application they ask about and may read, and the
/// time it covers.
pub(super) struct PaScope {
    reader: ReplayReader,
    application: ReplayApplication,
    project_id: String,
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
        .map_err(|_| AnalyticsApiError::BadData(format!("{key} must be an ISO-8601 timestamp")))
}

/// Lets in a caller who may list the sessions of the application the request names
/// (`readProductAnalyticsRequest`): the same people whose visits these reads count.
pub(super) async fn prepare_pa(
    st: &AnalyticsApiState,
    headers: &RequestCaller,
    raw_body: Value,
) -> Result<PaScope, AnalyticsApiError> {
    let reader =
        ReplayReader::admit(st, headers, &raw_body, SESSION_REPLAY_LIST_PERMISSIONS).await?;
    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();
    let application = reader
        .application(
            st,
            &read_object_id(&body, "rumApplicationId")?,
            SESSION_REPLAY_LIST_PERMISSIONS,
        )
        .await?;
    let retention_months =
        normalize_retention_months(application.product_analytics_retention_in_months);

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
        project_id: reader.project_id().to_string(),
        reader,
        application,
        retention_months,
        body,
        start,
        end,
    })
}

pub(super) fn append_pa_app_filter(stmt: &mut Statement, pa: &PaScope) {
    stmt.push_sql(" AND rumApplicationId = ");
    stmt.push_param(ChParamType::String, pa.application.id.clone());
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

/// The column of the events `field` is read from.
pub(super) fn push_event_field(stmt: &mut Statement, field: &EventField) {
    let (column, key) = match field {
        EventField::DeviceType => ("toString(deviceType)", None),
        EventField::Browser => ("toString(browserName)", None),
        EventField::OperatingSystem => ("toString(osName)", None),
        EventField::Country => ("toString(countryCode)", None),
        EventField::AppVersion => ("toString(appVersion)", None),
        EventField::Page => ("page", None),
        EventField::Property(key) => ("properties", Some(key)),
        EventField::UserProperty(key) => ("userProperties", Some(key)),
    };
    stmt.push_sql(column);
    if let Some(key) = key {
        stmt.push_sql("[");
        stmt.push_text_param(key, ParamOptions::plain());
        stmt.push_sql("]");
    }
}

pub(super) fn append_segment(stmt: &mut Statement, filters: &[SegmentFilter]) {
    for filter in filters {
        stmt.push_sql(" AND ");
        if filter.field == EventField::Page {
            append_same_path_condition(stmt, "page", &filter.value);
            continue;
        }
        push_event_field(stmt, &filter.field);
        stmt.push_sql(" = ");
        stmt.push_text_param(&filter.value, ParamOptions::plain());
    }
}
