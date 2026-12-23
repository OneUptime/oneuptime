//! ClickHouse and PostgreSQL queries for logs, traces, and exceptions monitors.

use super::count_baselines::CountedWindow;
use super::*;
use crate::anomaly::count_history::CountedTelemetry;
use crate::anomaly::exception_reads::CountedExceptions;
use crate::anomaly::payload::{add_baselines, COUNT_BASELINES, EXCEPTION_BASELINES};
use crate::criteria_types::{extra_check_on, is_metric_backed_monitor_type, monitor_type};
use crate::evaluator::EvaluationError;
use crate::grouping::compute_series_fingerprint;
use crate::infra_scoping::{
    ch_in_list, ch_quote, ch_ts, extract_lookback_seconds_with_default, non_empty_str, of_services,
    string_list, DEFAULT_EXCEPTIONS_LOOKBACK_SECONDS, DEFAULT_LOGS_LOOKBACK_SECONDS,
    DEFAULT_TRACES_LOOKBACK_SECONDS,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde_json::{json, Map, Value};
use sqlx::{Postgres, QueryBuilder};
use std::collections::HashSet;
use uuid::Uuid;

/// All that a monitor filters what it counts by, when it filters by more than its rollup knows.
fn narrowed_by(in_rollup: Option<String>, others: Vec<String>) -> Option<String> {
    if others.is_empty() {
        return None;
    }
    let clauses: Vec<String> = in_rollup.into_iter().chain(others).collect();
    Some(clauses.join(" AND "))
}

struct ExceptionGroupCountQuery<'a> {
    project_id: Uuid,
    cfg: Option<&'a Map<String, Value>>,
    allowed_fingerprints: Option<&'a [String]>,
    time_column: &'static str,
    start: DateTime<Utc>,
    now: DateTime<Utc>,
    force_unresolved: bool,
}

impl TelemetryMonitorEvaluator {
    pub(super) async fn query_clickhouse_for_step(
        &self,
        (project_id, monitor_id): (Uuid, Uuid),
        mtype: &str,
        step: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        match mtype {
            monitor_type::LOGS => self.query_logs(project_id, step, now).await,
            monitor_type::TRACES => self.query_traces(project_id, step, now).await,
            monitor_type::EXCEPTIONS => self.query_exceptions(project_id, step, now).await,
            monitor_type::PROFILES => self.query_profiles(project_id, step, now).await,
            monitor_type::SECURITY_EVENTS => {
                self.query_security_events(project_id, step, now).await
            }
            monitor_type::LLM => self.query_llm(project_id, step, now).await,
            mt if is_metric_backed_monitor_type(mt) => {
                self.query_metrics((project_id, monitor_id), mt, step, now)
                    .await
            }
            _ => Ok(json!({ "evaluatedAt": now.to_rfc3339() })),
        }
    }

