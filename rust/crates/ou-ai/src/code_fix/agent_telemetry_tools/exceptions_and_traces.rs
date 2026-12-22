//! Production exception lookup and trace query tools for the code-fix agent.

use super::super::telemetry_scope::{CodeAgentScope, ScopedService};
use super::*;
use crate::code_task::present::utf16_len;
use crate::insight_scan::exception_text::{sanitize_exception_message, sanitize_stack_trace};
use crate::insight_scan::exceptions::group_fingerprints;
use crate::redaction::{RedactionOptions, ToolResultSerializer};
use crate::stack_frame_enricher::{enrich_batch, EnrichInput};
use crate::toolbox::ClickHouseQueryClient;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use futures::future::join_all;
use ou_db_pg::escape_like_literal;
use ou_telemetry::source_maps::max_bytes_per_resolve;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

// ----------------------------------------------------------------------------
// Tool 1: find_production_exceptions
// ----------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(super) struct ExceptionGroupRow {
    pub(super) id: Uuid,
    pub(super) primary_entity_id: Option<Uuid>,
    pub(super) message: String,
    pub(super) exception_type: String,
    pub(super) stack_trace: String,
    pub(super) fingerprint: Option<String>,
    pub(super) occurrence_count: i64,
    pub(super) first_seen_at: Option<DateTime<Utc>>,
    pub(super) last_seen_at: Option<DateTime<Utc>>,
    pub(super) first_seen_in_release: Option<String>,
    pub(super) last_seen_in_release: Option<String>,
    pub(super) is_resolved: bool,
    pub(super) unhandled: bool,
}

pub(super) fn prepare_find_production_exceptions(
    args: &Map<String, Value>,
    scope: &CodeAgentScope,
) -> Result<PreparedTelemetryRead, String> {
    let paths = read_paths(args)?;
    let function_name = arg_string(args, "functionName").map(ToString::to_string);
    if function_name
        .as_deref()
        .is_some_and(|name| utf16_len(name) > 200)
    {
        return Err("functionName is too long.".to_string());
    }
    let days = arg_number(
        args,
        "days",
        DEFAULT_EXCEPTION_WINDOW_DAYS,
        1,
        MAX_EXCEPTION_WINDOW_DAYS,
    );
    let limit = usize::try_from(arg_number(args, "limit", 10, 1, 20)).unwrap_or(10);
    let services = pick_scoped_services(args, scope)?;
    let scope = scope.clone();

    Ok(Box::new(move |stores| {
        Box::pin(async move {
            run_find_production_exceptions(
                &stores,
                &scope,
                &services,
                &paths,
                function_name.as_deref(),
                days,
                limit,
            )
            .await
        })
    }))
}

