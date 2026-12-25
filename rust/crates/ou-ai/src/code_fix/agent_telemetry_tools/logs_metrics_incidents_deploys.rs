//! Log search, metric query, incident lookup, and recent-deploy tools.

use super::super::telemetry_scope::{CodeAgentScope, ScopedService};
use super::exceptions_and_traces::*;
use super::*;
use crate::change_impact::{ChangeImpactVerdict, ChangeWindowStats, NewExceptionType};
use crate::code_task::present::utf16_len;
use crate::production_review::repository_profile::read_new_exception_types;
use crate::recent_changes::{
    check_impact, describe_change_event_fields, describe_impact, group_recorded_changes,
    ChangeFields, ChangeTelemetry, RecordedChange, IMPACT_CHECK_BUDGET, MAX_CHANGES_READ,
    MAX_LISTED_CHANGES,
};
use crate::redaction::{RedactionOptions, ToolResultSerializer};
use crate::toolbox::ClickHouseQueryClient;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_db_pg::read_audience::ReadAudience;
use ou_db_pg::{escape_like_literal, PgService};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

// ----------------------------------------------------------------------------
// Tool 4: search_logs
// ----------------------------------------------------------------------------

pub(super) fn prepare_search_logs(
    args: &Map<String, Value>,
    scope: &CodeAgentScope,
) -> Result<PreparedTelemetryRead, String> {
    let service = pick_scoped_service(args, scope)?;
    let args = args.clone();
    let project_id = scope.project_id;
    Ok(Box::new(move |stores| {
        Box::pin(async move { run_search_logs(&stores, project_id, &service, &args).await })
    }))
}

pub(super) async fn run_search_logs(
    stores: &TelemetryToolStores,
    project_id: Uuid,
    service: &ScopedService,
    args: &Map<String, Value>,
) -> Result<CodeAgentTelemetryToolOutput, String> {
    let clickhouse = require_clickhouse(stores)?;
    let (start_time, end_time) = match parse_time_range(args, 1, 30) {
        Ok(window) => window,
        Err(message) => {
            return Ok(tool_error_for_service("search_logs", service, &message));
        }
    };
    let limit = arg_number(args, "limit", 25, 1, 50);

    let mut conds = vec![
        format!("projectId = '{project_id}'"),
        format!("primaryEntityId = '{}'", service.id),
        format!(
            "time >= parseDateTime64BestEffort('{}')",
            clickhouse_time(start_time)
        ),
        format!(
            "time <= parseDateTime64BestEffort('{}')",
            clickhouse_time(end_time)
        ),
    ];
    let severities = arg_string_array(args, "severityTexts");
    if !severities.is_empty() {
        let quoted: Vec<String> = severities
            .iter()
            .map(|sev| format!("'{}'", ch_escape(sev.trim())))
            .collect();
        conds.push(format!("severityText IN ({})", quoted.join(", ")));
    }
    if let Some(body) = arg_string(args, "bodySearchText") {
        conds.push(format!(
            "positionCaseInsensitive(body, '{}') > 0",
            ch_escape(body)
        ));
    }
    if let Some(trace_id) = arg_string(args, "traceId") {
        conds.push(format!("traceId = '{}'", ch_escape(trace_id)));
    }

    let sql = format!(
        "SELECT time, severityText, traceId, spanId, body \
         FROM LogItemV3 \
         WHERE {} \
         ORDER BY time DESC \
         LIMIT {limit}",
        conds.join(" AND ")
    );
    let raw_rows = clickhouse.query_json_rows(&sql).await?;
    let rows: Vec<Vec<(String, Value)>> = raw_rows
        .iter()
        .map(|row| {
            vec![
                (
                    "time".to_string(),
                    row.get("time").cloned().unwrap_or(Value::Null),
                ),
                (
                    "severity".to_string(),
                    row.get("severityText").cloned().unwrap_or(Value::Null),
                ),
                (
                    "traceId".to_string(),
                    row.get("traceId").cloned().unwrap_or(Value::Null),
                ),
                (
                    "body".to_string(),
                    row.get("body").cloned().unwrap_or(Value::Null),
                ),
            ]
        })
        .collect();

    let serialized = ToolResultSerializer::serialize_rows(&rows, None, RedactionOptions::default());
    let base_label = format!("Logs ({} lines)", serialized.row_count);
    Ok(CodeAgentTelemetryToolOutput {
        text: format!(
            "Service {} ({}):\n{}",
            json_quoted(&service.name),
            service.id,
            serialized.text
        ),
        row_count: serialized.row_count,
        citation_label: format!("{base_label} \u{00b7} {}", service.name),
        is_truncated: serialized.is_truncated,
    })
}