    async fn query_logs(
        &self,
        project_id: Uuid,
        step: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        let cfg = step.get("logMonitor").and_then(Value::as_object);
        let lookback = extract_lookback_seconds_with_default(
            cfg,
            "lastXSecondsOfLogs",
            None,
            DEFAULT_LOGS_LOOKBACK_SECONDS,
        );
        let start = now - ChronoDuration::seconds(lookback);

        // Whose logs they are, and which severities of them: the rollup of logs knows both.
        let mut whose = vec![format!("projectId = {}", ch_quote(&project_id.to_string()))];
        let mut of_severities: Option<String> = None;
        let mut entity_clause: Option<String> = None;
        let mut problem_clauses = Vec::new();
        let mut group_by_attrs: Vec<String> = Vec::new();
        let mut resolved_by_attrs: Option<&Map<String, Value>> = None;

        if let Some(cfg) = cfg {
            let service_ids = string_list(cfg.get("telemetryServiceIds"));
            if !service_ids.is_empty() {
                whose.push(of_services(&service_ids));
            }
            let entity_keys = string_list(cfg.get("entityKeys"));
            if !entity_keys.is_empty() {
                entity_clause = Some(format!(
                    "hasAny(entityKeys, [{}])",
                    ch_in_list(&entity_keys)
                ));
            }
            let severities = string_list(cfg.get("severityTexts"));
            if !severities.is_empty() {
                of_severities = Some(format!("severityText IN ({})", ch_in_list(&severities)));
            }
            if let Some(body_contains) = non_empty_str(cfg.get("body")) {
                problem_clauses.push(format!(
                    "positionCaseInsensitiveUTF8(ifNull(body, ''), {}) > 0",
                    ch_quote(body_contains)
                ));
            }
            push_attribute_clauses(&mut problem_clauses, cfg.get("attributes"));

            group_by_attrs = string_list(cfg.get("groupByAttributes"))
                .into_iter()
                .take(MAX_GROUP_BY_ATTRS)
                .collect();
            resolved_by_attrs = cfg
                .get("resolvedByAttributes")
                .and_then(Value::as_object)
                .filter(|m| !m.is_empty());
        }

        let mut base_clauses = whose.clone();
        base_clauses.push(format!("time >= {}", ch_ts(start)));
        base_clauses.push(format!("time < {}", ch_ts(now)));
        base_clauses.extend(entity_clause.clone());
        let mut full_problem_clauses = base_clauses.clone();
        full_problem_clauses.extend(of_severities.clone());
        full_problem_clauses.extend(problem_clauses.iter().cloned());

        let payload = if !group_by_attrs.is_empty() {
            let group_exprs: Vec<String> = group_by_attrs
                .iter()
                .enumerate()
                .map(|(i, k)| {
                    format!(
                        "substringUTF8(attributes[{}], 1, 256) AS __group_{i}",
                        ch_quote(k)
                    )
                })
                .collect();
            let group_aliases: Vec<String> = (0..group_by_attrs.len())
                .map(|i| format!("__group_{i}"))
                .collect();

            if let Some(res_attrs) = resolved_by_attrs {
                let mut res_clauses = base_clauses.clone();
                push_attribute_clauses(&mut res_clauses, Some(&Value::Object(res_attrs.clone())));

                let sql = format!(
                    "SELECT countIf(__isProblem = 1) AS groupCount, \
                            if(maxIf(time, __isProblem = 0) > maxIf(time, __isProblem = 1), 1, 0) AS isResolved, \
                            {} \
                     FROM ( \
                       SELECT time, 1 AS __isProblem, {} FROM LogItemV3 WHERE {} \
                       UNION ALL \
                       SELECT time, 0 AS __isProblem, {} FROM LogItemV3 WHERE {} \
                     ) \
                     GROUP BY {} \
                     ORDER BY isResolved ASC, groupCount DESC, {} \
                     LIMIT {MAX_RECOVERED_LOG_GROUPS} BY isResolved",
                    group_aliases.join(", "),
                    group_exprs.join(", "),
                    full_problem_clauses.join(" AND "),
                    group_exprs.join(", "),
                    res_clauses.join(" AND "),
                    group_aliases.join(", "),
                    group_aliases.join(", "),
                );
                let rows = self.query_rows(&sql).await?;
                let mut group_breakdown = Vec::new();
                let mut resolved_groups = Vec::new();
                let mut total_count = 0u64;

                for row in rows {
                    let labels = extract_group_row_labels(&row, &group_by_attrs);
                    let fp = compute_series_fingerprint(&labels);
                    let is_res = json_u64(row.get("isResolved")).unwrap_or(0) == 1;
                    let cnt = json_u64(row.get("groupCount")).unwrap_or(0);
                    if is_res {
                        resolved_groups.push(json!({
                            "fingerprint": fp,
                            "labels": labels,
                        }));
                        continue;
                    }
                    total_count = total_count.saturating_add(cnt);
                    if group_breakdown.len() < MAX_TELEMETRY_GROUPS {
                        group_breakdown.push(json!({
                            "fingerprint": fp,
                            "labels": labels,
                            "count": cnt,
                            "logCount": cnt,
                        }));
                    }
                }
                json!({
                    "logCount": total_count,
                    "groupBreakdown": group_breakdown,
                    "resolvedGroups": resolved_groups,
                    "hasResolvedByAttributes": true,
                    "evaluatedAt": now.to_rfc3339(),
                })
            } else {
                let sql = format!(
                    "SELECT count() AS groupCount, {} \
                     FROM LogItemV3 WHERE {} \
                     GROUP BY {} \
                     ORDER BY groupCount DESC, {} \
                     LIMIT {MAX_TELEMETRY_GROUPS}",
                    group_exprs.join(", "),
                    full_problem_clauses.join(" AND "),
                    group_aliases.join(", "),
                    group_aliases.join(", "),
                );
                let rows = self.query_rows(&sql).await?;
                let mut group_breakdown = Vec::new();
                let mut total_count = 0u64;
                for row in rows {
                    let labels = extract_group_row_labels(&row, &group_by_attrs);
                    let fp = compute_series_fingerprint(&labels);
                    let cnt = json_u64(row.get("groupCount")).unwrap_or(0);
                    total_count = total_count.saturating_add(cnt);
                    group_breakdown.push(json!({
                        "fingerprint": fp,
                        "labels": labels,
                        "count": cnt,
                        "logCount": cnt,
                    }));
                }
                json!({
                    "logCount": total_count,
                    "groupBreakdown": group_breakdown,
                    "evaluatedAt": now.to_rfc3339(),
                })
            }
        } else {
            let sql = format!(
                "SELECT count() AS cnt FROM LogItemV3 WHERE {}",
                full_problem_clauses.join(" AND ")
            );
            let count = self.query_single_u64(&sql, "cnt").await?;
            let mut payload = json!({
                "logCount": count,
                "evaluatedAt": now.to_rfc3339(),
            });
            problem_clauses.extend(entity_clause);
            let counted = CountedTelemetry {
                rollup: "LogCountBaseline",
                sum: match &of_severities {
                    Some(severities) => format!("countMergeIf(logCountState, {severities})"),
                    None => "countMerge(logCountState)".to_string(),
                },
                scope: whose.join(" AND "),
                rows: "LogItemV3",
                time: "time",
                narrowed_by: narrowed_by(of_severities, problem_clauses),
            };
            let window = CountedWindow {
                end: now,
                seconds: lookback,
            };
            let normal = self
                .read_count_baselines(step, extra_check_on::LOG_COUNT, &counted, window)
                .await;
            add_baselines(&mut payload, COUNT_BASELINES, &normal);
            payload
        };

        Ok(payload)
    }

