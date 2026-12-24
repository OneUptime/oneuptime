//! What Logs and Traces monitors count in ClickHouse, and which reads each other type has.

use super::attribute_filters::{attribute_clauses_with, attributes_of, resolved_by};
use super::count_baselines::CountedWindow;
use super::span_groups::GroupedSpans;
use super::*;
use crate::anomaly::count_history::CountedTelemetry;
use crate::anomaly::payload::{add_baselines, COUNT_BASELINES};
use crate::criteria_types::{extra_check_on, is_metric_backed_monitor_type, monitor_type};
use crate::evaluator::EvaluationError;
use crate::grouping::compute_series_fingerprint;
use crate::infra_scoping::{
    ch_in_list, ch_quote, ch_ts, extract_lookback_seconds_with_default, of_services, string_list,
    DEFAULT_LOGS_LOOKBACK_SECONDS, DEFAULT_TRACES_LOOKBACK_SECONDS,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_analytics_api::hashed_address::HashedAddressSignal;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// All that a monitor filters what it counts by, when it filters by more than its rollup knows.
fn narrowed_by(in_rollup: Option<String>, others: Vec<String>) -> Option<String> {
    if others.is_empty() {
        return None;
    }
    let clauses: Vec<String> = in_rollup.into_iter().chain(others).collect();
    Some(clauses.join(" AND "))
}

impl TelemetryMonitorEvaluator {
    pub(super) async fn query_clickhouse_for_step(
        &self,
        (project_id, monitor_id): (Uuid, Uuid),
        mtype: &str,
        steps: &Value,
        step: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        match mtype {
            monitor_type::LOGS => self.query_logs(project_id, step, now).await,
            monitor_type::TRACES => self.query_traces((project_id, monitor_id), step, now).await,
            monitor_type::EXCEPTIONS => self.query_exceptions(project_id, step, now).await,
            monitor_type::PROFILES => self.query_profiles(project_id, step, now).await,
            monitor_type::SECURITY_EVENTS => {
                self.query_security_events(project_id, step, now).await
            }
            monitor_type::LLM => self.query_llm(project_id, step, now).await,
            mt if is_metric_backed_monitor_type(mt) => {
                self.query_metrics((project_id, monitor_id), mt, steps, step, now)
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
        let saved = step.get("logMonitor");
        let signal = HashedAddressSignal::Logs;
        let hashed = self.evaluator.hashed_addresses(project_id, signal, saved);
        let hashed = hashed.await?;
        let cfg = saved.and_then(Value::as_object);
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
        let mut resolved_by_attrs = Map::new();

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
            if let Some(body_contains) = typed_text(cfg.get("body")) {
                let looked_for = hashed.among(vec![body_contains.to_string()]);
                problem_clauses.push(looked_for.held_in("body"));
            }
            problem_clauses.extend(attribute_clauses_with(attributes_of(cfg), &hashed)?);

            group_by_attrs = string_list(cfg.get("groupByAttributes"))
                .into_iter()
                .take(MAX_GROUP_BY_ATTRS)
                .collect();
            resolved_by_attrs = resolved_by(cfg);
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

            if !resolved_by_attrs.is_empty() {
                let mut res_clauses = base_clauses.clone();
                res_clauses.extend(attribute_clauses_with(Some(&resolved_by_attrs), &hashed)?);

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
                    "SELECT count() AS groupCount, sum(count()) OVER () AS totalCount, {} \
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
                // The logs of all groups, also of those that are not among the busiest.
                let total_count = rows.first().and_then(|row| json_u64(row.get("totalCount")));
                let total_count = total_count.unwrap_or(0);
                for row in rows {
                    let labels = extract_group_row_labels(&row, &group_by_attrs);
                    let fp = compute_series_fingerprint(&labels);
                    let cnt = json_u64(row.get("groupCount")).unwrap_or(0);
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
        (project_id, monitor_id): (Uuid, Uuid),
        step: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        let saved = step.get("traceMonitor");
        let signal = HashedAddressSignal::Traces;
        let hashed = self.evaluator.hashed_addresses(project_id, signal, saved);
        let hashed = hashed.await?;
        let cfg = saved.and_then(Value::as_object);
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
            if let Some(span_name) = typed_text(cfg.get("spanName")) {
                let looked_for = hashed.among(vec![span_name.to_string()]);
                other_clauses.push(looked_for.held_in("name"));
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
            other_clauses.extend(attribute_clauses_with(attributes_of(cfg), &hashed)?);

            group_by_attrs = string_list(cfg.get("groupByAttributes"))
                .into_iter()
                .take(MAX_GROUP_BY_ATTRS)
                .collect();
        }
        let of_monitor: Vec<String> = whose
            .iter()
            .chain(&of_statuses)
            .chain(&other_clauses)
            .cloned()
            .collect();
        let of_monitor = of_monitor.join(" AND ");

        let payload = if !group_by_attrs.is_empty() {
            let grouped = GroupedSpans {
                monitor_id,
                step,
                group_by: &group_by_attrs,
                spans: of_monitor,
                start,
                end: now,
            };
            self.count_span_groups(&grouped).await?
        } else {
            let sql = format!(
                "SELECT count() AS cnt FROM SpanItemV3 \
                 WHERE {of_monitor} AND startTime >= {} AND startTime < {}",
                ch_ts(start),
                ch_ts(now)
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
}