pub(super) async fn read_exception_groups(
    pool: &PgPool,
    project_id: Uuid,
    service_ids: &[Uuid],
    since: DateTime<Utc>,
    stack_trace_term: Option<&str>,
    limit: i64,
) -> Result<Vec<ExceptionGroupRow>, String> {
    if service_ids.is_empty() {
        return Ok(Vec::new());
    }
    let pattern = stack_trace_term.map(|term| format!("%{}%", escape_like_literal(term)));
    let rows = sqlx::query(
        r#"SELECT "_id", "primaryEntityId", "message", "exceptionType", "stackTrace",
                  "fingerprint", "occuranceCount", "firstSeenAt", "lastSeenAt",
                  "firstSeenInRelease", "lastSeenInRelease", "isResolved", "unhandled"
           FROM "TelemetryException"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "mergedIntoTelemetryExceptionId" IS NULL
             AND "primaryEntityId" = ANY($2)
             AND "lastSeenAt" >= $3
             AND ($4::text IS NULL OR CAST("stackTrace" AS TEXT) ILIKE $4 ESCAPE '\')
           ORDER BY "occuranceCount" DESC NULLS LAST
           LIMIT $5"#,
    )
    .bind(project_id)
    .bind(service_ids)
    .bind(since)
    .bind(pattern)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row.try_get("_id").map_err(|e| e.to_string())?;
        out.push(ExceptionGroupRow {
            id,
            primary_entity_id: row.try_get("primaryEntityId").ok().flatten(),
            message: row
                .try_get::<Option<String>, _>("message")
                .ok()
                .flatten()
                .unwrap_or_default(),
            exception_type: row
                .try_get::<Option<String>, _>("exceptionType")
                .ok()
                .flatten()
                .unwrap_or_default(),
            stack_trace: row
                .try_get::<Option<String>, _>("stackTrace")
                .ok()
                .flatten()
                .unwrap_or_default(),
            fingerprint: row
                .try_get::<Option<String>, _>("fingerprint")
                .ok()
                .flatten()
                .filter(|fp| !fp.is_empty()),
            occurrence_count: row
                .try_get::<Option<i64>, _>("occuranceCount")
                .ok()
                .flatten()
                .or_else(|| {
                    row.try_get::<Option<i32>, _>("occuranceCount")
                        .ok()
                        .flatten()
                        .map(i64::from)
                })
                .unwrap_or(0),
            first_seen_at: row.try_get("firstSeenAt").ok().flatten(),
            last_seen_at: row.try_get("lastSeenAt").ok().flatten(),
            first_seen_in_release: row
                .try_get::<Option<String>, _>("firstSeenInRelease")
                .ok()
                .flatten()
                .filter(|v| !v.is_empty()),
            last_seen_in_release: row
                .try_get::<Option<String>, _>("lastSeenInRelease")
                .ok()
                .flatten()
                .filter(|v| !v.is_empty()),
            is_resolved: row
                .try_get::<Option<bool>, _>("isResolved")
                .ok()
                .flatten()
                .unwrap_or(false),
            unhandled: row
                .try_get::<Option<bool>, _>("unhandled")
                .ok()
                .flatten()
                .unwrap_or(false),
        });
    }
    Ok(out)
}