    async fn query_traces(
        &self,
        project_id: Uuid,
        step: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        let cfg = step.get("traceMonitor").and_then(Value::as_object);
        let lookback = extract_lookback_seconds_with_default(
            cfg,
            "lastXSecondsOfSpans",
            None,
            DEFAULT_TRACES_LOOKBACK_SECONDS,
        );
        let start = now - ChronoDuration::seconds(lookback);

        // Whose spans they are, and with which status: the rollup of spans knows both.
        let mut whose = vec![format!("projectId = {}", ch_quote(&project_id.to_string()))];
        let mut of_statuses: Option<String> = None;
        let mut other_clauses = Vec::new();
        let mut group_by_attrs: Vec<String> = Vec::new();

        if let Some(cfg) = cfg {
            let service_ids = string_list(cfg.get("telemetryServiceIds"));
            if !service_ids.is_empty() {
                whose.push(of_services(&service_ids));
            }
            let entity_keys = string_list(cfg.get("entityKeys"));
            if !entity_keys.is_empty() {
                other_clauses.push(format!(
                    "hasAny(entityKeys, [{}])",
                    ch_in_list(&entity_keys)
                ));
            }
            if let Some(span_name) = non_empty_str(cfg.get("spanName")) {
                other_clauses.push(format!(
                    "positionCaseInsensitiveUTF8(ifNull(name, ''), {}) > 0",
                    ch_quote(span_name)
                ));
            }
            let statuses = parse_span_status_codes(cfg.get("spanStatuses"));
            if !statuses.is_empty() {
                let list: Vec<String> = statuses.iter().map(i32::to_string).collect();
                of_statuses = Some(format!("statusCode IN ({})", list.join(", ")));
            }
            if let Some(min_ms) = cfg
                .get("minimumDurationInMs")
                .and_then(|v| {
                    v.as_f64()
                        .or_else(|| v.as_str()?.trim().parse::<f64>().ok())
                })
                .filter(|&ms| ms.is_finite() && ms > 0.0)
            {
                let min_ns = (min_ms * 1_000_000.0).round() as u64;
                other_clauses.push(format!("durationUnixNano >= {min_ns}"));
            }
            push_attribute_clauses(&mut other_clauses, cfg.get("attributes"));

            group_by_attrs = string_list(cfg.get("groupByAttributes"))
                .into_iter()
                .take(MAX_GROUP_BY_ATTRS)
                .collect();
        }
        let mut clauses = whose.clone();
        clauses.push(format!("startTime >= {}", ch_ts(start)));
        clauses.push(format!("startTime < {}", ch_ts(now)));
        clauses.extend(of_statuses.clone());
        clauses.extend(other_clauses.iter().cloned());

        let payload = if !group_by_attrs.is_empty() {
            let group_exprs: Vec<String> = group_by_attrs
                .iter()
                .enumerate()
                .map(|(i, k)| {
                    format!(
                        "substringUTF8(attributes[{}], 1, 256) AS __group_{i}",
                        ch_quote(k)
                    )
                })
                .collect();
            let group_aliases: Vec<String> = (0..group_by_attrs.len())
                .map(|i| format!("__group_{i}"))
                .collect();

            let sql = format!(
                "SELECT count() AS groupCount, \
                        argMax(attributes['resource.device.name'], startTime) AS __ctx_dev_name, \
                        argMax(attributes['resource.device.model.name'], startTime) AS __ctx_dev_model, \
                        {} \
                 FROM SpanItemV3 WHERE {} \
                 GROUP BY {} \
                 ORDER BY groupCount DESC, {} \
                 LIMIT {MAX_TELEMETRY_GROUPS}",
                group_exprs.join(", "),
                clauses.join(" AND "),
                group_aliases.join(", "),
                group_aliases.join(", "),
            );
            let rows = self.query_rows(&sql).await?;
            let mut group_breakdown = Vec::new();
            let mut seen_fps: HashSet<String> = HashSet::new();
            let mut total_count = 0u64;

            for row in rows {
                let labels = extract_group_row_labels(&row, &group_by_attrs);
                let fp = compute_series_fingerprint(&labels);
                let cnt = json_u64(row.get("groupCount")).unwrap_or(0);
                total_count = total_count.saturating_add(cnt);
                seen_fps.insert(fp.clone());

                let mut ctx = Map::new();
                if let Some(dn) = non_empty_str(row.get("__ctx_dev_name")) {
                    ctx.insert("device.name".to_string(), Value::String(dn.to_string()));
                }
                if let Some(dm) = non_empty_str(row.get("__ctx_dev_model")) {
                    ctx.insert(
                        "device.model.name".to_string(),
                        Value::String(dm.to_string()),
                    );
                }
                let mut entry = json!({
                    "fingerprint": fp,
                    "labels": labels,
                    "count": cnt,
                    "spanCount": cnt,
                });
                if !ctx.is_empty() {
                    if let Some(obj) = entry.as_object_mut() {
                        obj.insert("context".to_string(), Value::Object(ctx));
                    }
                }
                group_breakdown.push(entry);
            }

            // Quiet-group absence (`TraceGroupAbsence.ts`): when grouped and any criteria
            // can match 0, inject expected groups seen in the prior 7 days with count = 0.
            let mut is_quiet_window = false;
            if step_criteria_can_match_zero(step) {
                let history_start = start - ChronoDuration::days(7);
                let mut hist_clauses = clauses.clone();
                hist_clauses
                    .retain(|c| !c.starts_with("startTime >=") && !c.starts_with("startTime < "));
                hist_clauses.push(format!("startTime >= {}", ch_ts(history_start)));
                hist_clauses.push(format!("startTime < {}", ch_ts(start)));
                let non_empty_having: Vec<String> =
                    group_aliases.iter().map(|a| format!("{a} != ''")).collect();
                let hist_sql = format!(
                    "SELECT {}, \
                            argMax(attributes['resource.device.name'], startTime) AS __ctx_dev_name, \
                            argMax(attributes['resource.device.model.name'], startTime) AS __ctx_dev_model \
                     FROM SpanItemV3 WHERE {} \
                     GROUP BY {} \
                     HAVING ({}) \
                     ORDER BY max(startTime) DESC \
                     LIMIT 1000",
                    group_exprs.join(", "),
                    hist_clauses.join(" AND "),
                    group_aliases.join(", "),
                    non_empty_having.join(" OR "),
                );
                if let Ok(hist_rows) = self.query_rows(&hist_sql).await {
                    for hrow in hist_rows {
                        if group_breakdown.len() >= MAX_TELEMETRY_GROUPS {
                            break;
                        }
                        let labels = extract_group_row_labels(&hrow, &group_by_attrs);
                        let fp = compute_series_fingerprint(&labels);
                        if !seen_fps.insert(fp.clone()) {
                            continue;
                        }
                        let mut ctx = Map::new();
                        if let Some(dn) = non_empty_str(hrow.get("__ctx_dev_name")) {
                            ctx.insert("device.name".to_string(), Value::String(dn.to_string()));
                        }
                        if let Some(dm) = non_empty_str(hrow.get("__ctx_dev_model")) {
                            ctx.insert(
                                "device.model.name".to_string(),
                                Value::String(dm.to_string()),
                            );
                        }
                        let mut entry = json!({
                            "fingerprint": fp,
                            "labels": labels,
                            "count": 0,
                            "spanCount": 0,
                            "isQuiet": true,
                        });
                        if !ctx.is_empty() {
                            if let Some(obj) = entry.as_object_mut() {
                                obj.insert("context".to_string(), Value::Object(ctx));
                            }
                        }
                        group_breakdown.push(entry);
                    }
                    if total_count == 0 && !group_breakdown.is_empty() {
                        is_quiet_window = true;
                    }
                }
            }

            json!({
                "spanCount": total_count,
                "groupBreakdown": group_breakdown,
                "isQuietWindow": is_quiet_window,
                "evaluatedAt": now.to_rfc3339(),
            })
        } else {
            let sql = format!(
                "SELECT count() AS cnt FROM SpanItemV3 WHERE {}",
                clauses.join(" AND ")
            );
            let count = self.query_single_u64(&sql, "cnt").await?;
            let mut payload = json!({
                "spanCount": count,
                "evaluatedAt": now.to_rfc3339(),
            });
            let counted = CountedTelemetry {
                rollup: "SpanCountBaseline",
                sum: match &of_statuses {
                    Some(statuses) => format!("countMergeIf(spanCountState, {statuses})"),
                    None => "countMerge(spanCountState)".to_string(),
                },
                scope: whose.join(" AND "),
                rows: "SpanItemV3",
                time: "startTime",
                narrowed_by: narrowed_by(of_statuses, other_clauses),
            };
            let window = CountedWindow {
                end: now,
                seconds: lookback,
            };
            let normal = self
                .read_count_baselines(step, extra_check_on::SPAN_COUNT, &counted, window)
                .await;
            add_baselines(&mut payload, COUNT_BASELINES, &normal);
            payload
        };

        Ok(payload)
    }