// ----------------------------------------------------------------------------
// Tool 5: query_metrics
// ----------------------------------------------------------------------------

pub(super) fn prepare_query_metrics(
    args: &Map<String, Value>,
    scope: &CodeAgentScope,
) -> Result<PreparedTelemetryRead, String> {
    let service = pick_scoped_service(args, scope)?;
    let metric_name = arg_string(args, "metricName").map(ToString::to_string);
    let name_search = arg_string(args, "nameSearch").map(ToString::to_string);
    let args = args.clone();
    let scope = scope.clone();

    if let Some(metric_name) = metric_name {
        return Ok(Box::new(move |stores| {
            Box::pin(async move {
                run_query_metric_values(&stores, scope.project_id, &service, &metric_name, &args)
                    .await
            })
        }));
    }

    Ok(Box::new(move |stores| {
        Box::pin(async move {
            run_list_service_metric_names(&stores, &scope, &service, name_search.as_deref()).await
        })
    }))
}

pub(super) async fn run_list_service_metric_names(
    stores: &TelemetryToolStores,
    scope: &CodeAgentScope,
    service: &ScopedService,
    name_search: Option<&str>,
) -> Result<CodeAgentTelemetryToolOutput, String> {
    let pool = require_pool(stores)?;
    let pattern = name_search.map(|search| format!("%{}%", escape_like_literal(search)));
    let raw_rows = sqlx::query(
        r#"SELECT m."_id", m."name", m."unit"
           FROM "MetricType" m
           WHERE m."projectId" = $1
             AND m."deletedAt" IS NULL
             AND EXISTS (
               SELECT 1 FROM "MetricTypeService" j
               WHERE j."metricTypeId" = m."_id" AND j."serviceId" = $2
             )
             AND ($3::text IS NULL OR CAST(m."name" AS TEXT) ILIKE $3 ESCAPE '\')
           ORDER BY m."name" ASC
           LIMIT $4"#,
    )
    .bind(scope.project_id)
    .bind(service.id)
    .bind(pattern)
    .bind(MAX_METRIC_NAMES)
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?;

    let raw_ids: Vec<Uuid> = raw_rows
        .iter()
        .filter_map(|row| row.try_get::<Uuid, _>("_id").ok())
        .collect();
    let allowed = filter_ids_for_audience(
        stores.db.as_ref(),
        scope.read_audience.as_ref(),
        "MetricType",
        &raw_ids,
    )
    .await?;

    let rows: Vec<Vec<(String, Value)>> = raw_rows
        .iter()
        .filter_map(|row| {
            let id: Uuid = row.try_get("_id").ok()?;
            if !allowed.contains(&id) {
                return None;
            }
            let name = row.try_get::<Option<String>, _>("name").ok().flatten()?;
            let unit = row
                .try_get::<Option<String>, _>("unit")
                .ok()
                .flatten()
                .filter(|u| !u.is_empty());
            Some(vec![
                ("name".to_string(), json!(name)),
                ("unit".to_string(), json!(unit)),
            ])
        })
        .collect();

    let count = rows.len();
    let serialized = ToolResultSerializer::serialize_rows(&rows, None, RedactionOptions::default());
    Ok(serialized_output(
        serialized,
        format!(
            "Metric names of {} ({count} found)",
            json_quoted(&service.name)
        ),
        Some(format!(
            "Metrics {} ({}) reports - pass one as metricName:",
            json_quoted(&service.name),
            service.id
        )),
    ))
}

pub(super) fn read_metric_attributes(
    args: &Map<String, Value>,
) -> Result<Vec<(String, String)>, String> {
    let Some(raw) = args.get("attributes") else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let Some(map) = raw.as_object() else {
        return Err(
            "attributes must be an object of attribute keys and values, e.g. {\"state\": \"idle\"}."
                .to_string(),
        );
    };
    let mut pairs: Vec<(String, String)> = Vec::new();
    for (raw_key, raw_val) in map {
        let key = raw_key.trim();
        if key.is_empty() {
            continue;
        }
        if key.len() > MAX_ATTRIBUTE_KEY_LENGTH {
            return Err(format!(
                "Attribute key \"{}…\" is longer than {MAX_ATTRIBUTE_KEY_LENGTH} characters.",
                crate::code_task::present::utf16_prefix(key, 40)
            ));
        }
        let val = match raw_val {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            _ => {
                return Err(format!(
                    "Attribute value for \"{key}\" must be a string, number, or boolean."
                ));
            }
        };
        if val.len() > MAX_ATTRIBUTE_VALUE_LENGTH {
            return Err(format!(
                "Attribute value for \"{key}\" is longer than {MAX_ATTRIBUTE_VALUE_LENGTH} characters."
            ));
        }
        pairs.push((key.to_string(), val));
    }
    if pairs.len() > MAX_ATTRIBUTE_FILTERS {
        return Err(format!(
            "Pass at most {MAX_ATTRIBUTE_FILTERS} attribute filters."
        ));
    }
    Ok(pairs)
}

pub(super) fn read_metric_group_by(args: &Map<String, Value>) -> Result<Vec<String>, String> {
    let Some(raw) = args.get("groupBy") else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let Some(arr) = raw.as_array() else {
        return Err("groupBy must be an array of attribute keys.".to_string());
    };
    let mut keys: Vec<String> = Vec::new();
    for item in arr {
        let Some(text) = item.as_str() else {
            return Err("Each groupBy key must be a string.".to_string());
        };
        let key = text.trim();
        if key.is_empty() {
            continue;
        }
        if key.len() > MAX_ATTRIBUTE_KEY_LENGTH {
            return Err(format!(
                "Attribute key \"{}…\" is longer than {MAX_ATTRIBUTE_KEY_LENGTH} characters.",
                crate::code_task::present::utf16_prefix(key, 40)
            ));
        }
        if !keys.iter().any(|existing| existing == key) {
            keys.push(key.to_string());
        }
    }
    if keys.len() > MAX_GROUP_BY_KEYS {
        return Err(format!(
            "groupBy accepts at most {MAX_GROUP_BY_KEYS} attribute keys."
        ));
    }
    Ok(keys)
}

pub(super) async fn run_query_metric_values(
    stores: &TelemetryToolStores,
    project_id: Uuid,
    service: &ScopedService,
    metric_name: &str,
    args: &Map<String, Value>,
) -> Result<CodeAgentTelemetryToolOutput, String> {
    let clickhouse = require_clickhouse(stores)?;
    let (start_time, end_time) = match parse_time_range(args, 24, 30) {
        Ok(window) => window,
        Err(message) => return Ok(tool_error_for_service("query_metrics", service, &message)),
    };
    let attributes = match read_metric_attributes(args) {
        Ok(attrs) => attrs,
        Err(message) => return Ok(tool_error_for_service("query_metrics", service, &message)),
    };
    let group_by = match read_metric_group_by(args) {
        Ok(keys) => keys,
        Err(message) => return Ok(tool_error_for_service("query_metrics", service, &message)),
    };

    let agg_name = arg_string(args, "aggregationType").unwrap_or("Avg");
    let agg_sql = match agg_name {
        "Avg" => "avg(value)",
        "Max" => "max(value)",
        "Min" => "min(value)",
        "Sum" => "sum(value)",
        "Count" => "count()",
        "P50" => "quantile(0.50)(value)",
        "P75" => "quantile(0.75)(value)",
        "P90" => "quantile(0.90)(value)",
        "P95" => "quantile(0.95)(value)",
        "P99" => "quantile(0.99)(value)",
        other => {
            return Ok(tool_error_for_service(
                "query_metrics",
                service,
                &format!("Invalid aggregationType: {other}"),
            ));
        }
    };

    let mut conds = vec![
        format!("projectId = '{project_id}'"),
        format!("primaryEntityId = '{}'", service.id),
        format!("name = '{}'", ch_escape(metric_name)),
        format!(
            "time >= parseDateTime64BestEffort('{}')",
            clickhouse_time(start_time)
        ),
        format!(
            "time <= parseDateTime64BestEffort('{}')",
            clickhouse_time(end_time)
        ),
    ];
    for (key, value) in &attributes {
        conds.push(format!(
            "attributes['{}'] = '{}'",
            ch_escape(key),
            ch_escape(value)
        ));
    }

    let sql = if group_by.is_empty() {
        format!(
            "SELECT {agg_sql} AS aggVal, count() AS sampleCount, min(value) AS minVal, max(value) AS maxVal \
             FROM MetricItemV3 \
             WHERE {} \
             HAVING sampleCount > 0",
            conds.join(" AND ")
        )
    } else {
        let select_keys: Vec<String> = group_by
            .iter()
            .enumerate()
            .map(|(i, key)| format!("attributes['{}'] AS g{i}", ch_escape(key)))
            .collect();
        let group_aliases: Vec<String> = (0..group_by.len()).map(|i| format!("g{i}")).collect();
        format!(
            "SELECT {}, {agg_sql} AS aggVal, count() AS sampleCount, min(value) AS minVal, max(value) AS maxVal \
             FROM MetricItemV3 \
             WHERE {} \
             GROUP BY {} \
             ORDER BY aggVal DESC \
             LIMIT {MAX_METRIC_SERIES}",
            select_keys.join(", "),
            conds.join(" AND "),
            group_aliases.join(", ")
        )
    };

    let raw_rows = clickhouse.query_json_rows(&sql).await?;
    let rows: Vec<Vec<(String, Value)>> = raw_rows
        .iter()
        .map(|row| {
            let mut fields = vec![("metric".to_string(), json!(metric_name))];
            for (i, key) in group_by.iter().enumerate() {
                let alias = format!("g{i}");
                fields.push((
                    key.clone(),
                    json!(row.get(&alias).and_then(Value::as_str).unwrap_or_default()),
                ));
            }
            fields.push((
                agg_name.to_lowercase(),
                json!(round_two(json_number_as_f64(row.get("aggVal")))),
            ));
            fields.push((
                "min".to_string(),
                json!(round_two(json_number_as_f64(row.get("minVal")))),
            ));
            fields.push((
                "max".to_string(),
                json!(round_two(json_number_as_f64(row.get("maxVal")))),
            ));
            fields.push((
                "samples".to_string(),
                json!(json_number_as_u64(row.get("sampleCount"))),
            ));
            fields
        })
        .collect();

    let serialized = ToolResultSerializer::serialize_rows(&rows, None, RedactionOptions::default());
    let base_label = format!("Metric {metric_name} ({agg_name})");
    Ok(CodeAgentTelemetryToolOutput {
        text: format!(
            "Service {} ({}):\n{}",
            json_quoted(&service.name),
            service.id,
            serialized.text
        ),
        row_count: serialized.row_count,
        citation_label: format!("{base_label} \u{00b7} {}", service.name),
        is_truncated: serialized.is_truncated,
    })
}

// ----------------------------------------------------------------------------
// Tool 6: find_production_incidents
// ----------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(super) struct IncidentRecordRow {
    pub(super) id: Uuid,
    pub(super) title: String,
    pub(super) root_cause: Option<String>,
    pub(super) remediation_notes: Option<String>,
    pub(super) postmortem_note: Option<String>,
    pub(super) incident_number: Option<i64>,
    pub(super) incident_number_with_prefix: Option<String>,
    pub(super) created_at: DateTime<Utc>,
    pub(super) state_name: Option<String>,
    pub(super) severity_name: Option<String>,
    pub(super) service_ids: Vec<Uuid>,
}

