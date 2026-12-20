//! ClickHouse telemetry and security tool handlers on [`PgClickHouseToolExecutor`].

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

impl PgClickHouseToolExecutor {
    pub(super) async fn run_ch_query(&self, sql: &str) -> Result<Vec<Value>, String> {
        let Some(ch) = &self.clickhouse else {
            return Err(
                "ClickHouse query client is not configured for telemetry tool execution."
                    .to_string(),
            );
        };
        let sql = self.scoped_ch_sql(sql)?;
        let sql = self.without_company_ai_chats(sql).await?;
        ch.query_json_rows(&sql).await
    }

    pub(super) async fn tool_ch_search_logs(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 50, 200);
        let (start, end) = ch_time_window(args, 60);
        let mut conds = vec![
            format!("projectId = '{}'", self.caller.project_id),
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
        let sql = format!(
            "SELECT time, primaryEntityId AS serviceId, severityText, traceId, spanId, body FROM LogItemV3 WHERE {} ORDER BY time DESC LIMIT {limit}",
            conds.join(" AND ")
        );
        let rows = self.run_ch_query(&sql).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "logs": rows, "count": n }), n))
    }

    pub(super) async fn tool_ch_log_histogram(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (start, end) = ch_time_window(args, 60);
        let mut conds = vec![
            format!("projectId = '{}'", self.caller.project_id),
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
        let sql = format!(
            "SELECT toStartOfInterval(time, INTERVAL 5 MINUTE) AS bucket, severityText, count() AS count FROM LogItemV3 WHERE {} GROUP BY bucket, severityText ORDER BY bucket ASC LIMIT 200",
            conds.join(" AND ")
        );
        let rows = self.run_ch_query(&sql).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "buckets": rows, "count": n }), n))
    }

    pub(super) async fn tool_ch_query_metrics(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (start, end) = ch_time_window(args, 60);
        let mut conds = vec![
            format!("projectId = '{}'", self.caller.project_id),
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
        let sql = format!(
            "SELECT name, {agg} AS value, count() AS sampleCount FROM MetricItemV3 WHERE {} GROUP BY name ORDER BY sampleCount DESC LIMIT 50",
            conds.join(" AND ")
        );
        let rows = self.run_ch_query(&sql).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "metrics": rows, "count": n }), n))
    }

    pub(super) async fn tool_ch_baseline_anomaly(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let metric_name = arg_str(args, "metricName").unwrap_or("");
        let (start, end) = ch_time_window(args, 60);
        let sql = format!(
            "SELECT name, avg(value) AS recentAvg, max(value) AS recentMax, count() AS samples FROM MetricItemV3 WHERE projectId = '{}' AND name = '{}' AND time >= parseDateTime64BestEffort('{start}') AND time <= parseDateTime64BestEffort('{end}') GROUP BY name LIMIT 10",
            self.caller.project_id,
            ch_escape(metric_name)
        );
        let rows = self.run_ch_query(&sql).await?;
        let n = rows.len();
        Ok(json_outcome(
            json!({ "metricName": metric_name, "observations": rows, "count": n }),
            n,
        ))
    }

    pub(super) async fn tool_ch_query_traces(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 25, 100);
        let (start, end) = ch_time_window(args, 60);
        let mut conds = vec![
            format!("projectId = '{}'", self.caller.project_id),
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
        let sql = format!(
            "SELECT primaryEntityId AS serviceId, name, count() AS spanCount, avg(durationUnixNano) / 1000000.0 AS avgDurationMs, quantile(0.99)(durationUnixNano) / 1000000.0 AS p99DurationMs, countIf(statusCode = 2) AS errorCount FROM SpanItemV3 WHERE {} GROUP BY primaryEntityId, name ORDER BY errorCount DESC, p99DurationMs DESC LIMIT {limit}",
            conds.join(" AND ")
        );
        let rows = self.run_ch_query(&sql).await?;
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
        let sql = format!(
            "SELECT traceId, spanId, parentSpanId, primaryEntityId AS serviceId, name, kind, startTime, durationUnixNano, statusCode, statusMessage FROM SpanItemV3 WHERE projectId = '{}' AND traceId = '{}' ORDER BY startTime ASC LIMIT 200",
            self.caller.project_id,
            ch_escape(trace_id)
        );
        let rows = self.run_ch_query(&sql).await?;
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
        let mut ch_changes = Vec::new();
        if self.clickhouse.is_some() {
            let sql = format!(
                "SELECT _id AS changeId, time, primaryEntityId AS serviceId, title, description AS summary, eventType AS changeType FROM ChangeEventV1 WHERE projectId = '{}' AND time >= parseDateTime64BestEffort('{start}') AND time <= parseDateTime64BestEffort('{end}') ORDER BY time DESC LIMIT {limit}",
                self.caller.project_id
            );
            if let Ok(rows) = self.run_ch_query(&sql).await {
                ch_changes = rows;
            }
        }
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
        .unwrap_or_default();
        let transitions: Vec<Value> = status_rows
            .iter()
            .map(|r| {
                json!({
                    "monitorId": r.try_get::<Uuid, _>("monitorId").map(|u| u.to_string()).unwrap_or_default(),
                    "monitor": r.try_get::<Option<String>, _>("monitorName").ok().flatten(),
                    "status": r.try_get::<Option<String>, _>("statusName").ok().flatten(),
                    "startsAt": r.try_get::<Option<chrono::DateTime<Utc>>, _>("startsAt").ok().flatten().map(|t| t.to_rfc3339()),
                })
            })
            .collect();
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
        let sql = format!(
            "SELECT _id AS changeId, time, primaryEntityId AS serviceId, primaryEntityType, eventType AS changeType, title, description AS summary, attributes FROM ChangeEventV1 WHERE projectId = '{}' AND _id = '{}' LIMIT 1",
            self.caller.project_id,
            ch_escape(change_id)
        );
        let rows = self.run_ch_query(&sql).await?;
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
            |sql| async move { self.run_ch_query(&sql).await },
        )
        .await
    }

    pub(super) async fn tool_ch_rum_web_vitals(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (start, end) = ch_time_window(args, 24 * 60);
        let sql = format!(
            "SELECT name, quantile(0.75)(value) AS p75, count() AS samples FROM MetricItemV3 WHERE projectId = '{}' AND name LIKE 'web.vital%' AND time >= parseDateTime64BestEffort('{start}') AND time <= parseDateTime64BestEffort('{end}') GROUP BY name LIMIT 20",
            self.caller.project_id
        );
        let rows = self.run_ch_query(&sql).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "webVitals": rows, "count": n }), n))
    }

    pub(super) async fn tool_ch_containers(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 30, 100);
        let (start, end) = ch_time_window(args, 60);
        let sql = format!(
            "SELECT name, avg(value) AS avgValue, count() AS samples FROM MetricItemV3 WHERE projectId = '{}' AND name LIKE 'container.%' AND time >= parseDateTime64BestEffort('{start}') AND time <= parseDateTime64BestEffort('{end}') GROUP BY name LIMIT {limit}",
            self.caller.project_id
        );
        let rows = self.run_ch_query(&sql).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "containers": rows, "count": n }), n))
    }

    pub(super) async fn tool_ch_network_transceivers(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (start, end) = ch_time_window(args, 24 * 60);
        let sql = format!(
            "SELECT name, avg(value) AS avgValue, min(value) AS minValue, max(value) AS maxValue FROM MetricItemV3 WHERE projectId = '{}' AND name LIKE '%transceiver%' AND time >= parseDateTime64BestEffort('{start}') AND time <= parseDateTime64BestEffort('{end}') GROUP BY name LIMIT 50",
            self.caller.project_id
        );
        let rows = self.run_ch_query(&sql).await?;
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

    pub(super) async fn tool_ch_profiles(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 25, 100);
        let (start, end) = ch_time_window(args, 60);
        let sql = format!(
            "SELECT profileType, primaryEntityId AS serviceId, count() AS profileCount FROM ProfileItemV3 WHERE projectId = '{}' AND startTime >= parseDateTime64BestEffort('{start}') AND startTime <= parseDateTime64BestEffort('{end}') GROUP BY profileType, primaryEntityId LIMIT {limit}",
            self.caller.project_id
        );
        let rows = self.run_ch_query(&sql).await?;
        let n = rows.len();
        Ok(json_outcome(
            json!({ "tool": tool_name, "profiles": rows, "count": n }),
            n,
        ))
    }

    pub(super) async fn tool_ch_security_events(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 50, 200);
        let (start, end) = ch_time_window(args, 24 * 60);
        let sql = if tool_name == "security_event_summary" {
            format!(
                "SELECT className, severityName, count() AS count FROM SecurityEventItemV1 WHERE projectId = '{}' AND time >= parseDateTime64BestEffort('{start}') AND time <= parseDateTime64BestEffort('{end}') GROUP BY className, severityName ORDER BY count DESC LIMIT {limit}",
                self.caller.project_id
            )
        } else {
            format!(
                "SELECT time, className, severityName, message FROM SecurityEventItemV1 WHERE projectId = '{}' AND time >= parseDateTime64BestEffort('{start}') AND time <= parseDateTime64BestEffort('{end}') ORDER BY time DESC LIMIT {limit}",
                self.caller.project_id
            )
        };
        let rows = self.run_ch_query(&sql).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "events": rows, "count": n }), n))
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
                    .map(|s| format!("'{}'", ch_escape(s)))
                    .collect()
            })
            .unwrap_or_default();
        if values.is_empty() {
            return Ok(json_outcome(json!({ "indicators": [], "count": 0 }), 0));
        }
        let sql = format!(
            "SELECT indicatorValue, indicatorType, confidence, feedName AS source FROM ThreatIntelIndicatorItemV1 WHERE projectId = '{}' AND indicatorValue IN ({}) LIMIT 50",
            self.caller.project_id,
            values.join(",")
        );
        let rows = self.run_ch_query(&sql).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "indicators": rows, "count": n }), n))
    }

    // --- Run-Only Tools ---
}