    async fn query_exceptions(
        &self,
        project_id: Uuid,
        step: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        let cfg = step.get("exceptionMonitor").and_then(Value::as_object);
        let lookback = extract_lookback_seconds_with_default(
            cfg,
            "lastXSecondsOfExceptions",
            None,
            DEFAULT_EXCEPTIONS_LOOKBACK_SECONDS,
        );
        let start = now - ChronoDuration::seconds(lookback);
        let prev_24h_start = start - ChronoDuration::seconds(86_400);
        let baseline_start = start - ChronoDuration::days(30);

        let service_ids = cfg
            .map(|c| string_list(c.get("telemetryServiceIds")))
            .unwrap_or_default();
        let entity_keys = cfg
            .map(|c| string_list(c.get("entityKeys")))
            .unwrap_or_default();

        // Check `exceptionTypes \ excludedExceptionTypes` short-circuit (`#14431` Finding 3).
        let ex_types = cfg
            .map(|c| string_list(c.get("exceptionTypes")))
            .unwrap_or_default();
        let excluded_types = cfg
            .map(|c| string_list(c.get("excludedExceptionTypes")))
            .unwrap_or_default();
        let excluded_set: HashSet<String> = excluded_types.iter().cloned().collect();
        let kept_types: Vec<String> = ex_types
            .iter()
            .filter(|t| !excluded_set.contains(*t))
            .cloned()
            .collect();
        if !ex_types.is_empty() && kept_types.is_empty() {
            return Ok(json!({
                "exceptionCount": 0,
                "newExceptionCount": 0,
                "regressedExceptionCount": 0,
                "exceptionCountIncreasePercent": 0.0,
                "exceptionCountBaseline": 0.0,
                "sessionCount": 0,
                "sessionsWithExceptionsCount": 0,
                "sessionsWithExceptionsPercent": Value::Null,
                "installCount": 0,
                "installsWithExceptionsCount": 0,
                "installsWithExceptionsPercent": Value::Null,
                "evaluatedAt": now.to_rfc3339(),
            }));
        }

        let mut base_filters = vec![format!("projectId = {}", ch_quote(&project_id.to_string()))];
        let mut fallback_base_filters = base_filters.clone();

        if let Some(cfg) = cfg {
            if !service_ids.is_empty() {
                let c = format!("primaryEntityId IN ({})", ch_in_list(&service_ids));
                base_filters.push(c.clone());
                fallback_base_filters.push(c);
            }
            if !entity_keys.is_empty() {
                base_filters.push(format!(
                    "hasAny(entityKeys, [{}])",
                    ch_in_list(&entity_keys)
                ));
            }
            let environments = string_list(cfg.get("environments"));
            if !environments.is_empty() {
                base_filters.push(format!("environment IN ({})", ch_in_list(&environments)));
            }
            if cfg.get("unhandledOnly").and_then(Value::as_bool) == Some(true)
                || cfg
                    .get("handling")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.eq_ignore_ascii_case("unhandled"))
            {
                base_filters.push("escaped = true".to_string());
            }
            if !kept_types.is_empty() {
                let c = format!("exceptionType IN ({})", ch_in_list(&kept_types));
                base_filters.push(c.clone());
                fallback_base_filters.push(c);
            } else if let Some(ex_type) = non_empty_str(cfg.get("exceptionType")) {
                let c = format!(
                    "positionCaseInsensitiveUTF8(ifNull(exceptionType, ''), {}) > 0",
                    ch_quote(ex_type)
                );
                base_filters.push(c.clone());
                fallback_base_filters.push(c);
            } else if !excluded_types.is_empty() {
                let c = format!(
                    "(isNull(exceptionType) OR exceptionType NOT IN ({}))",
                    ch_in_list(&excluded_types)
                );
                base_filters.push(c.clone());
                fallback_base_filters.push(c);
            }
            if let Some(msg) = non_empty_str(cfg.get("message")) {
                let c = format!(
                    "positionCaseInsensitiveUTF8(ifNull(message, ''), {}) > 0",
                    ch_quote(msg)
                );
                base_filters.push(c.clone());
                fallback_base_filters.push(c);
            }
            push_attribute_clauses(&mut base_filters, cfg.get("attributes"));
            push_attribute_clauses(&mut fallback_base_filters, cfg.get("attributes"));
        }