pub(super) async fn services_with_source_maps(
    pool: &PgPool,
    project_id: Uuid,
    service_ids: &[Uuid],
) -> Vec<Uuid> {
    if service_ids.is_empty() {
        return Vec::new();
    }
    let query = sqlx::query_scalar::<_, Uuid>(
        r#"SELECT DISTINCT "serviceId" FROM "TelemetrySourceMap"
           WHERE "projectId" = $1 AND "serviceId" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(service_ids)
    .fetch_all(pool);
    match tokio::time::timeout(SOURCE_MAP_PRESENCE_TIMEOUT, query).await {
        Ok(Ok(ids)) => ids,
        _ => Vec::new(),
    }
}

pub(super) async fn read_exception_occurrences(
    pool: &PgPool,
    clickhouse: Option<&Arc<dyn ClickHouseQueryClient>>,
    scope: &CodeAgentScope,
    groups: &[&ExceptionGroupRow],
    since: DateTime<Utc>,
    now: DateTime<Utc>,
) -> HashMap<Uuid, (Option<u64>, Option<String>)> {
    let mut out: HashMap<Uuid, (Option<u64>, Option<String>)> = HashMap::new();
    let Some(clickhouse) = clickhouse else {
        return out;
    };
    let eligible: Vec<(&ExceptionGroupRow, Uuid, &str)> = groups
        .iter()
        .filter_map(|group| {
            Some((
                *group,
                group.primary_entity_id?,
                group.fingerprint.as_deref()?,
            ))
        })
        .collect();
    if eligible.is_empty() {
        return out;
    }

    let asked: Vec<(Uuid, String)> = eligible
        .iter()
        .map(|(g, _, fp)| (g.id, (*fp).to_string()))
        .collect();
    let fingerprints = group_fingerprints(pool, scope.project_id, &asked).await;

    let fps_of = |group: &ExceptionGroupRow, fp: &str| -> Vec<String> {
        fingerprints
            .get(&group.id)
            .cloned()
            .filter(|list| !list.is_empty())
            .unwrap_or_else(|| vec![fp.to_string()])
    };
    let since_str = clickhouse_time(since);
    let now_str = clickhouse_time(now);

    let count_futs = eligible.iter().map(|(group, service_id, fp)| {
        let fps = fps_of(group, fp);
        let group_id = group.id;
        let project_id = scope.project_id;
        let service_id = *service_id;
        let since_str = since_str.clone();
        let now_str = now_str.clone();
        async move {
            let quoted_fps: Vec<String> =
                fps.iter().map(|f| format!("'{}'", ch_escape(f))).collect();
            let fp_clause = if quoted_fps.len() == 1 {
                format!("fingerprint = {}", quoted_fps[0])
            } else {
                format!("fingerprint IN ({})", quoted_fps.join(", "))
            };
            let sql = format!(
                "SELECT count() AS cnt FROM ExceptionItemV3 \
                 WHERE projectId = '{project_id}' AND primaryEntityId = '{service_id}' \
                   AND {fp_clause} \
                   AND time >= parseDateTime64BestEffort('{since_str}') \
                   AND time <= parseDateTime64BestEffort('{now_str}')"
            );
            let count = clickhouse
                .query_json_rows(&sql)
                .await
                .ok()
                .and_then(|rows| rows.first().map(|r| json_number_as_u64(r.get("cnt"))));
            (group_id, count)
        }
    });
    for (group_id, count) in join_all(count_futs).await {
        if let Some(count) = count {
            out.insert(group_id, (Some(count), None));
        }
    }

    let all_services: Vec<String> = eligible
        .iter()
        .map(|(_, sid, _)| format!("'{sid}'"))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let all_fps: Vec<String> = eligible
        .iter()
        .flat_map(|(g, _, fp)| fps_of(g, fp))
        .map(|f| format!("'{}'", ch_escape(&f)))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if !all_services.is_empty() && !all_fps.is_empty() {
        let sql = format!(
            "SELECT fingerprint, traceId, time FROM ExceptionItemV3 \
             WHERE projectId = '{}' \
               AND primaryEntityId IN ({}) \
               AND fingerprint IN ({}) \
               AND time >= parseDateTime64BestEffort('{since_str}') \
               AND time <= parseDateTime64BestEffort('{now_str}') \
             ORDER BY time DESC LIMIT 200",
            scope.project_id,
            all_services.join(", "),
            all_fps.join(", ")
        );
        if let Ok(recent) = clickhouse.query_json_rows(&sql).await {
            for (group, _, fp) in &eligible {
                let fps = fps_of(group, fp);
                let trace_id = recent.iter().find_map(|row| {
                    let row_fp = row.get("fingerprint").and_then(Value::as_str)?;
                    if !fps.iter().any(|candidate| candidate == row_fp) {
                        return None;
                    }
                    row.get("traceId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|t| !t.is_empty())
                        .map(ToString::to_string)
                });
                if let Some(trace_id) = trace_id {
                    let entry = out.entry(group.id).or_insert((None, None));
                    entry.1 = Some(trace_id);
                }
            }
        }
    }

    out
}

pub(super) async fn run_find_production_exceptions(
    stores: &TelemetryToolStores,
    scope: &CodeAgentScope,
    services: &[ScopedService],
    paths: &[String],
    function_name: Option<&str>,
    days: i64,
    limit: usize,
) -> Result<CodeAgentTelemetryToolOutput, String> {
    let pool = require_pool(stores)?;
    let now = Utc::now();
    let since = now - ChronoDuration::days(days);
    let service_ids: Vec<Uuid> = services.iter().map(|s| s.id).collect();

    let terms: Vec<String> = if !paths.is_empty() {
        let mut seen = HashSet::new();
        paths
            .iter()
            .map(|p| basename_of(p).to_string())
            .filter(|t| seen.insert(t.clone()))
            .collect()
    } else if let Some(func) = function_name {
        vec![func.to_string()]
    } else {
        Vec::new()
    };

    let mut groups_by_id: HashMap<Uuid, ExceptionGroupRow> = HashMap::new();
    if terms.is_empty() {
        let limit_i64 = i64::try_from(limit).unwrap_or(10);
        for group in
            read_exception_groups(pool, scope.project_id, &service_ids, since, None, limit_i64)
                .await?
        {
            groups_by_id.insert(group.id, group);
        }
    } else {
        let reads = join_all(terms.iter().map(|term| {
            read_exception_groups(
                pool,
                scope.project_id,
                &service_ids,
                since,
                Some(term.as_str()),
                MAX_EXCEPTION_GROUPS_PER_TERM,
            )
        }))
        .await;
        for read in reads {
            for group in read? {
                groups_by_id.insert(group.id, group);
            }
        }

        let mapped_services = services_with_source_maps(pool, scope.project_id, &service_ids).await;
        if !mapped_services.is_empty() {
            if let Ok(mapped_groups) = read_exception_groups(
                pool,
                scope.project_id,
                &mapped_services,
                since,
                None,
                MAX_EXCEPTION_GROUPS_PER_TERM,
            )
            .await
            {
                for group in mapped_groups {
                    groups_by_id.insert(group.id, group);
                }
            }
        }
    }

    let raw_ids: Vec<Uuid> = groups_by_id.keys().copied().collect();
    let allowed_ids = filter_ids_for_audience(
        stores.db.as_ref(),
        scope.read_audience.as_ref(),
        "TelemetryException",
        &raw_ids,
    )
    .await?;
    let candidate_groups: Vec<ExceptionGroupRow> = groups_by_id
        .into_values()
        .filter(|g| allowed_ids.contains(&g.id))
        .collect();

    let enrichable: Vec<(usize, String)> = candidate_groups
        .iter()
        .enumerate()
        .filter_map(|(idx, g)| {
            let sid = g.primary_entity_id?;
            if g.stack_trace.is_empty()
                || (g.last_seen_in_release.is_none() && g.first_seen_in_release.is_none())
            {
                return None;
            }
            Some((idx, sid.to_string()))
        })
        .collect();

    let mut enriched_by_index: HashMap<usize, String> = HashMap::new();
    if !enrichable.is_empty() {
        let inputs: Vec<EnrichInput<'_>> = enrichable
            .iter()
            .map(|(idx, sid)| {
                let g = &candidate_groups[*idx];
                EnrichInput {
                    project_id: scope.project_id,
                    service_id: Some(sid.as_str()),
                    service_version: g.last_seen_in_release.as_deref(),
                    fallback_service_version: g.first_seen_in_release.as_deref(),
                    stack_trace: &g.stack_trace,
                    include_snippets: false,
                }
            })
            .collect();
        let results = enrich_batch(Some(pool), &inputs, max_bytes_per_resolve()).await;
        for ((idx, _), result) in enrichable.iter().zip(results) {
            if result.is_resolved() && !result.enriched_stack_trace.is_empty() {
                enriched_by_index.insert(*idx, result.enriched_stack_trace);
            }
        }
    }

    let mut matched: Vec<(&ExceptionGroupRow, Vec<String>)> = Vec::new();
    for (idx, group) in candidate_groups.iter().enumerate() {
        let trace_source = enriched_by_index
            .get(&idx)
            .map(String::as_str)
            .unwrap_or(group.stack_trace.as_str());
        let stack_trace = sanitize_stack_trace(trace_source);
        if !paths.is_empty() || function_name.is_some() {
            let frames = find_matching_frames(&stack_trace, paths, function_name);
            if frames.is_empty() {
                continue;
            }
            let rendered: Vec<String> = frames
                .into_iter()
                .map(|frame| match frame.path {
                    Some(path) => format!("{} [{}: {path}]", frame.frame, frame.match_kind),
                    None => format!("{} [{}]", frame.frame, frame.match_kind),
                })
                .collect();
            matched.push((group, rendered));
        } else {
            matched.push((group, find_top_frames(&stack_trace)));
        }
    }

    matched.sort_by_key(|(a, _)| Reverse(a.occurrence_count));
    matched.truncate(limit);

    let listed_groups: Vec<&ExceptionGroupRow> = matched.iter().map(|(g, _)| *g).collect();
    let occurrences = read_exception_occurrences(
        pool,
        stores.clickhouse.as_ref(),
        scope,
        &listed_groups,
        since,
        now,
    )
    .await;

    let window_key = format!("occurrencesInLast{days}Days");
    let rows: Vec<Vec<(String, Value)>> = matched
        .iter()
        .map(|(group, frames)| {
            let (window_count, recent_trace_id) =
                occurrences.get(&group.id).cloned().unwrap_or((None, None));
            let msg_prefix = crate::code_task::present::utf16_prefix(&group.message, 4_000);
            let sanitized_msg = sanitize_exception_message(msg_prefix);
            let service_name = group
                .primary_entity_id
                .and_then(|sid| service_name_of(scope, sid));
            vec![
                ("exceptionId".to_string(), json!(group.id.to_string())),
                ("service".to_string(), json!(service_name)),
                (
                    "type".to_string(),
                    json!(bounded_quoted_line(
                        if group.exception_type.is_empty() {
                            "Exception"
                        } else {
                            &group.exception_type
                        },
                        120
                    )),
                ),
                (
                    "message".to_string(),
                    json!(bounded_quoted_line(&sanitized_msg, 300)),
                ),
                (window_key.clone(), json!(window_count)),
                (
                    "occurrencesAllTime".to_string(),
                    json!(group.occurrence_count),
                ),
                (
                    "firstSeenAt".to_string(),
                    json!(group
                        .first_seen_at
                        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))),
                ),
                (
                    "lastSeenAt".to_string(),
                    json!(group
                        .last_seen_at
                        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))),
                ),
                (
                    "firstSeenInRelease".to_string(),
                    json!(group
                        .first_seen_in_release
                        .as_deref()
                        .map(|v| bounded_line(v, 80))),
                ),
                (
                    "lastSeenInRelease".to_string(),
                    json!(group
                        .last_seen_in_release
                        .as_deref()
                        .map(|v| bounded_line(v, 80))),
                ),
                (
                    "resolved".to_string(),
                    if group.is_resolved {
                        json!("yes")
                    } else {
                        Value::Null
                    },
                ),
                (
                    "unhandled".to_string(),
                    if group.unhandled {
                        json!("yes")
                    } else {
                        Value::Null
                    },
                ),
                ("recentTraceId".to_string(), json!(recent_trace_id)),
                ("frames".to_string(), json!(frames.join(" \u{23ce} "))),
            ]
        })
        .collect();

    let where_clause = if !paths.is_empty() {
        format!(" in {}", paths.join(", "))
    } else if let Some(func) = function_name {
        format!(" in {func}")
    } else {
        String::new()
    };
    let services_desc = describe_services(services);
    let row_count = rows.len();
    let serialized = ToolResultSerializer::serialize_rows(&rows, None, RedactionOptions::default());
    let lead = (row_count == 0).then(|| {
        format!("No exception of {services_desc} seen in the last {days} days{where_clause}.")
    });
    Ok(serialized_output(
        serialized,
        format!(
            "Exceptions of {services_desc}{where_clause}, last {days} days ({row_count} found)"
        ),
        lead,
    ))
}

