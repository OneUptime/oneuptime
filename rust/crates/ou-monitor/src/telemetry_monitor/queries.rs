//! What Logs and Traces monitors count in ClickHouse, and which reads each other type has.

use super::attribute_filters::{attribute_clauses_with, attributes_of, resolved_by};
use super::count_baselines::CountedWindow;
use super::groups::GroupedMonitor;
use super::log_groups::GroupedLogs;
use super::span_groups::GroupedSpans;
use super::step_memory::StepMemory;
use super::*;
use crate::anomaly::count_history::CountedTelemetry;
use crate::anomaly::payload::{add_baselines, COUNT_BASELINES};
use crate::criteria_types::{extra_check_on, is_metric_backed_monitor_type, monitor_type};
use crate::evaluator::EvaluationError;
use crate::infra_scoping::{
    ch_in_list, ch_quote, ch_ts, extract_lookback_seconds_with_default, of_services, string_list,
    DEFAULT_LOGS_LOOKBACK_SECONDS, DEFAULT_TRACES_LOOKBACK_SECONDS,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_analytics_api::hashed_address::HashedAddressSignal;
use ou_model_hooks::monitor_steps::telemetry_limits::search_problem;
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
        memory: &mut StepMemory,
    ) -> Result<Value, EvaluationError> {
        if let Some(why) = search_problem(Some(mtype), step) {
            return Err(EvaluationError::OverLimit(NotJudged(why)));
        }
        match mtype {
            monitor_type::LOGS => {
                self.query_logs((project_id, monitor_id), step, now, memory)
                    .await
            }
            monitor_type::TRACES => {
                self.query_traces((project_id, monitor_id), step, now, memory)
                    .await
            }
            monitor_type::EXCEPTIONS => self.query_exceptions(project_id, step, now).await,
            monitor_type::PROFILES => self.query_profiles(project_id, step, now).await,
            monitor_type::SECURITY_EVENTS => {
                self.query_security_events(project_id, step, now).await
            }
            monitor_type::LLM => self.query_llm(project_id, step, now).await,
            mt if is_metric_backed_monitor_type(mt) => {
                self.query_metrics((project_id, monitor_id), mt, steps, step, now, memory)
                    .await
            }
            _ => Ok(json!({ "evaluatedAt": now.to_rfc3339() })),
        }
    }

    async fn query_logs(
        &self,
        (project_id, monitor_id): (Uuid, Uuid),
        step: &Map<String, Value>,
        now: DateTime<Utc>,
        memory: &mut StepMemory,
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
            let resolving = if resolved_by_attrs.is_empty() {
                None
            } else {
                let mut clauses = base_clauses;
                clauses.extend(attribute_clauses_with(Some(&resolved_by_attrs), &hashed)?);
                Some(clauses.join(" AND "))
            };
            let grouped = GroupedLogs {
                of: GroupedMonitor {
                    project_id,
                    monitor_id,
                    step,
                    group_by: &group_by_attrs,
                },
                counted: full_problem_clauses.join(" AND "),
                resolving,
                at: now,
            };
            self.count_log_groups(&grouped, memory).await?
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
        memory: &mut StepMemory,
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
                of: GroupedMonitor {
                    project_id,
                    monitor_id,
                    step,
                    group_by: &group_by_attrs,
                },
                spans: of_monitor,
                start,
                end: now,
            };
            self.count_span_groups(&grouped, memory).await?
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