        // Load excluded resolved/archived fingerprints from PG `"TelemetryException"`
        // (`ExceptionMonitorExclusion.ts`: default excludes both resolved and archived).
        let include_resolved = cfg
            .and_then(|c| c.get("includeResolved"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let include_archived = cfg
            .and_then(|c| c.get("includeArchived"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let excluded_fps = if !include_resolved || !include_archived {
            self.load_excluded_exception_fingerprints(
                project_id,
                !include_resolved,
                !include_archived,
            )
            .await
        } else {
            HashSet::new()
        };

        let base_where = base_filters.join(" AND ");
        let fallback_where = fallback_base_filters.join(" AND ");

        // Current window exception count (with excluded fingerprint subtraction via GROUP BY).
        let (
            exception_count,
            sessions_with_exceptions_raw,
            installs_with_exceptions_raw,
            active_where,
        ) = self
            .query_exception_window_counts(&base_where, &fallback_where, start, now, &excluded_fps)
            .await?;

        // Total sessions & installs over the same window from SpanItemV3.
        let mut span_clauses = vec![
            format!("projectId = {}", ch_quote(&project_id.to_string())),
            format!("startTime >= {}", ch_ts(start)),
            format!("startTime < {}", ch_ts(now)),
        ];
        if !service_ids.is_empty() {
            span_clauses.push(format!("primaryEntityId IN ({})", ch_in_list(&service_ids)));
        }
        if !entity_keys.is_empty() {
            span_clauses.push(format!(
                "hasAny(entityKeys, [{}])",
                ch_in_list(&entity_keys)
            ));
        }
        let span_sql = format!(
            "SELECT uniqExactIf(sessionId, sessionId != '') AS totalSessions, \
                    uniqExactIf({STORED_APP_INSTALL_SQL}, {STORED_APP_INSTALL_SQL} != '') AS totalInstalls \
             FROM SpanItemV3 WHERE {}",
            span_clauses.join(" AND ")
        );
        let span_rows = self.query_rows(&span_sql).await.unwrap_or_default();
        let span_row = span_rows.first();
        let total_sessions = span_row
            .and_then(|r| json_u64(r.get("totalSessions")))
            .unwrap_or(0);
        let total_installs = span_row
            .and_then(|r| json_u64(r.get("totalInstalls")))
            .unwrap_or(0);

        let sessions_with_exceptions_count = sessions_with_exceptions_raw.min(total_sessions);
        let sessions_with_exceptions_percent =
            share_with_exceptions_percent(sessions_with_exceptions_raw, total_sessions);
        let installs_with_exceptions_count = installs_with_exceptions_raw.min(total_installs);
        let installs_with_exceptions_percent =
            share_with_exceptions_percent(installs_with_exceptions_raw, total_installs);

        // 24-hour scaled Increase % (`ExceptionMonitorEvaluation.ts`):
        // Compare against [start - 86400s, start) scaled to the monitor's window.
        let prev_24h_count = self
            .query_exception_total_excluding(&active_where, prev_24h_start, start, &excluded_fps)
            .await?;
        let usual = (prev_24h_count as f64) * (lookback as f64) / 86_400.0;
        let baseline_rounded = (usual * 100.0).round() / 100.0;
        let denom = usual.max(1.0);
        let increase_pct: f64 = if (exception_count as f64) <= denom {
            0.0
        } else {
            (((exception_count as f64) - denom) / denom * 100.0).round()
        };

        // Read new & regressed exception group counts from PG `"TelemetryException"` when
        // populated, falling back to filtered CH `ExceptionItemV3` fingerprint diff otherwise.
        let entity_key_fps = if !entity_keys.is_empty() {
            Some(
                self.query_window_exception_fingerprints(&active_where, start, now)
                    .await
                    .unwrap_or_default(),
            )
        } else {
            None
        };
        let (pg_has_groups, pg_new_count, regressed_count) = self
            .query_pg_exception_groups(project_id, cfg, entity_key_fps.as_deref(), start, now)
            .await?;

        let new_count = if pg_has_groups {
            pg_new_count
        } else {
            let new_sql = format!(
                "SELECT DISTINCT fingerprint AS fp FROM ExceptionItemV3 \
                 WHERE {active_where} AND time >= {} AND time < {} \
                   AND fingerprint != '' \
                   AND fingerprint NOT IN ( \
                     SELECT DISTINCT fingerprint FROM ExceptionItemV3 \
                     WHERE {active_where} AND time >= {} AND time < {} \
                   ) \
                 LIMIT 10000",
                ch_ts(start),
                ch_ts(now),
                ch_ts(baseline_start),
                ch_ts(start)
            );
            let rows = self.query_rows(&new_sql).await.unwrap_or_default();
            rows.iter()
                .filter_map(|r| r.get("fp").and_then(Value::as_str))
                .filter(|fp| !excluded_fps.contains(*fp))
                .count() as u64
        };

        let mut payload = json!({
            "exceptionCount": exception_count,
            "newExceptionCount": new_count,
            "regressedExceptionCount": regressed_count,
            "exceptionCountIncreasePercent": increase_pct,
            "exceptionCountBaseline": baseline_rounded,
            "sessionCount": total_sessions,
            "sessionsWithExceptionsCount": sessions_with_exceptions_count,
            "sessionsWithExceptionsPercent": sessions_with_exceptions_percent,
            "installCount": total_installs,
            "installsWithExceptionsCount": installs_with_exceptions_count,
            "installsWithExceptionsPercent": installs_with_exceptions_percent,
            "evaluatedAt": now.to_rfc3339(),
        });

        let counted = CountedExceptions {
            project_id,
            service_ids: &service_ids,
            filters: &active_where,
            left_out: &excluded_fps,
        };
        let window = CountedWindow {
            end: now,
            seconds: lookback,
        };
        let normal = self.read_exception_baselines(step, &counted, window).await;
        add_baselines(&mut payload, EXCEPTION_BASELINES, &normal);

        Ok(payload)
    }

    async fn load_excluded_exception_fingerprints(
        &self,
        project_id: Uuid,
        exclude_resolved: bool,
        exclude_archived: bool,
    ) -> HashSet<String> {
        if !exclude_resolved && !exclude_archived {
            return HashSet::new();
        }
        let cond = match (exclude_resolved, exclude_archived) {
            (true, true) => {
                r#"(COALESCE(e."isResolved", false) = true OR COALESCE(e."isArchived", false) = true)"#
            }
            (true, false) => r#"COALESCE(e."isResolved", false) = true"#,
            (false, true) => r#"COALESCE(e."isArchived", false) = true"#,
            (false, false) => return HashSet::new(),
        };
        // Include both primary fingerprints and merged child fingerprints whose parent is resolved/archived.
        let sql = format!(
            r#"SELECT e."fingerprint"
               FROM "TelemetryException" e
               WHERE e."projectId" = $1
                 AND e."deletedAt" IS NULL
                 AND e."fingerprint" IS NOT NULL
                 AND (
                     {cond}
                     OR EXISTS (
                         SELECT 1 FROM "TelemetryException" p
                         WHERE p."_id" = e."mergedIntoTelemetryExceptionId"
                           AND p."deletedAt" IS NULL
                           AND ({parent_cond})
                     )
                 )"#,
            parent_cond = cond.replace("e.", "p."),
        );
        sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql))
            .bind(project_id)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|s| !s.trim().is_empty())
            .collect()
    }