// ----------------------------------------------------------------------------
// Tool 2: query_traces
// ----------------------------------------------------------------------------

pub(super) const VALID_TRACE_GROUP_BY: [&str; 4] = ["name", "kind", "statusCode", "isRootSpan"];
pub(super) const VALID_TRACE_METRICS: [&str; 9] = [
    "count",
    "errorCount",
    "avgDuration",
    "minDuration",
    "maxDuration",
    "p50Duration",
    "p90Duration",
    "p95Duration",
    "p99Duration",
];

pub(super) fn prepare_query_traces(
    args: &Map<String, Value>,
    scope: &CodeAgentScope,
) -> Result<PreparedTelemetryRead, String> {
    let service = pick_scoped_service(args, scope)?;
    let args = args.clone();
    let project_id = scope.project_id;
    Ok(Box::new(move |stores| {
        Box::pin(async move { run_query_traces(&stores, project_id, &service, &args).await })
    }))
}

pub(super) async fn run_query_traces(
    stores: &TelemetryToolStores,
    project_id: Uuid,
    service: &ScopedService,
    args: &Map<String, Value>,
) -> Result<CodeAgentTelemetryToolOutput, String> {
    let clickhouse = require_clickhouse(stores)?;
    let (start_time, end_time) = match parse_time_range(args, 24, 30) {
        Ok(window) => window,
        Err(message) => {
            return Ok(tool_error_for_service("query_traces", service, &message));
        }
    };
    let metric = arg_string(args, "metric").unwrap_or("p95Duration");
    if !VALID_TRACE_METRICS.contains(&metric) {
        return Ok(tool_error_for_service(
            "query_traces",
            service,
            &format!("Invalid metric: {metric}"),
        ));
    }
    let group_by = arg_string(args, "groupBy").unwrap_or("name");
    if !VALID_TRACE_GROUP_BY.contains(&group_by) {
        return Ok(tool_error_for_service(
            "query_traces",
            service,
            &format!("Invalid groupBy: {group_by}"),
        ));
    }
    let limit = arg_number(args, "limit", 10, 1, 25);

    let mut conds = vec![
        format!("projectId = '{project_id}'"),
        format!("primaryEntityId = '{}'", service.id),
        format!(
            "startTime >= parseDateTime64BestEffort('{}')",
            clickhouse_time(start_time)
        ),
        format!(
            "startTime <= parseDateTime64BestEffort('{}')",
            clickhouse_time(end_time)
        ),
    ];
    if let Some(search) = arg_string(args, "nameSearchText") {
        conds.push(format!(
            "positionCaseInsensitive(name, '{}') > 0",
            ch_escape(search)
        ));
    }
    if arg_bool(args, "hasException") == Some(true) {
        conds.push("hasException = true".to_string());
    }
    if arg_bool(args, "rootOnly") == Some(true) {
        conds.push("isRootSpan = true".to_string());
    }

    let order_expr = match metric {
        "count" => "cnt",
        "errorCount" => "errCnt",
        "avgDuration" => "avgMs",
        "minDuration" => "minMs",
        "maxDuration" => "maxMs",
        "p50Duration" => "p50Ms",
        "p90Duration" => "p90Ms",
        "p99Duration" => "p99Ms",
        _ => "p95Ms",
    };

    let sql = format!(
        "SELECT toString({group_by}) AS grp, \
                count() AS cnt, \
                countIf(statusCode = 2) AS errCnt, \
                avg(durationUnixNano) / 1000000.0 AS avgMs, \
                min(durationUnixNano) / 1000000.0 AS minMs, \
                max(durationUnixNano) / 1000000.0 AS maxMs, \
                quantile(0.50)(durationUnixNano) / 1000000.0 AS p50Ms, \
                quantile(0.90)(durationUnixNano) / 1000000.0 AS p90Ms, \
                quantile(0.95)(durationUnixNano) / 1000000.0 AS p95Ms, \
                quantile(0.99)(durationUnixNano) / 1000000.0 AS p99Ms \
         FROM SpanItemV3 \
         WHERE {} \
         GROUP BY grp \
         ORDER BY {order_expr} DESC \
         LIMIT {limit}",
        conds.join(" AND ")
    );

    let raw_rows = clickhouse.query_json_rows(&sql).await?;
    let rows: Vec<Vec<(String, Value)>> = raw_rows
        .iter()
        .map(|row| {
            vec![
                (
                    group_by.to_string(),
                    json!(row.get("grp").and_then(Value::as_str).unwrap_or_default()),
                ),
                (
                    "count".to_string(),
                    json!(json_number_as_u64(row.get("cnt"))),
                ),
                (
                    "errorCount".to_string(),
                    json!(json_number_as_u64(row.get("errCnt"))),
                ),
                (
                    "avgMs".to_string(),
                    json!(round_two(json_number_as_f64(row.get("avgMs")))),
                ),
                (
                    "minMs".to_string(),
                    json!(round_two(json_number_as_f64(row.get("minMs")))),
                ),
                (
                    "maxMs".to_string(),
                    json!(round_two(json_number_as_f64(row.get("maxMs")))),
                ),
                (
                    "p50Ms".to_string(),
                    json!(round_two(json_number_as_f64(row.get("p50Ms")))),
                ),
                (
                    "p90Ms".to_string(),
                    json!(round_two(json_number_as_f64(row.get("p90Ms")))),
                ),
                (
                    "p95Ms".to_string(),
                    json!(round_two(json_number_as_f64(row.get("p95Ms")))),
                ),
                (
                    "p99Ms".to_string(),
                    json!(round_two(json_number_as_f64(row.get("p99Ms")))),
                ),
            ]
        })
        .collect();

    let serialized = ToolResultSerializer::serialize_rows(&rows, None, RedactionOptions::default());
    let base_label = format!("Traces ({group_by}, {} groups)", serialized.row_count);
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

pub(super) fn tool_error_for_service(
    tool_name: &str,
    service: &ScopedService,
    message: &str,
) -> CodeAgentTelemetryToolOutput {
    CodeAgentTelemetryToolOutput {
        text: format!(
            "Service {} ({}):\nTool error: {message}",
            json_quoted(&service.name),
            service.id
        ),
        row_count: 0,
        citation_label: format!("{tool_name} \u{00b7} {}", service.name),
        is_truncated: false,
    }
}

// ----------------------------------------------------------------------------
// Tool 3: get_trace
// ----------------------------------------------------------------------------

pub(super) fn prepare_get_trace(
    args: &Map<String, Value>,
    scope: &CodeAgentScope,
) -> Result<PreparedTelemetryRead, String> {
    let Some(trace_id) = arg_string(args, "traceId") else {
        return Err("traceId is required.".to_string());
    };
    if utf16_len(trace_id) > 128 {
        return Err("traceId is required.".to_string());
    }
    let trace_id = trace_id.to_string();
    let services = pick_scoped_services(args, scope)?;
    let project_id = scope.project_id;
    Ok(Box::new(move |stores| {
        Box::pin(async move { run_get_trace(&stores, project_id, &services, &trace_id).await })
    }))
}

pub(super) async fn run_get_trace(
    stores: &TelemetryToolStores,
    project_id: Uuid,
    services: &[ScopedService],
    trace_id: &str,
) -> Result<CodeAgentTelemetryToolOutput, String> {
    let clickhouse = require_clickhouse(stores)?;
    let quoted_services: Vec<String> = services.iter().map(|s| format!("'{}'", s.id)).collect();
    let sql = format!(
        "SELECT spanId, parentSpanId, name, startTimeUnixNano, durationUnixNano, statusCode, kind \
         FROM SpanItemV3 \
         WHERE projectId = '{project_id}' \
           AND traceId = '{}' \
           AND primaryEntityId IN ({}) \
         ORDER BY startTimeUnixNano ASC \
         LIMIT {MAX_TRACE_SPANS}",
        ch_escape(trace_id),
        quoted_services.join(", ")
    );
    let raw_rows = clickhouse.query_json_rows(&sql).await?;
    let spans: Vec<TraceSpanRow> = raw_rows
        .iter()
        .map(|row| TraceSpanRow {
            span_id: row
                .get("spanId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            parent_span_id: row
                .get("parentSpanId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            name: row
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            duration_unix_nano: json_number_as_f64(row.get("durationUnixNano")),
            status_code: json_number_as_i64(row.get("statusCode")),
        })
        .collect();

    let mut lines = render_span_tree(&spans);
    let is_span_limit_hit = spans.len() >= MAX_TRACE_SPANS;
    if is_span_limit_hit {
        lines.push(format!(
            "… trace truncated at {MAX_TRACE_SPANS} spans; deeper spans are omitted."
        ));
    }
    let services_desc = describe_services(services);
    let serialized = if spans.is_empty() {
        ToolResultSerializer::serialize_text(
            &format!(
                "No span of {services_desc} in trace {trace_id}: it may be past retention, or belong only to other services."
            ),
            0,
        )
    } else {
        ToolResultSerializer::serialize_text(&lines.join("\n"), spans.len())
    };
    let plus = if is_span_limit_hit { "+" } else { "" };
    Ok(serialized_output(
        serialized,
        format!(
            "Trace {trace_id} ({}{plus} spans of {services_desc})",
            spans.len()
        ),
        None,
    ))
}

#[cfg(test)]
#[path = "exceptions_and_traces_tests.rs"]
mod coverage_tests;
