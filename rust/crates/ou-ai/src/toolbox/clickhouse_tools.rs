//! ClickHouse telemetry and security tool handlers on [`PgClickHouseToolExecutor`].

use super::pg_viewer_reads::is_rbac_refusal;
use super::*;
use crate::agentic::ToolExecutionOutcome;
use crate::feature_flags::attributes::Verdict;
use crate::feature_flags::cohorts::{self, Request as FeatureFlagCohortRequest};
use crate::feature_flags::format::{format_comparisons, DEFAULT_FLAG_LIMIT, MAX_FLAG_LIMIT};
use crate::telemetry_read_scope::TelemetryScope;
use chrono::Utc;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Canonical RUM Web Vitals metric names and aliases (matching
/// `insight_scan/rum_web_vitals.rs` and `ou-mcp/src/toolbox/rum.rs`).
const RUM_WEB_VITALS: [(&str, [&str; 4]); 5] = [
    (
        "lcp",
        [
            "web_vital.lcp",
            "browser.largest_contentful_paint",
            "largest_contentful_paint",
            "web.vitals.lcp",
        ],
    ),
    (
        "inp",
        [
            "web_vital.inp",
            "browser.interaction_to_next_paint",
            "interaction_to_next_paint",
            "web.vitals.inp",
        ],
    ),
    (
        "cls",
        [
            "web_vital.cls",
            "browser.cumulative_layout_shift",
            "cumulative_layout_shift",
            "web.vitals.cls",
        ],
    ),
    (
        "fcp",
        [
            "web_vital.fcp",
            "browser.first_contentful_paint",
            "first_contentful_paint",
            "web.vitals.fcp",
        ],
    ),
    (
        "ttfb",
        [
            "web_vital.ttfb",
            "browser.time_to_first_byte",
            "time_to_first_byte",
            "web.vitals.ttfb",
        ],
    ),
];

fn parse_optional_uuid_arg(
    args: &Value,
    keys: &[&str],
    label: &str,
) -> Result<Option<Uuid>, String> {
    for key in keys {
        if let Some(raw) = arg_str(args, key) {
            let id = Uuid::parse_str(raw.trim())
                .map_err(|_| format!("{label} must be a valid UUID."))?;
            return Ok(Some(id));
        }
    }
    Ok(None)
}

impl PgClickHouseToolExecutor {
    /// Lists the parent resource IDs readable by the current viewer across `tables`.
    /// Returns `Ok(None)` when running without viewer scoping (project-wide system runs).
    async fn viewer_readable_parent_ids(
        &self,
        tables: &[&str],
    ) -> Result<Option<Vec<Uuid>>, String> {
        let Some((service, props)) = &self.viewer_resource_access else {
            return Ok(None);
        };
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        let mut seen = HashSet::new();
        let mut ids = Vec::new();
        for table_name in tables {
            let table = ou_db_pg::find_table(table_name)
                .ok_or_else(|| format!("Unknown PostgreSQL table '{table_name}'."))?;
            let mut query = Map::new();
            query.insert(
                "projectId".to_string(),
                json!(self.caller.project_id.to_string()),
            );
            match service
                .find_by(table, query, Some(&select), None, 0, 500, props, false)
                .await
            {
                Ok(found) => {
                    for row in &found.rows {
                        let id = row
                            .get("_id")
                            .and_then(|v| {
                                v.as_str()
                                    .or_else(|| v.get("value").and_then(Value::as_str))
                            })
                            .and_then(|s| Uuid::parse_str(s).ok());
                        if let Some(id) = id {
                            if seen.insert(id) {
                                ids.push(id);
                            }
                        }
                    }
                }
                Err(error) if is_rbac_refusal(&error) => {}
                Err(error) => return Err(format!("{table_name} lookup failed: {error}")),
            }
        }
        Ok(Some(ids))
    }

    pub(super) async fn run_ch_select(&self, query: &ChSelectQuery) -> Result<Vec<Value>, String> {
        let Some(ch) = &self.clickhouse else {
            return Err(
                "ClickHouse query client is not configured for telemetry tool execution."
                    .to_string(),
            );
        };
        let sql = self.build_ch_select_sql(query).await?;
        ch.query_json_rows(&sql).await
    }

    pub(super) async fn tool_ch_search_logs(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 50, 200);
        let (start, end) = ch_time_window(args, 60);
        let mut conds = vec![
            format!("time >= parseDateTime64BestEffort('{start}')"),
            format!("time <= parseDateTime64BestEffort('{end}')"),
        ];
        if let Some(body) = arg_str(args, "bodySearchText").or_else(|| arg_str(args, "query")) {
            conds.push(format!(
                "positionCaseInsensitive(body, '{}') > 0",
                ch_escape(body)
            ));
        }
        if let Some(trace_id) = arg_str(args, "traceId") {
            conds.push(format!("traceId = '{}'", ch_escape(trace_id)));
        }
        if let Some(svc) = arg_uuid(args, "serviceId") {
            conds.push(format!("primaryEntityId = '{svc}'"));
        }
        if let Some(sevs) = args.get("severityTexts").and_then(Value::as_array) {
            let quoted: Vec<String> = sevs
                .iter()
                .filter_map(Value::as_str)
                .map(|s| format!("'{}'", ch_escape(s)))
                .collect();
            if !quoted.is_empty() {
                conds.push(format!("severityText IN ({})", quoted.join(",")));
            }
        }
        let query = ChSelectQuery::new(
            "time, primaryEntityId AS serviceId, severityText, traceId, spanId, body",
            "LogItemV3",
            conds,
            format!("ORDER BY time DESC LIMIT {limit}"),
        );
        let rows = self.run_ch_select(&query).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "logs": rows, "count": n }), n))
    }

    pub(super) async fn tool_ch_log_histogram(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (start, end) = ch_time_window(args, 60);
        let mut conds = vec![
            format!("time >= parseDateTime64BestEffort('{start}')"),
            format!("time <= parseDateTime64BestEffort('{end}')"),
        ];
        if let Some(svc) = arg_uuid(args, "serviceId") {
            conds.push(format!("primaryEntityId = '{svc}'"));
        }
        if let Some(body) = arg_str(args, "bodySearchText") {
            conds.push(format!(
                "positionCaseInsensitive(body, '{}') > 0",
                ch_escape(body)
            ));
        }
        let query = ChSelectQuery::new(
            "toStartOfInterval(time, INTERVAL 5 MINUTE) AS bucket, severityText, count() AS count",
            "LogItemV3",
            conds,
            "GROUP BY bucket, severityText ORDER BY bucket ASC LIMIT 200",
        );
        let rows = self.run_ch_select(&query).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "buckets": rows, "count": n }), n))
    }

    pub(super) async fn tool_ch_query_metrics(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (start, end) = ch_time_window(args, 60);
        let mut conds = vec![
            format!("time >= parseDateTime64BestEffort('{start}')"),
            format!("time <= parseDateTime64BestEffort('{end}')"),
        ];
        if let Some(name) = arg_str(args, "metricName").or_else(|| arg_str(args, "query")) {
            conds.push(format!("name = '{}'", ch_escape(name)));
        }
        if let Some(svc) = arg_uuid(args, "serviceId").or_else(|| arg_uuid(args, "entityId")) {
            conds.push(format!("primaryEntityId = '{svc}'"));
        }
        let agg = match arg_str(args, "aggregationType").unwrap_or("Avg") {
            "Max" | "max" => "max(value)",
            "Min" | "min" => "min(value)",
            "Sum" | "sum" => "sum(value)",
            "Count" | "count" => "count()",
            "P95" | "p95" => "quantile(0.95)(value)",
            "P99" | "p99" => "quantile(0.99)(value)",
            _ => "avg(value)",
        };
        let query = ChSelectQuery::new(
            format!("name, {agg} AS value, count() AS sampleCount"),
            "MetricItemV3",
            conds,
            "GROUP BY name ORDER BY sampleCount DESC LIMIT 50",
        );
        let rows = self.run_ch_select(&query).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "metrics": rows, "count": n }), n))
    }

    pub(super) async fn tool_ch_query_traces(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 25, 100);
        let (start, end) = ch_time_window(args, 60);
        let mut conds = vec![
            format!("startTime >= parseDateTime64BestEffort('{start}')"),
            format!("startTime <= parseDateTime64BestEffort('{end}')"),
        ];
        if let Some(svc) = arg_uuid(args, "serviceId") {
            conds.push(format!("primaryEntityId = '{svc}'"));
        }
        if let Some(name) = arg_str(args, "nameSearchText").or_else(|| arg_str(args, "query")) {
            conds.push(format!(
                "positionCaseInsensitive(name, '{}') > 0",
                ch_escape(name)
            ));
        }
        if args.get("hasException").and_then(Value::as_bool) == Some(true) {
            conds.push("hasException = true".to_string());
        }
        let query = ChSelectQuery::new(
            "primaryEntityId AS serviceId, name, count() AS spanCount, avg(durationUnixNano) / 1000000.0 AS avgDurationMs, quantile(0.99)(durationUnixNano) / 1000000.0 AS p99DurationMs, countIf(statusCode = 2) AS errorCount",
            SPANS_TABLE,
            conds,
            format!("GROUP BY primaryEntityId, name ORDER BY errorCount DESC, p99DurationMs DESC LIMIT {limit}"),
        );
        let rows = self.run_ch_select(&query).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "traces": rows, "count": n }), n))
    }

    pub(super) async fn tool_ch_get_trace(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let Some(trace_id) = arg_str(args, "traceId").or_else(|| arg_str(args, "id")) else {
            return Err("traceId is required.".to_string());
        };
        let query = ChSelectQuery::new(
            "traceId, spanId, parentSpanId, primaryEntityId AS serviceId, name, kind, startTime, durationUnixNano, statusCode, statusMessage",
            SPANS_TABLE,
            vec![format!("traceId = '{}'", ch_escape(trace_id))],
            "ORDER BY startTime ASC LIMIT 200",
        );
        let rows = self.run_ch_select(&query).await?;
        let n = rows.len();
        Ok(json_outcome(
            json!({ "traceId": trace_id, "spans": rows, "count": n }),
            n,
        ))
    }

    pub(super) async fn tool_recent_changes(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 20, 100);
        let (start, end) = ch_time_window(args, 24 * 60);
        let ch_changes = if self.clickhouse.is_some() {
            let query = ChSelectQuery::new(
                "_id AS changeId, time, primaryEntityId AS serviceId, title, description AS summary, eventType AS changeType",
                "ChangeEventV1",
                vec![
                    format!("time >= parseDateTime64BestEffort('{start}')"),
                    format!("time <= parseDateTime64BestEffort('{end}')"),
                ],
                format!("ORDER BY time DESC LIMIT {limit}"),
            );
            self.run_ch_select(&query).await?
        } else {
            Vec::new()
        };
        let transitions: Vec<Value> = if let Some((service, props)) = &self.viewer_resource_access {
            self.viewer_recent_monitor_transitions(service, props, limit)
                .await?
        } else {
            let status_rows = sqlx::query(
                r#"SELECT t."monitorId", m."name" AS "monitorName", ms."name" AS "statusName", t."startsAt"
                   FROM "MonitorStatusTimeline" t
                   INNER JOIN "Monitor" m ON m."_id" = t."monitorId"
                   LEFT JOIN "MonitorStatus" ms ON ms."_id" = t."monitorStatusId"
                   WHERE t."projectId" = $1 AND t."deletedAt" IS NULL
                   ORDER BY t."createdAt" DESC
                   LIMIT $2"#,
            )
            .bind(self.caller.project_id)
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("recent_changes monitor transitions failed: {e}"))?;
            status_rows
                .iter()
                .map(|r| {
                    json!({
                        "monitorId": r.try_get::<Uuid, _>("monitorId").map(|u| u.to_string()).unwrap_or_default(),
                        "monitor": r.try_get::<Option<String>, _>("monitorName").ok().flatten(),
                        "status": r.try_get::<Option<String>, _>("statusName").ok().flatten(),
                        "startsAt": r.try_get::<Option<chrono::DateTime<Utc>>, _>("startsAt").ok().flatten().map(|t| t.to_rfc3339()),
                    })
                })
                .collect()
        };
        let n = ch_changes.len() + transitions.len();
        Ok(json_outcome(
            json!({ "changeEvents": ch_changes, "monitorTransitions": transitions, "count": n }),
            n,
        ))
    }

    pub(super) async fn tool_ch_get_change_details(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let Some(change_id) = arg_str(args, "changeId").or_else(|| arg_str(args, "id")) else {
            return Err("changeId is required.".to_string());
        };
        let query = ChSelectQuery::new(
            "_id AS changeId, time, primaryEntityId AS serviceId, primaryEntityType, eventType AS changeType, title, description AS summary, attributes",
            "ChangeEventV1",
            vec![format!("_id = '{}'", ch_escape(change_id))],
            "LIMIT 1",
        );
        let rows = self.run_ch_select(&query).await?;
        let n = rows.len();
        Ok(json_outcome(
            json!({ "change": rows.into_iter().next() }),
            n,
        ))
    }

    pub(super) async fn tool_ch_resource_telemetry(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let map = args.as_object().cloned().unwrap_or_default();
        let viewer = self
            .viewer_resource_access
            .as_ref()
            .map(|(service, props)| (service.as_ref(), props));
        crate::resource_telemetry::execute(
            &self.pool,
            viewer,
            self.caller.project_id,
            &map,
            Utc::now(),
            |query| async move { self.run_ch_select(&query).await },
        )
        .await
    }

    pub(super) async fn tool_ch_rum_web_vitals(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let app_id =
            parse_optional_uuid_arg(args, &["rumApplicationId", "serviceId"], "rumApplicationId")?;
        if let (Some(id), Some((service, props))) = (app_id, &self.viewer_resource_access) {
            let readable = self
                .viewer_filter_readable_ids(service, props, "RumApplication", &[id])
                .await?;
            if !readable.contains(&id) {
                return Err(
                    "RUM application not found or you do not have access to it.".to_string()
                );
            }
        }
        let (start, end) = ch_time_window(args, 24 * 60);
        let metric_cond = if let Some(vital) = arg_str(args, "vital") {
            let lower = vital.trim().to_ascii_lowercase();
            let names = RUM_WEB_VITALS
                .iter()
                .find(|(k, _)| *k == lower)
                .map(|(_, aliases)| aliases.as_slice())
                .ok_or_else(|| "vital must be one of: lcp, inp, cls, fcp, ttfb.".to_string())?;
            let quoted: Vec<String> = names
                .iter()
                .map(|n| format!("'{}'", ch_escape(n)))
                .collect();
            format!("name IN ({})", quoted.join(","))
        } else if let Some(metric_name) = arg_str(args, "metricName") {
            format!("name = '{}'", ch_escape(metric_name))
        } else {
            let quoted: Vec<String> = RUM_WEB_VITALS
                .iter()
                .flat_map(|(_, aliases)| aliases.iter())
                .map(|n| format!("'{}'", ch_escape(n)))
                .collect();
            format!("name IN ({})", quoted.join(","))
        };
        let mut conds = vec![
            metric_cond,
            format!("time >= parseDateTime64BestEffort('{start}')"),
            format!("time <= parseDateTime64BestEffort('{end}')"),
        ];
        if let Some(id) = app_id {
            conds.push(format!("primaryEntityId = '{id}'"));
        } else if let Some(allowed_ids) =
            self.viewer_readable_parent_ids(&["RumApplication"]).await?
        {
            if allowed_ids.is_empty() {
                return Ok(json_outcome(json!({ "webVitals": [], "count": 0 }), 0));
            }
            let list: Vec<String> = allowed_ids.iter().map(|id| format!("'{id}'")).collect();
            conds.push(format!("primaryEntityId IN ({})", list.join(",")));
        }
        let query = ChSelectQuery::new(
            "name, quantile(0.75)(value) AS p75, avg(value) AS avgValue, count() AS samples",
            "MetricItemV3",
            conds,
            "GROUP BY name ORDER BY name ASC LIMIT 20",
        );
        let rows = self.run_ch_select(&query).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "webVitals": rows, "count": n }), n))
    }

    pub(super) async fn tool_ch_containers(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let resource_type = arg_str(args, "resourceType");
        if let Some(rt) = resource_type {
            if !matches!(rt, "DockerHost" | "PodmanHost") {
                return Err("resourceType must be DockerHost or PodmanHost.".to_string());
            }
        }
        let host_id =
            parse_optional_uuid_arg(args, &["resourceId", "hostId", "serviceId"], "resourceId")?;
        if let (Some(id), Some((service, props))) = (host_id, &self.viewer_resource_access) {
            let tables: &[&str] = match resource_type {
                Some(rt) => &[rt],
                None => &["DockerHost", "PodmanHost"],
            };
            let mut allowed = false;
            for table in tables {
                let readable = self
                    .viewer_filter_readable_ids(service, props, table, &[id])
                    .await?;
                if readable.contains(&id) {
                    allowed = true;
                    break;
                }
            }
            if !allowed {
                return Err("Host not found or you do not have access to it.".to_string());
            }
        }
        let order_col = match arg_str(args, "sortBy") {
            None | Some("cpu") => "maxCpu",
            Some("memory") => "maxMemory",
            Some("restarts") => "restarts",
            Some(_) => return Err("sortBy must be cpu, memory, or restarts.".to_string()),
        };
        let limit = arg_limit(args, 30, 100);
        let (start, end) = ch_time_window(args, 60);
        let mut conds = vec![
            "name LIKE 'container.%'".to_string(),
            format!("time >= parseDateTime64BestEffort('{start}')"),
            format!("time <= parseDateTime64BestEffort('{end}')"),
        ];
        if let Some(id) = host_id {
            conds.push(format!(
                "(primaryEntityId = '{id}' OR has(entityKeys, '{id}'))"
            ));
        } else {
            let tables: &[&str] = match resource_type {
                Some(rt) => &[rt],
                None => &["DockerHost", "PodmanHost"],
            };
            if let Some(allowed_ids) = self.viewer_readable_parent_ids(tables).await? {
                if allowed_ids.is_empty() {
                    return Ok(json_outcome(json!({ "containers": [], "count": 0 }), 0));
                }
                let list: Vec<String> = allowed_ids.iter().map(|id| format!("'{id}'")).collect();
                let joined = list.join(",");
                conds.push(format!(
                    "(primaryEntityId IN ({joined}) OR hasAny(entityKeys, [{joined}]))"
                ));
            }
        }
        let query = ChSelectQuery::new(
            "if(attributes['resource.container.name'] != '', attributes['resource.container.name'], containerEntityKey) AS containerName, \
             any(attributes['resource.container.image.name']) AS imageName, \
             primaryEntityId AS resourceId, \
             avgIf(value, name IN ('container.cpu.utilization', 'container.cpu.usage')) AS avgCpu, \
             maxIf(value, name IN ('container.cpu.utilization', 'container.cpu.usage')) AS maxCpu, \
             maxIf(value, name IN ('container.memory.percent', 'container.memory.usage')) AS maxMemory, \
             greatest(maxIf(value, name = 'container.restarts') - minIf(value, name = 'container.restarts'), 0) AS restarts, \
             max(time) AS lastSeenAt, \
             count() AS samples",
            "MetricItemV3",
            conds,
            format!("GROUP BY containerName, primaryEntityId ORDER BY {order_col} DESC NULLS LAST, samples DESC LIMIT {limit}"),
        );
        let rows = self.run_ch_select(&query).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "containers": rows, "count": n }), n))
    }

    pub(super) async fn tool_ch_network_transceivers(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let device_id =
            parse_optional_uuid_arg(args, &["networkDeviceId", "resourceId"], "networkDeviceId")?;
        if let (Some(id), Some((service, props))) = (device_id, &self.viewer_resource_access) {
            let readable = self
                .viewer_filter_readable_ids(service, props, "NetworkDevice", &[id])
                .await?;
            if !readable.contains(&id) {
                return Err("Network device not found or you do not have access to it.".to_string());
            }
        }
        let (start, end) = ch_time_window(args, 24 * 60);
        let limit = arg_limit(args, 50, 200);
        let iface_expr = "coalesce(\
            nullIf(attributes['interface.name'], ''), \
            nullIf(attributes['network.interface.name'], ''), \
            nullIf(attributes['transceiver.interface'], ''), \
            attributes['ifName']\
        )";
        let mut conds = vec![
            "name LIKE '%transceiver%'".to_string(),
            format!("time >= parseDateTime64BestEffort('{start}')"),
            format!("time <= parseDateTime64BestEffort('{end}')"),
        ];
        if let Some(id) = device_id {
            conds.push(format!("primaryEntityId = '{id}'"));
        } else if let Some(allowed_ids) =
            self.viewer_readable_parent_ids(&["NetworkDevice"]).await?
        {
            if allowed_ids.is_empty() {
                return Ok(json_outcome(json!({ "transceivers": [], "count": 0 }), 0));
            }
            let list: Vec<String> = allowed_ids.iter().map(|id| format!("'{id}'")).collect();
            conds.push(format!("primaryEntityId IN ({})", list.join(",")));
        }
        if let Some(iface) = arg_str(args, "interfaceName") {
            conds.push(format!(
                "lowerUTF8({iface_expr}) = '{}'",
                ch_escape(&iface.trim().to_ascii_lowercase())
            ));
        }
        let query = ChSelectQuery::new(
            format!(
                "primaryEntityId AS networkDeviceId, \
                 {iface_expr} AS interfaceName, \
                 coalesce(nullIf(attributes['transceiver.name'], ''), nullIf(attributes['sensor.name'], ''), '') AS transceiverName, \
                 name, \
                 avg(value) AS avgValue, \
                 min(value) AS minValue, \
                 max(value) AS maxValue, \
                 count() AS samples"
            ),
            "MetricItemV3",
            conds,
            format!("GROUP BY primaryEntityId, interfaceName, transceiverName, name ORDER BY networkDeviceId ASC, interfaceName ASC, name ASC LIMIT {limit}"),
        );
        let rows = self.run_ch_select(&query).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "transceivers": rows, "count": n }), n))
    }

    pub(super) async fn tool_ch_feature_flag_impact(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let ch = self
            .clickhouse
            .as_deref()
            .and_then(ClickHouseQueryClient::native_client)
            .ok_or_else(|| {
                "ClickHouse client is not configured for feature flag impact analysis.".to_string()
            })?;

        let (start, end) = parse_feature_flag_time_range(args)?;
        let service_id = arg_str(args, "serviceId").map(ToString::to_string);
        let flag_key = arg_str(args, "flagKey");
        let only_regressions = args
            .get("onlyRegressions")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let limit = usize::try_from(
            args.get("limit")
                .and_then(Value::as_i64)
                .unwrap_or(DEFAULT_FLAG_LIMIT)
                .clamp(1, MAX_FLAG_LIMIT),
        )
        .unwrap_or(DEFAULT_FLAG_LIMIT as usize);

        // Leave out company AI tools' chats unless this caller may read them.
        let excluded_ai_services: Vec<String> = if self.reads_company_ai_chats {
            Vec::new()
        } else {
            crate::insight_scan::restricted_service_ids(&self.pool, self.caller.project_id)
                .await
                .map_err(|error| {
                    tracing::warn!(%error, "the company AI tools' services were not read");
                    COMPANY_AI_CHATS_NOT_LEFT_OUT_MESSAGE.to_string()
                })?
                .into_iter()
                .collect()
        };
        let excluded_opt =
            (!excluded_ai_services.is_empty()).then_some(excluded_ai_services.as_slice());
        let requested_ids: Option<Vec<String>> = service_id.map(|id| vec![id]);

        let (spans, rum) = match &self.telemetry_scopes {
            Some(scopes) => {
                let Some(span_scope) = scopes.get(SPANS_TABLE) else {
                    return Err(TELEMETRY_NOT_HELD_MESSAGE.to_string());
                };
                let spans = span_scope.to_service_filter(requested_ids.as_deref(), excluded_opt);
                let rum = scopes
                    .get("RumSessionV1")
                    .map(|scope| scope.to_service_filter(requested_ids.as_deref(), None));
                (spans, rum)
            }
            None => {
                let spans = TelemetryScope::project_wide()
                    .to_service_filter(requested_ids.as_deref(), excluded_opt);
                let rum = Some(
                    TelemetryScope::project_wide()
                        .to_service_filter(requested_ids.as_deref(), None),
                );
                (spans, rum)
            }
        };

        let project_id = self.caller.project_id.to_string();
        let cohorts = cohorts::read(
            ch,
            &FeatureFlagCohortRequest {
                project_id: &project_id,
                start,
                end,
                spans,
                rum,
                flag_key,
            },
        )
        .await
        .map_err(|error| format!("ClickHouse query failed: {error}"))?;

        let names = self
            .read_feature_flag_service_names(&cohorts.service_ids())
            .await;
        let compared = cohorts.compare(&names, 1.0);
        let mut comparisons = compared.comparisons;
        if only_regressions {
            comparisons.retain(|comparison| comparison.verdict == Verdict::Regression);
        }
        let found = comparisons.len();
        comparisons.truncate(limit);
        let was_truncated = found > comparisons.len() || compared.truncated_flags;
        let (serialized, _citation) =
            format_comparisons(&comparisons, flag_key, only_regressions, was_truncated);
        Ok(ToolExecutionOutcome {
            success: true,
            text: serialized.text,
            row_count: Some(serialized.row_count),
            error_message: None,
        })
    }

    pub(super) async fn read_feature_flag_service_names(
        &self,
        ids: &[String],
    ) -> HashMap<String, String> {
        let valid_uuids: Vec<Uuid> = ids
            .iter()
            .filter_map(|id| Uuid::parse_str(id.trim()).ok())
            .collect::<HashSet<Uuid>>()
            .into_iter()
            .collect();
        if valid_uuids.is_empty() {
            return HashMap::new();
        }
        if let Some((service, props)) = &self.viewer_resource_access {
            if let Some(table) = ou_db_pg::find_table("Service") {
                let id_values: Vec<Value> = valid_uuids
                    .iter()
                    .map(|id| Value::String(id.to_string()))
                    .collect();
                let mut query = Map::new();
                query.insert(
                    "projectId".to_string(),
                    Value::String(self.caller.project_id.to_string()),
                );
                query.insert(
                    "_id".to_string(),
                    json!({ "_type": "Includes", "value": id_values }),
                );
                let mut select = Map::new();
                select.insert("_id".to_string(), Value::Bool(true));
                select.insert("name".to_string(), Value::Bool(true));
                let limit = u32::try_from(valid_uuids.len()).unwrap_or(u32::MAX);
                if let Ok(found) = service
                    .find_by(table, query, Some(&select), None, 0, limit, props, false)
                    .await
                {
                    return found
                        .rows
                        .into_iter()
                        .filter_map(|row| {
                            let id = row.get("_id").and_then(Value::as_str)?;
                            let name = row.get("name").and_then(Value::as_str)?;
                            Some((id.to_lowercase(), name.to_string()))
                        })
                        .collect();
                }
            }
            return HashMap::new();
        }

        let rows = sqlx::query(
            r#"SELECT "_id"::text AS id, "name"
               FROM "Service"
               WHERE "projectId" = $1 AND "_id" = ANY($2::uuid[]) AND "deletedAt" IS NULL"#,
        )
        .bind(self.caller.project_id)
        .bind(&valid_uuids)
        .fetch_all(&self.pool)
        .await;
        match rows {
            Ok(rows) => rows
                .into_iter()
                .filter_map(|row| {
                    let id: String = row.try_get("id").ok()?;
                    let name: String = row.try_get("name").ok()?;
                    Some((id.to_lowercase(), name))
                })
                .collect(),
            Err(error) => {
                tracing::debug!(%error, "query_feature_flag_impact: could not resolve service names");
                HashMap::new()
            }
        }
    }

    pub(super) async fn tool_ch_threat_intel(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let values: Vec<String> = args
            .get("values")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| format!("'{}'", ch_escape(&s.to_lowercase())))
                    .collect()
            })
            .unwrap_or_default();
        if values.is_empty() {
            return Ok(json_outcome(json!({ "indicators": [], "count": 0 }), 0));
        }
        let query = ChSelectQuery::new(
            "indicatorValue, argMax(indicatorType, version) AS indicatorType, \
             argMax(confidence, version) AS confidence, argMax(feedName, version) AS source",
            "ThreatIntelIndicatorItemV1",
            vec![format!("lowerUTF8(indicatorValue) IN ({})", values.join(","))],
            "GROUP BY feedId, indicatorValue, stixId \
             HAVING argMax(revoked, version) = false \
                AND argMax(retentionDate, version) >= now() \
                AND (argMax(validFrom, version) = toDateTime64(0, 9) OR argMax(validFrom, version) <= now()) \
                AND (argMax(validUntil, version) = toDateTime64(0, 9) OR argMax(validUntil, version) >= now()) \
             LIMIT 50",
        );
        let rows = self.run_ch_select(&query).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "indicators": rows, "count": n }), n))
    }

    // --- Run-Only Tools ---
}

#[cfg(test)]
#[path = "clickhouse_tools_tests.rs"]
mod coverage_tests;