    async fn query_exception_window_counts(
        &self,
        base_where: &str,
        fallback_where: &str,
        start: DateTime<Utc>,
        now: DateTime<Utc>,
        excluded_fps: &HashSet<String>,
    ) -> Result<(u64, u64, u64, String), EvaluationError> {
        let mut active_where = base_where.to_string();
        if excluded_fps.is_empty() {
            let current_sql = format!(
                "SELECT count() AS exceptionCount, \
                        uniqExactIf(sessionId, sessionId != '') AS sessionsWithExceptions, \
                        uniqExactIf({STORED_APP_INSTALL_SQL}, {STORED_APP_INSTALL_SQL} != '') AS installsWithExceptions \
                 FROM ExceptionItemV3 WHERE {active_where} AND time >= {} AND time < {}",
                ch_ts(start),
                ch_ts(now)
            );
            let rows = match self.query_rows(&current_sql).await {
                Ok(r) => r,
                Err(err) if is_unknown_column_error(&err) && base_where != fallback_where => {
                    active_where = fallback_where.to_string();
                    let fb_sql = format!(
                        "SELECT count() AS exceptionCount, \
                                uniqExactIf(sessionId, sessionId != '') AS sessionsWithExceptions, \
                                uniqExactIf({STORED_APP_INSTALL_SQL}, {STORED_APP_INSTALL_SQL} != '') AS installsWithExceptions \
                         FROM ExceptionItemV3 WHERE {active_where} AND time >= {} AND time < {}",
                        ch_ts(start),
                        ch_ts(now)
                    );
                    self.query_rows(&fb_sql).await?
                }
                Err(err) => return Err(err),
            };
            let row = rows.first();
            return Ok((
                row.and_then(|r| json_u64(r.get("exceptionCount")))
                    .unwrap_or(0),
                row.and_then(|r| json_u64(r.get("sessionsWithExceptions")))
                    .unwrap_or(0),
                row.and_then(|r| json_u64(r.get("installsWithExceptions")))
                    .unwrap_or(0),
                active_where,
            ));
        }

        // App-side subtraction via GROUP BY fingerprint (`ExceptionMonitorExclusion.ts`).
        let grouped_sql = format!(
            "SELECT fingerprint AS fp, \
                    count() AS cnt, \
                    groupUniqArrayIf(10000)(sessionId, sessionId != '') AS sess, \
                    groupUniqArrayIf(10000)({STORED_APP_INSTALL_SQL}, {STORED_APP_INSTALL_SQL} != '') AS inst \
             FROM ExceptionItemV3 \
             WHERE {active_where} AND time >= {} AND time < {} \
             GROUP BY fingerprint LIMIT 50000",
            ch_ts(start),
            ch_ts(now)
        );
        let rows = match self.query_rows(&grouped_sql).await {
            Ok(r) => r,
            Err(err) if is_unknown_column_error(&err) && base_where != fallback_where => {
                active_where = fallback_where.to_string();
                let fb_sql = format!(
                    "SELECT fingerprint AS fp, \
                            count() AS cnt, \
                            groupUniqArrayIf(10000)(sessionId, sessionId != '') AS sess, \
                            groupUniqArrayIf(10000)({STORED_APP_INSTALL_SQL}, {STORED_APP_INSTALL_SQL} != '') AS inst \
                     FROM ExceptionItemV3 \
                     WHERE {active_where} AND time >= {} AND time < {} \
                     GROUP BY fingerprint LIMIT 50000",
                    ch_ts(start),
                    ch_ts(now)
                );
                self.query_rows(&fb_sql).await?
            }
            Err(err) => return Err(err),
        };
        let mut total = 0u64;
        let mut sessions: HashSet<String> = HashSet::new();
        let mut installs: HashSet<String> = HashSet::new();
        for row in rows {
            let fp = row.get("fp").and_then(Value::as_str).unwrap_or("");
            if !fp.is_empty() && excluded_fps.contains(fp) {
                continue;
            }
            total = total.saturating_add(json_u64(row.get("cnt")).unwrap_or(0));
            if let Some(arr) = row.get("sess").and_then(Value::as_array) {
                for s in arr.iter().filter_map(Value::as_str) {
                    if !s.is_empty() {
                        sessions.insert(s.to_string());
                    }
                }
            }
            if let Some(arr) = row.get("inst").and_then(Value::as_array) {
                for i in arr.iter().filter_map(Value::as_str) {
                    if !i.is_empty() {
                        installs.insert(i.to_string());
                    }
                }
            }
        }
        Ok((
            total,
            sessions.len() as u64,
            installs.len() as u64,
            active_where,
        ))
    }