pub(super) fn prepare_find_production_incidents(
    args: &Map<String, Value>,
    scope: &CodeAgentScope,
) -> Result<PreparedTelemetryRead, String> {
    let paths = read_paths(args)?;
    let search_text = arg_string(args, "searchText").map(ToString::to_string);
    if search_text
        .as_deref()
        .is_some_and(|text| utf16_len(text) > 200)
    {
        return Err("searchText is too long.".to_string());
    }
    let days = arg_number(
        args,
        "days",
        DEFAULT_INCIDENT_WINDOW_DAYS,
        1,
        MAX_INCIDENT_WINDOW_DAYS,
    );
    let limit = usize::try_from(arg_number(args, "limit", 5, 1, 10)).unwrap_or(5);
    let scope = scope.clone();

    Ok(Box::new(move |stores| {
        Box::pin(async move {
            run_find_production_incidents(
                &stores,
                &scope,
                &paths,
                search_text.as_deref(),
                days,
                limit,
            )
            .await
        })
    }))
}

pub(super) async fn read_non_private_incidents(
    pool: &PgPool,
    db: Option<&Arc<PgService>>,
    audience: Option<&ReadAudience>,
    project_id: Uuid,
    since: DateTime<Utc>,
    filter_service_ids: Option<&[Uuid]>,
    filter_incident_ids: Option<&[Uuid]>,
) -> Result<Vec<IncidentRecordRow>, String> {
    let rows = if let Some(service_ids) = filter_service_ids {
        if service_ids.is_empty() {
            return Ok(Vec::new());
        }
        sqlx::query(
            r#"SELECT i."_id", i."title", i."rootCause", i."remediationNotes", i."postmortemNote",
                      i."incidentNumber", i."incidentNumberWithPrefix", i."createdAt",
                      st."name" AS "stateName", sev."name" AS "severityName",
                      ARRAY(SELECT s."serviceId" FROM "IncidentService" s WHERE s."incidentId" = i."_id") AS "serviceIds"
               FROM "Incident" i
               LEFT JOIN "IncidentState" st ON st."_id" = i."currentIncidentStateId"
               LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId"
               WHERE i."projectId" = $1
                 AND i."deletedAt" IS NULL
                 AND i."createdAt" >= $2
                 AND (i."isPrivate" IS NULL OR i."isPrivate" = FALSE)
                 AND EXISTS (SELECT 1 FROM "IncidentService" s
                             WHERE s."incidentId" = i."_id" AND s."serviceId" = ANY($3))
               ORDER BY i."createdAt" DESC
               LIMIT $4"#,
        )
        .bind(project_id)
        .bind(since)
        .bind(service_ids)
        .bind(MAX_INCIDENTS_READ)
        .fetch_all(pool)
        .await
        .map_err(|error| error.to_string())?
    } else if let Some(incident_ids) = filter_incident_ids {
        if incident_ids.is_empty() {
            return Ok(Vec::new());
        }
        sqlx::query(
            r#"SELECT i."_id", i."title", i."rootCause", i."remediationNotes", i."postmortemNote",
                      i."incidentNumber", i."incidentNumberWithPrefix", i."createdAt",
                      st."name" AS "stateName", sev."name" AS "severityName",
                      ARRAY(SELECT s."serviceId" FROM "IncidentService" s WHERE s."incidentId" = i."_id") AS "serviceIds"
               FROM "Incident" i
               LEFT JOIN "IncidentState" st ON st."_id" = i."currentIncidentStateId"
               LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId"
               WHERE i."projectId" = $1
                 AND i."deletedAt" IS NULL
                 AND i."createdAt" >= $2
                 AND (i."isPrivate" IS NULL OR i."isPrivate" = FALSE)
                 AND i."_id" = ANY($3)
               ORDER BY i."createdAt" DESC
               LIMIT $4"#,
        )
        .bind(project_id)
        .bind(since)
        .bind(incident_ids)
        .bind(MAX_INCIDENTS_READ)
        .fetch_all(pool)
        .await
        .map_err(|error| error.to_string())?
    } else {
        return Ok(Vec::new());
    };

    let raw_ids: Vec<Uuid> = rows
        .iter()
        .filter_map(|row| row.try_get::<Uuid, _>("_id").ok())
        .collect();
    let allowed = filter_ids_for_audience(db, audience, "Incident", &raw_ids).await?;

    let mut out = Vec::new();
    for row in rows {
        let id: Uuid = row.try_get("_id").map_err(|e| e.to_string())?;
        if !allowed.contains(&id) {
            continue;
        }
        let created_at: DateTime<Utc> = row
            .try_get("createdAt")
            .unwrap_or(DateTime::<Utc>::UNIX_EPOCH);
        let incident_number = row
            .try_get::<Option<i64>, _>("incidentNumber")
            .ok()
            .flatten()
            .or_else(|| {
                row.try_get::<Option<i32>, _>("incidentNumber")
                    .ok()
                    .flatten()
                    .map(i64::from)
            });
        out.push(IncidentRecordRow {
            id,
            title: row
                .try_get::<Option<String>, _>("title")
                .ok()
                .flatten()
                .unwrap_or_default(),
            root_cause: row
                .try_get::<Option<String>, _>("rootCause")
                .ok()
                .flatten()
                .filter(|v| !v.is_empty()),
            remediation_notes: row
                .try_get::<Option<String>, _>("remediationNotes")
                .ok()
                .flatten()
                .filter(|v| !v.is_empty()),
            postmortem_note: row
                .try_get::<Option<String>, _>("postmortemNote")
                .ok()
                .flatten()
                .filter(|v| !v.is_empty()),
            incident_number,
            incident_number_with_prefix: row
                .try_get::<Option<String>, _>("incidentNumberWithPrefix")
                .ok()
                .flatten()
                .filter(|v| !v.is_empty()),
            created_at,
            state_name: row
                .try_get::<Option<String>, _>("stateName")
                .ok()
                .flatten()
                .filter(|v| !v.is_empty()),
            severity_name: row
                .try_get::<Option<String>, _>("severityName")
                .ok()
                .flatten()
                .filter(|v| !v.is_empty()),
            service_ids: row
                .try_get::<Vec<Uuid>, _>("serviceIds")
                .unwrap_or_default(),
        });
    }
    Ok(out)
}

pub(super) async fn run_find_production_incidents(
    stores: &TelemetryToolStores,
    scope: &CodeAgentScope,
    paths: &[String],
    search_text: Option<&str>,
    days: i64,
    limit: usize,
) -> Result<CodeAgentTelemetryToolOutput, String> {
    let pool = require_pool(stores)?;
    let since = Utc::now() - ChronoDuration::days(days);

    // Search terms: each path, its basename, and searchText, lowercased and deduplicated.
    let mut terms: Vec<String> = Vec::new();
    for raw in paths
        .iter()
        .map(String::as_str)
        .chain(paths.iter().map(|p| basename_of(p)))
        .chain(search_text)
    {
        let lowered = raw.to_lowercase();
        if !lowered.is_empty() && !terms.contains(&lowered) {
            terms.push(lowered);
        }
    }

    // Code-fix runs opened in this repository for an incident.
    let fix_incident_ids: Vec<Uuid> = sqlx::query_scalar::<_, Option<Uuid>>(
        r#"SELECT "triggeredByIncidentId"
           FROM "AIRun"
           WHERE "projectId" = $1
             AND "runType" = 'CodeFix'
             AND "codeRepositoryId" = $2
             AND "triggeredByIncidentId" IS NOT NULL
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $3"#,
    )
    .bind(scope.project_id)
    .bind(scope.code_repository_id)
    .bind(MAX_FIX_RUNS_READ)
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?
    .into_iter()
    .flatten()
    .collect();
    let fixed_set: HashSet<Uuid> = fix_incident_ids.iter().copied().collect();
    let unique_fixed_ids: Vec<Uuid> = fixed_set.iter().copied().collect();
    let scope_service_ids: Vec<Uuid> = scope.services.iter().map(|s| s.id).collect();

    let (by_service, by_fix) = tokio::try_join!(
        read_non_private_incidents(
            pool,
            stores.db.as_ref(),
            scope.read_audience.as_ref(),
            scope.project_id,
            since,
            Some(&scope_service_ids),
            None,
        ),
        read_non_private_incidents(
            pool,
            stores.db.as_ref(),
            scope.read_audience.as_ref(),
            scope.project_id,
            since,
            None,
            Some(&unique_fixed_ids),
        ),
    )?;

    let mut linked: HashMap<Uuid, (IncidentRecordRow, String)> = HashMap::new();
    for incident in by_service.into_iter().chain(by_fix) {
        if linked.contains_key(&incident.id) {
            continue;
        }
        // Only the repository's own services are named, never another's.
        let affected: Vec<String> = incident
            .service_ids
            .iter()
            .filter_map(|sid| service_name_of(scope, *sid))
            .collect();
        let mut reasons: Vec<String> = Vec::new();
        if !affected.is_empty() {
            reasons.push(format!("affected {}", affected.join(", ")));
        }
        if fixed_set.contains(&incident.id) {
            reasons.push("a OneUptime fix in this repository was opened for it".to_string());
        }
        let linked_by = if reasons.is_empty() {
            "affected a service of this repository".to_string()
        } else {
            reasons.join("; ")
        };
        linked.insert(incident.id, (incident, linked_by));
    }

    let mut ordered: Vec<(IncidentRecordRow, String)> = linked.into_values().collect();
    ordered.sort_by_key(|(a, _)| Reverse(a.created_at));

    let mut rows: Vec<Vec<(String, Value)>> = Vec::new();
    for (incident, linked_by) in ordered {
        if rows.len() >= limit {
            break;
        }
        let mut mentions: Vec<String> = Vec::new();
        if !terms.is_empty() {
            let fields: [(&str, Option<&str>); 4] = [
                ("title", Some(incident.title.as_str())),
                ("rootCause", incident.root_cause.as_deref()),
                ("remediationNotes", incident.remediation_notes.as_deref()),
                ("postmortemNote", incident.postmortem_note.as_deref()),
            ];
            for (field_name, field_value) in fields {
                let lowered = field_value.unwrap_or_default().to_lowercase();
                if let Some(found) = terms.iter().find(|term| lowered.contains(term.as_str())) {
                    mentions.push(format!("{field_name} mentions {found}"));
                }
            }
            if mentions.is_empty() {
                continue;
            }
        }

        let number_label = incident
            .incident_number_with_prefix
            .clone()
            .or_else(|| incident.incident_number.map(|n| format!("#{n}")));
        rows.push(vec![
            ("incident".to_string(), json!(number_label)),
            ("incidentId".to_string(), json!(incident.id.to_string())),
            (
                "title".to_string(),
                json!(bounded_quoted_line(&incident.title, 200)),
            ),
            ("state".to_string(), json!(incident.state_name)),
            ("severity".to_string(), json!(incident.severity_name)),
            (
                "declaredAt".to_string(),
                json!(incident
                    .created_at
                    .to_rfc3339_opts(SecondsFormat::Millis, true)),
            ),
            ("linkedBy".to_string(), json!(linked_by)),
            (
                "mentions".to_string(),
                if mentions.is_empty() {
                    Value::Null
                } else {
                    json!(mentions.join("; "))
                },
            ),
            (
                "rootCause".to_string(),
                json!(incident.root_cause.as_deref().map(|v| bounded_line(v, 800))),
            ),
            (
                "remediationNotes".to_string(),
                json!(incident
                    .remediation_notes
                    .as_deref()
                    .map(|v| bounded_line(v, 400))),
            ),
            (
                "postmortemNote".to_string(),
                json!(incident
                    .postmortem_note
                    .as_deref()
                    .map(|v| bounded_line(v, 800))),
            ),
        ]);
    }

    let about = if !terms.is_empty() {
        let mut display: Vec<&str> = paths.iter().map(String::as_str).collect();
        if let Some(text) = search_text {
            display.push(text);
        }
        format!(" mentioning {}", display.join(", "))
    } else {
        String::new()
    };
    let row_count = rows.len();
    let serialized = ToolResultSerializer::serialize_rows(&rows, None, RedactionOptions::default());
    let lead = (row_count == 0).then(|| {
        format!(
            "No incident linked to {}{about} was declared in the last {days} days.",
            scope.repository_full_name
        )
    });
    Ok(serialized_output(
        serialized,
        format!(
            "Incidents linked to {}{about}, last {days} days ({row_count} found)",
            scope.repository_full_name
        ),
        lead,
    ))
}