    async fn query_exception_total_excluding(
        &self,
        active_where: &str,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        excluded_fps: &HashSet<String>,
    ) -> Result<u64, EvaluationError> {
        if excluded_fps.is_empty() {
            let sql = format!(
                "SELECT count() AS cnt FROM ExceptionItemV3 WHERE {active_where} AND time >= {} AND time < {}",
                ch_ts(start),
                ch_ts(end)
            );
            return self.query_single_u64(&sql, "cnt").await;
        }
        let sql = format!(
            "SELECT fingerprint AS fp, count() AS cnt FROM ExceptionItemV3 \
             WHERE {active_where} AND time >= {} AND time < {} \
             GROUP BY fingerprint LIMIT 50000",
            ch_ts(start),
            ch_ts(end)
        );
        let rows = self.query_rows(&sql).await?;
        let mut total = 0u64;
        for row in rows {
            let fp = row.get("fp").and_then(Value::as_str).unwrap_or("");
            if !fp.is_empty() && excluded_fps.contains(fp) {
                continue;
            }
            total = total.saturating_add(json_u64(row.get("cnt")).unwrap_or(0));
        }
        Ok(total)
    }

    async fn query_window_exception_fingerprints(
        &self,
        active_where: &str,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<String>, EvaluationError> {
        let sql = format!(
            "SELECT DISTINCT fingerprint AS fp FROM ExceptionItemV3 \
             WHERE {active_where} AND time >= {} AND time < {} AND fingerprint != '' \
             LIMIT 5000",
            ch_ts(start),
            ch_ts(end)
        );
        let rows = self.query_rows(&sql).await?;
        Ok(rows
            .into_iter()
            .filter_map(|r| r.get("fp").and_then(Value::as_str).map(ToString::to_string))
            .collect())
    }

    async fn query_pg_exception_groups(
        &self,
        project_id: Uuid,
        cfg: Option<&Map<String, Value>>,
        allowed_fingerprints: Option<&[String]>,
        start: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<(bool, u64, u64), EvaluationError> {
        let any_row: Option<i32> = sqlx::query_scalar(
            r#"SELECT 1 FROM "TelemetryException" WHERE "projectId" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        if any_row.is_none() {
            return Ok((false, 0, 0));
        }
        if let Some(fps) = allowed_fingerprints {
            if fps.is_empty() {
                return Ok((true, 0, 0));
            }
        }

        let new_count = self
            .count_pg_exception_groups(&ExceptionGroupCountQuery {
                project_id,
                cfg,
                allowed_fingerprints,
                time_column: "firstSeenAt",
                start,
                now,
                force_unresolved: false,
            })
            .await?;
        let regressed_count = self
            .count_pg_exception_groups(&ExceptionGroupCountQuery {
                project_id,
                cfg,
                allowed_fingerprints,
                time_column: "regressedAt",
                start,
                now,
                force_unresolved: true,
            })
            .await?;
        Ok((true, new_count, regressed_count))
    }

    async fn count_pg_exception_groups(
        &self,
        query: &ExceptionGroupCountQuery<'_>,
    ) -> Result<u64, EvaluationError> {
        let ExceptionGroupCountQuery {
            project_id,
            cfg,
            allowed_fingerprints,
            time_column,
            start,
            now,
            force_unresolved,
        } = *query;
        let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(
            r#"SELECT COUNT(*)::bigint AS cnt FROM "TelemetryException" WHERE "projectId" = "#,
        );
        qb.push_bind(project_id);
        qb.push(r#" AND "deletedAt" IS NULL AND ""#);
        qb.push(time_column);
        qb.push(r#"" >= "#);
        qb.push_bind(start);
        qb.push(r#" AND ""#);
        qb.push(time_column);
        qb.push(r#"" < "#);
        qb.push_bind(now);

        if let Some(fps) = allowed_fingerprints {
            qb.push(r#" AND "fingerprint" = ANY("#);
            qb.push_bind(fps.to_vec());
            qb.push(")");
        }

        let include_resolved = cfg
            .and_then(|c| c.get("includeResolved"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let include_archived = cfg
            .and_then(|c| c.get("includeArchived"))
            .and_then(Value::as_bool)
            .unwrap_or(false);

        if force_unresolved || !include_resolved {
            qb.push(r#" AND COALESCE("isResolved", false) = false"#);
        }
        if !include_archived {
            qb.push(r#" AND COALESCE("isArchived", false) = false"#);
        }

        if let Some(cfg) = cfg {
            let service_ids: Vec<Uuid> = string_list(cfg.get("telemetryServiceIds"))
                .into_iter()
                .filter_map(|s| Uuid::parse_str(&s).ok())
                .collect();
            if !service_ids.is_empty() {
                qb.push(r#" AND "primaryEntityId" = ANY("#);
                qb.push_bind(service_ids);
                qb.push(")");
            }
            let ex_types = string_list(cfg.get("exceptionTypes"));
            if !ex_types.is_empty() {
                qb.push(r#" AND "exceptionType" = ANY("#);
                qb.push_bind(ex_types);
                qb.push(")");
            } else if let Some(ex_type) = non_empty_str(cfg.get("exceptionType")) {
                qb.push(r#" AND COALESCE("exceptionType", '') ILIKE "#);
                qb.push_bind(format!("%{ex_type}%"));
            }
            let excluded_types = string_list(cfg.get("excludedExceptionTypes"));
            if !excluded_types.is_empty() {
                qb.push(r#" AND ("exceptionType" IS NULL OR NOT ("exceptionType" = ANY("#);
                qb.push_bind(excluded_types);
                qb.push(")))");
            }
            let environments = string_list(cfg.get("environments"));
            if !environments.is_empty() {
                qb.push(r#" AND "environment" = ANY("#);
                qb.push_bind(environments);
                qb.push(")");
            }
            if cfg.get("unhandledOnly").and_then(Value::as_bool) == Some(true)
                || cfg
                    .get("handling")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.eq_ignore_ascii_case("unhandled"))
            {
                qb.push(r#" AND "unhandled" = true"#);
            }
            if let Some(msg) = non_empty_str(cfg.get("message")) {
                qb.push(r#" AND COALESCE("message", '') ILIKE "#);
                qb.push_bind(format!("%{msg}%"));
            }
        }

        let cnt: i64 = qb.build_query_scalar().fetch_one(&self.pool).await?;
        Ok(u64::try_from(cnt.max(0)).unwrap_or(0))
    }
}