// ----------------------------------------------------------------------------
// Tool 7: recent_deploys
// ----------------------------------------------------------------------------

pub(super) fn prepare_recent_deploys(
    args: &Map<String, Value>,
    scope: &CodeAgentScope,
) -> Result<PreparedTelemetryRead, String> {
    let services = pick_scoped_services(args, scope)?;
    let days = arg_number(
        args,
        "days",
        DEFAULT_DEPLOY_WINDOW_DAYS,
        1,
        MAX_DEPLOY_WINDOW_DAYS,
    );
    let scope = scope.clone();

    Ok(Box::new(move |stores| {
        Box::pin(async move { run_recent_deploys(&stores, &scope, &services, days).await })
    }))
}

/// ClickHouse + PG [`ChangeTelemetry`] backed by [`ClickHouseQueryClient`].
pub(crate) struct QueryClientChangeTelemetry {
    pub(crate) clickhouse: Arc<dyn ClickHouseQueryClient>,
    pub(crate) pool: Option<PgPool>,
}

#[async_trait]
impl ChangeTelemetry for QueryClientChangeTelemetry {
    async fn window_stats(
        &self,
        project_id: Uuid,
        service_id: Uuid,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<ChangeWindowStats, String> {
        let start_str = clickhouse_time(start);
        let end_str = clickhouse_time(end);
        let spans_sql = format!(
            "SELECT count() AS cnt, countIf(statusCode = 2) AS err_cnt, \
                    quantile(0.99)(durationUnixNano) / 1000000.0 AS p99_ms \
             FROM SpanItemV3 \
             WHERE projectId = '{project_id}' \
               AND primaryEntityId = '{service_id}' \
               AND startTime >= parseDateTime64BestEffort('{start_str}') \
               AND startTime <= parseDateTime64BestEffort('{end_str}')"
        );
        let exc_sql = format!(
            "SELECT count() AS cnt FROM ExceptionItemV3 \
             WHERE projectId = '{project_id}' \
               AND primaryEntityId = '{service_id}' \
               AND time >= parseDateTime64BestEffort('{start_str}') \
               AND time <= parseDateTime64BestEffort('{end_str}')"
        );
        let (spans, exceptions) = tokio::join!(
            self.clickhouse.query_json_rows(&spans_sql),
            self.clickhouse.query_json_rows(&exc_sql),
        );
        let spans = spans?;
        let exceptions = exceptions?;
        let span = spans.first();
        Ok(ChangeWindowStats {
            duration_minutes: (end - start).num_milliseconds().max(0) as f64 / 60_000.0,
            span_count: span.map_or(0, |r| json_number_as_u64(r.get("cnt"))),
            error_span_count: span.map_or(0, |r| json_number_as_u64(r.get("err_cnt"))),
            p99_ms: span.map_or(0.0, |r| json_number_as_f64(r.get("p99_ms"))),
            exception_count: exceptions
                .first()
                .map_or(0, |r| json_number_as_u64(r.get("cnt"))),
        })
    }

    async fn new_exception_types(
        &self,
        project_id: Uuid,
        service_id: Uuid,
        version: &str,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<NewExceptionType>, String> {
        let Some(pool) = &self.pool else {
            return Ok(Vec::new());
        };
        read_new_exception_types(pool, project_id, service_id, version, from, to).await
    }
}

pub(super) async fn run_recent_deploys(
    stores: &TelemetryToolStores,
    scope: &CodeAgentScope,
    services: &[ScopedService],
    days: i64,
) -> Result<CodeAgentTelemetryToolOutput, String> {
    let clickhouse = require_clickhouse(stores)?;
    let now = Utc::now();
    let since = now - ChronoDuration::days(days);
    let quoted_services: Vec<String> = services.iter().map(|s| format!("'{}'", s.id)).collect();
    let sql = format!(
        "SELECT _id, time, eventType, title, primaryEntityId, attributes \
         FROM ChangeEventV1 \
         WHERE projectId = '{}' \
           AND time >= parseDateTime64BestEffort('{}') \
           AND time <= parseDateTime64BestEffort('{}') \
           AND primaryEntityId IN ({}) \
         ORDER BY time DESC \
         LIMIT {MAX_CHANGES_READ}",
        scope.project_id,
        clickhouse_time(since),
        clickhouse_time(now),
        quoted_services.join(", ")
    );
    let raw_rows = clickhouse.query_json_rows(&sql).await?;
    let recorded: Vec<RecordedChange> = raw_rows
        .iter()
        .filter_map(|row| {
            let time = ou_db_ch::parse_datetime_value(row.get("time")?).ok()?;
            let attributes = row
                .get("attributes")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let event_type = row
                .get("eventType")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .unwrap_or("change")
                .to_string();
            let service_id = row
                .get("primaryEntityId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s.trim()).ok());
            Some(RecordedChange {
                id: row
                    .get("_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                time,
                event_type,
                title: row
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                service_id,
                fields: ChangeFields::read(&attributes),
            })
        })
        .collect();

    // One deploy's events folded into one change, newest first, up to MAX_LISTED_CHANGES.
    let mut changes = group_recorded_changes(&recorded);
    changes.reverse();
    changes.truncate(MAX_LISTED_CHANGES);

    let telemetry: Arc<dyn ChangeTelemetry> = Arc::new(QueryClientChangeTelemetry {
        clickhouse: Arc::clone(clickhouse),
        pool: stores.pool.clone(),
    });
    check_impact(
        telemetry,
        scope.project_id,
        &mut changes,
        now,
        IMPACT_CHECK_BUDGET,
    )
    .await;

    let rows: Vec<Vec<(String, Value)>> = changes
        .iter()
        .map(|change| {
            let facts = describe_change_event_fields(&change.fields);
            let title = change
                .titles
                .iter()
                .take(2)
                .map(|t| bounded_quoted_line(t, 200))
                .collect::<Vec<_>>()
                .join(" and ");
            let verdict = match &change.impact {
                Some(impact) => match impact.verdict {
                    ChangeImpactVerdict::Suspect => "SUSPECT",
                    other => other.as_str(),
                },
                None => "not checked",
            };
            let service_name = change
                .service_id
                .and_then(|sid| service_name_of(scope, sid));
            vec![
                (
                    "at".to_string(),
                    json!(change.time.to_rfc3339_opts(SecondsFormat::Millis, true)),
                ),
                ("service".to_string(), json!(service_name)),
                ("change".to_string(), json!(change.event_type)),
                ("title".to_string(), json!(title)),
                (
                    "facts".to_string(),
                    if facts.is_empty() {
                        Value::Null
                    } else {
                        json!(bounded_line(&facts, 300))
                    },
                ),
                ("verdict".to_string(), json!(verdict)),
                ("impact".to_string(), json!(describe_impact(change))),
                ("changeId".to_string(), json!(change.id)),
            ]
        })
        .collect();

    let services_desc = describe_services(services);
    let row_count = rows.len();
    let serialized = ToolResultSerializer::serialize_rows(&rows, None, RedactionOptions::default());
    let lead = (row_count == 0).then(|| {
        format!("No deploy or change of {services_desc} was recorded in the last {days} days.")
    });
    Ok(serialized_output(
        serialized,
        format!("Changes to {services_desc}, last {days} days ({row_count} listed)"),
        lead,
    ))
}

#[cfg(test)]
#[path = "logs_metrics_incidents_deploys_tests.rs"]
mod coverage_tests;
