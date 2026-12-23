//! ClickHouse queries for profiles, security events, LLM, and metric/infrastructure monitors.

use super::*;
use crate::criteria_types::monitor_type;
use crate::evaluator::EvaluationError;
use crate::grouping::compute_series_fingerprint;
use crate::infra_scoping::{
    aggregation_bucket_seconds, build_distribution_metric_sql, build_scalar_metric_sql, ch_in_list,
    ch_quote, ch_ts, compile_security_watchlist_clauses, convert_value_for_legend,
    default_metric_lookback_seconds, extract_group_by_keys, extract_lookback_seconds_with_default,
    fetch_kubernetes_finished_pod_uids, fetch_metric_anomaly_baseline, load_absent_series_labels,
    load_native_units_for_metrics, metric_baseline_to_json, metric_config_for_step, non_empty_str,
    resolve_infra_scope, step_anomaly_window_days, string_list, DEFAULT_LLM_LOOKBACK_SECONDS,
    DEFAULT_PROFILES_LOOKBACK_SECONDS, DEFAULT_SECURITY_EVENTS_LOOKBACK_SECONDS,
    MAX_LLM_LOOKBACK_SECONDS,
};
use crate::metric_eval::{monitor_interval_ms_from_series, newest_data_point_ms_from_series};
use crate::metric_formula::{
    evaluate_metric_formula, evaluate_promql_query, promql_result_to_payload, MetricPoint,
    NamedMetricSeries,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ProfileValueUnit {
    Nanoseconds,
    Bytes,
    Count,
}

impl ProfileValueUnit {
    const fn preference(self) -> u8 {
        match self {
            Self::Nanoseconds => 0,
            Self::Bytes => 1,
            Self::Count => 2,
        }
    }
}

struct ProfileTypeActivityRow {
    profile_type: String,
    unit: Option<String>,
    sample_count: f64,
}

/// Maps a raw profile type (falling back to its declared unit) to one of the three
/// canonical profile units (`ProfileTypes.ts:getProfileValueUnit`).
fn profile_value_unit(raw_type: &str, declared_unit: Option<&str>) -> ProfileValueUnit {
    match raw_type.trim().to_ascii_lowercase().as_str() {
        "cpu" | "process_cpu" | "cpu_time" | "wall" | "delay" | "lock_time" | "mutex" | "block"
        | "contention" => ProfileValueUnit::Nanoseconds,
        "inuse_space" | "heap" | "space" | "alloc_space" | "alloc_size" => ProfileValueUnit::Bytes,
        "samples" | "inuse_objects" | "objects" | "alloc_objects" | "alloc_samples"
        | "contentions" | "lock_count" | "goroutine" | "goroutines" => ProfileValueUnit::Count,
        _ => match declared_unit
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "nanoseconds" | "nanosecond" | "ns" => ProfileValueUnit::Nanoseconds,
            "bytes" | "byte" => ProfileValueUnit::Bytes,
            _ => ProfileValueUnit::Count,
        },
    }
}

/// Narrows `types` to the subset that has activity in a single unit — the unit with the
/// most samples among them (tie-breaking nanoseconds < bytes < count) — so a function-share
/// sum never mixes SDK nanoseconds with eBPF sample counts (`ProfileTypes.ts:386-447`).
fn narrow_profile_types_to_one_unit(
    types: &[String],
    activity: &[ProfileTypeActivityRow],
) -> Vec<String> {
    let wanted: HashSet<&str> = types.iter().map(String::as_str).collect();
    let mut by_unit: HashMap<ProfileValueUnit, (Vec<String>, f64)> = HashMap::new();

    for row in activity {
        let raw_type = row.profile_type.trim();
        if !wanted.contains(raw_type) || row.sample_count <= 0.0 || !row.sample_count.is_finite() {
            continue;
        }
        let unit = profile_value_unit(raw_type, row.unit.as_deref());
        let entry = by_unit.entry(unit).or_insert_with(|| (Vec::new(), 0.0));
        if !entry.0.iter().any(|t| t == raw_type) {
            entry.0.push(raw_type.to_string());
        }
        entry.1 += row.sample_count;
    }

    let mut best: Option<(ProfileValueUnit, Vec<String>, f64)> = None;
    for (unit, (mut group_types, samples)) in by_unit {
        let is_better = match &best {
            None => true,
            Some((best_unit, _, best_samples)) => {
                samples > *best_samples
                    || (samples == *best_samples && unit.preference() < best_unit.preference())
            }
        };
        if is_better {
            group_types.sort();
            best = Some((unit, group_types, samples));
        }
    }

    match best {
        Some((_, types, _)) => types,
        None => types.to_vec(),
    }
}

struct MetricSeriesBreakdownInput<'a> {
    project_id: Uuid,
    mtype: &'a str,
    first_scope_absence: &'a Option<crate::infra_scoping::AbsenceKind>,
    query_group_keys: &'a [String],
    specs: &'a [MetricQuerySpec<'a>],
    named_series: &'a [NamedMetricSeries],
    per_query_series: &'a [(String, SeriesByFingerprint)],
    parsed_formulas: &'a [(String, String)],
    baselines_by_alias: &'a Map<String, Value>,
    judge_latest_reading: bool,
    now: DateTime<Utc>,
}

struct AggregatedMetricQuery<'a> {
    project_id: Uuid,
    metric_name: &'a str,
    start: DateTime<Utc>,
    now: DateTime<Utc>,
    bucket_secs: Option<i64>,
    filter_data: Option<&'a Map<String, Value>>,
    extra_scope_clauses: &'a [String],
    aggregation_type: Option<&'a str>,
    group_by: &'a [String],
}

impl TelemetryMonitorEvaluator {
    pub(super) async fn query_profiles(
        &self,
        project_id: Uuid,
        step: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        let cfg = step.get("profileMonitor").and_then(Value::as_object);
        let lookback = extract_lookback_seconds_with_default(
            cfg,
            "lastXSecondsOfProfiles",
            None,
            DEFAULT_PROFILES_LOOKBACK_SECONDS,
        );
        let start = now - ChronoDuration::seconds(lookback);

        let mut base_clauses = vec![
            format!("projectId = {}", ch_quote(&project_id.to_string())),
            format!("startTime >= {}", ch_ts(start)),
            format!("startTime < {}", ch_ts(now)),
            "retentionDate >= now()".to_string(),
        ];
        let mut service_ids: Vec<String> = Vec::new();
        let mut pt_search: Option<&str> = None;
        let mut profile_types: Vec<String> = Vec::new();
        if let Some(cfg) = cfg {
            service_ids = string_list(cfg.get("telemetryServiceIds"));
            if !service_ids.is_empty() {
                base_clauses.push(format!("primaryEntityId IN ({})", ch_in_list(&service_ids)));
            }
            let entity_keys = string_list(cfg.get("entityKeys"));
            if !entity_keys.is_empty() {
                base_clauses.push(format!(
                    "hasAny(entityKeys, [{}])",
                    ch_in_list(&entity_keys)
                ));
            }
            pt_search = non_empty_str(cfg.get("profileType"));
            if pt_search.is_none() {
                profile_types = string_list(cfg.get("profileTypes"));
            }
            push_attribute_clauses(&mut base_clauses, cfg.get("attributes"));
        }

        let mut profile_clauses = base_clauses.clone();
        if let Some(pt_search) = pt_search {
            profile_clauses.push(format!(
                "positionCaseInsensitiveUTF8(ifNull(profileType, ''), {}) > 0",
                ch_quote(pt_search)
            ));
        } else if !profile_types.is_empty() {
            profile_clauses.push(format!("profileType IN ({})", ch_in_list(&profile_types)));
        }

        let profile_where = profile_clauses.join(" AND ");
        let sql = format!("SELECT count() AS cnt FROM ProfileItemV3 WHERE {profile_where}");
        let count = self.query_single_u64(&sql, "cnt").await?;

        let mut payload = json!({
            "profileCount": count,
            "evaluatedAt": now.to_rfc3339(),
        });

        if let Some(func_name) = cfg.and_then(|c| non_empty_str(c.get("functionName"))) {
            // Narrow `profileTypes` to one unit before summing sample values so SDK
            // nanoseconds and eBPF sample counts are never added together
            // (`ProfileMonitorShare.ts:80-108`).
            let mut share_profile_clauses = base_clauses;
            if let Some(pt_search) = pt_search {
                share_profile_clauses.push(format!(
                    "positionCaseInsensitiveUTF8(ifNull(profileType, ''), {}) > 0",
                    ch_quote(pt_search)
                ));
            } else if !profile_types.is_empty() {
                let mut activity_clauses = vec![
                    format!("projectId = {}", ch_quote(&project_id.to_string())),
                    format!("startTime >= {}", ch_ts(start)),
                    format!("startTime < {}", ch_ts(now)),
                    "retentionDate >= now()".to_string(),
                ];
                if !service_ids.is_empty() {
                    activity_clauses
                        .push(format!("primaryEntityId IN ({})", ch_in_list(&service_ids)));
                }
                let activity_sql = format!(
                    "SELECT profileType, any(unit) AS unit, \
                            toFloat64(sum(sampleCount)) AS totalSampleCount \
                     FROM ProfileItemV3 \
                     WHERE {} \
                     GROUP BY profileType \
                     ORDER BY totalSampleCount DESC \
                     LIMIT 100",
                    activity_clauses.join(" AND ")
                );
                let narrowed_types = if let Ok(rows) = self.query_rows(&activity_sql).await {
                    let activity: Vec<ProfileTypeActivityRow> = rows
                        .iter()
                        .filter_map(|r| {
                            let pt = r.get("profileType").and_then(Value::as_str)?.to_string();
                            let unit = r
                                .get("unit")
                                .and_then(Value::as_str)
                                .map(ToString::to_string);
                            let sc = json_f64(r.get("totalSampleCount")).unwrap_or(0.0);
                            Some(ProfileTypeActivityRow {
                                profile_type: pt,
                                unit,
                                sample_count: sc,
                            })
                        })
                        .collect();
                    narrow_profile_types_to_one_unit(&profile_types, &activity)
                } else {
                    profile_types.clone()
                };
                share_profile_clauses
                    .push(format!("profileType IN ({})", ch_in_list(&narrowed_types)));
            }
            let share_profile_where = share_profile_clauses.join(" AND ");

            // Hydrate deduplicated `ProfileStackV1` frames for rows written with
            // `empty(stacktrace)` and enforce `retentionDate >= now()` on samples and
            // profiles (`ProfileAggregationService.ts:2419-2439,2666-2716`).
            let sample_start = start - ChronoDuration::minutes(5);
            let sample_end = now + ChronoDuration::minutes(5);
            let project_lit = ch_quote(&project_id.to_string());
            let samples_where = format!(
                "projectId = {project_lit} AND time >= {} AND time <= {} AND retentionDate >= now()",
                ch_ts(sample_start),
                ch_ts(sample_end),
            );
            let frames_filter = format!(
                "arrayExists(f -> positionCaseInsensitiveUTF8(f, {}) > 0, stacktrace)",
                ch_quote(func_name),
            );
            let sample_sql = format!(
                "SELECT toFloat64(sum(value)) AS totalVal, \
                        toFloat64(sumIf(value, \
                            ({frames_filter} OR (empty(stacktrace) AND stacktraceHash GLOBAL IN (\
                                SELECT stacktraceHash FROM ProfileStackV1 \
                                WHERE projectId = {project_lit} \
                                  AND stacktraceHash GLOBAL IN (\
                                      SELECT stacktraceHash FROM ProfileSampleItemV3 \
                                      WHERE {samples_where} AND empty(stacktrace) \
                                      GROUP BY stacktraceHash\
                                  ) \
                                  AND {frames_filter} \
                                GROUP BY stacktraceHash\
                            ))) \
                        )) AS matchedVal, \
                        count() AS sampleCnt \
                 FROM ProfileSampleItemV3 \
                 WHERE {samples_where} \
                   AND profileId GLOBAL IN (SELECT profileId FROM ProfileItemV3 WHERE {share_profile_where})"
            );
            if let Ok(rows) = self.query_rows(&sample_sql).await {
                if let Some(r) = rows.first() {
                    let total = json_f64(r.get("totalVal")).unwrap_or(0.0);
                    let matched = json_f64(r.get("matchedVal")).unwrap_or(0.0);
                    let samples = json_u64(r.get("sampleCnt")).unwrap_or(0);
                    let share = if total > 0.0 {
                        ((matched / total) * 10_000.0).round() / 100.0
                    } else {
                        0.0
                    };
                    if let Some(obj) = payload.as_object_mut() {
                        obj.insert(
                            "functionShare".to_string(),
                            json!({
                                "functionName": func_name,
                                "windowSampleCount": samples,
                                "sharePercent": share,
                            }),
                        );
                    }
                }
            }
        }

        Ok(payload)
    }

    pub(super) async fn query_security_events(
        &self,
        project_id: Uuid,
        step: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        let cfg = step
            .get("securityEventsMonitor")
            .or_else(|| step.get("securityEventMonitor"))
            .and_then(Value::as_object);
        let lookback = extract_lookback_seconds_with_default(
            cfg,
            "lastXSecondsOfEvents",
            None,
            DEFAULT_SECURITY_EVENTS_LOOKBACK_SECONDS,
        );
        let start = now - ChronoDuration::seconds(lookback);

        let mut clauses = vec![
            format!("projectId = {}", ch_quote(&project_id.to_string())),
            format!("time >= {}", ch_ts(start)),
            format!("time < {}", ch_ts(now)),
        ];
        if let Some(cfg) = cfg {
            let service_ids = string_list(cfg.get("telemetryServiceIds"));
            if !service_ids.is_empty() {
                clauses.push(format!("primaryEntityId IN ({})", ch_in_list(&service_ids)));
            }
            let severities = string_list(cfg.get("severityNames"));
            if !severities.is_empty() {
                clauses.push(format!("severityName IN ({})", ch_in_list(&severities)));
            }
            let categories = string_list(cfg.get("categoryNames"));
            if !categories.is_empty() {
                clauses.push(format!("categoryName IN ({})", ch_in_list(&categories)));
            }
            let classes = string_list(cfg.get("classNames"));
            if !classes.is_empty() {
                clauses.push(format!("className IN ({})", ch_in_list(&classes)));
            }
            let vendors = string_list(cfg.get("vendorNames"));
            if !vendors.is_empty() {
                clauses.push(format!("vendorName IN ({})", ch_in_list(&vendors)));
            }
            if let Some(rule_id) = non_empty_str(cfg.get("ruleId")) {
                clauses.push(format!("ruleId = {}", ch_quote(rule_id)));
            }
            // Dashboard saves `messageContains`; fall back to legacy `message`.
            if let Some(msg) = non_empty_str(cfg.get("messageContains"))
                .or_else(|| non_empty_str(cfg.get("message")))
            {
                clauses.push(format!(
                    "positionCaseInsensitiveUTF8(ifNull(message, ''), {}) > 0",
                    ch_quote(msg)
                ));
            }
            push_attribute_clauses(&mut clauses, cfg.get("attributes"));

            let wl_clauses = compile_security_watchlist_clauses(
                &self.pool,
                project_id,
                cfg.get("watchlistFilters"),
            )
            .await;
            clauses.extend(wl_clauses);
        }

        let sql = format!(
            "SELECT count() AS cnt FROM SecurityEventItemV1 WHERE {}",
            clauses.join(" AND ")
        );
        let count = self.query_single_u64(&sql, "cnt").await?;
        Ok(json!({
            "securityEventCount": count,
            "evaluatedAt": now.to_rfc3339(),
        }))
    }

    pub(super) async fn query_llm(
        &self,
        project_id: Uuid,
        step: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        let cfg = step.get("llmMonitor").and_then(Value::as_object);
        let lookback = extract_lookback_seconds_with_default(
            cfg,
            "lastXSecondsOfCalls",
            Some("lastXSecondsOfSpans"),
            DEFAULT_LLM_LOOKBACK_SECONDS,
        )
        .min(MAX_LLM_LOOKBACK_SECONDS);
        let start = now - ChronoDuration::seconds(lookback);

        let mut clauses = vec![
            format!("projectId = {}", ch_quote(&project_id.to_string())),
            format!("startTime >= {}", ch_ts(start)),
            format!("startTime < {}", ch_ts(now)),
            "(isLlmSpan = 1 OR has(attributeKeys, 'gen_ai.system') OR has(attributeKeys, 'gen_ai.request.model'))".to_string(),
        ];

        let mut bad_predicates: Vec<String> = Vec::new();
        let mut has_explicit_bad_rules = false;

        if let Some(cfg) = cfg {
            let service_ids = string_list(cfg.get("telemetryServiceIds"));
            if !service_ids.is_empty() {
                clauses.push(format!("primaryEntityId IN ({})", ch_in_list(&service_ids)));
            }
            if let Some(model) = non_empty_str(cfg.get("model")) {
                clauses.push(format!(
                    "(ifNull(llmRequestModel, '') = {} OR ifNull(llmResponseModel, '') = {})",
                    ch_quote(model),
                    ch_quote(model)
                ));
            } else {
                let models =
                    string_list(cfg.get("llmModels").or_else(|| cfg.get("llmRequestModel")));
                if !models.is_empty() {
                    clauses.push(format!(
                        "ifNull(llmRequestModel, '') IN ({})",
                        ch_in_list(&models)
                    ));
                }
            }
            let systems = string_list(cfg.get("llmSystems").or_else(|| cfg.get("llmSystem")));
            if !systems.is_empty() {
                clauses.push(format!(
                    "ifNull(llmSystem, '') IN ({})",
                    ch_in_list(&systems)
                ));
            }

            if cfg.get("issues").is_some() || cfg.get("slowAnswerSeconds").is_some() {
                has_explicit_bad_rules = true;
                let issues = string_list(cfg.get("issues"));
                for issue in issues {
                    match issue.to_ascii_lowercase().as_str() {
                        "failed" => {
                            bad_predicates
                                .push("(statusCode = 2 OR has(llmIssues, 'failed'))".to_string());
                        }
                        "refused" => bad_predicates.push("has(llmIssues, 'refused')".to_string()),
                        "cut_off" => bad_predicates.push("has(llmIssues, 'cut_off')".to_string()),
                        "empty" => bad_predicates.push("has(llmIssues, 'empty')".to_string()),
                        "flagged" => bad_predicates.push("has(llmIssues, 'flagged')".to_string()),
                        other if !other.is_empty() => {
                            bad_predicates.push(format!("has(llmIssues, {})", ch_quote(other)));
                        }
                        _ => {}
                    }
                }
                if let Some(slow_secs) = cfg
                    .get("slowAnswerSeconds")
                    .and_then(|v| {
                        v.as_f64()
                            .or_else(|| v.as_str()?.trim().parse::<f64>().ok())
                    })
                    .filter(|&s| s.is_finite() && s > 0.0)
                {
                    let slow_ns = (slow_secs * 1000.0).round() as u64 * 1_000_000;
                    bad_predicates.push(format!("durationUnixNano > {slow_ns}"));
                }
            }
        }

        let bad_expr = if has_explicit_bad_rules {
            if bad_predicates.is_empty() {
                "0 = 1".to_string()
            } else {
                format!("({})", bad_predicates.join(" OR "))
            }
        } else {
            "(length(llmIssues) > 0 OR statusCode = 2 OR hasException = true)".to_string()
        };

        let answer_cond =
            "(llmCallKind IN ('answer', 'chat') OR (llmCallKind = '' AND ifNull(llmRequestModel, '') != ''))";
        let sql = format!(
            "SELECT countIf({answer_cond}) AS totalCnt, \
                    countIf({answer_cond} AND {bad_expr}) AS badCnt \
             FROM SpanItemV3 WHERE {}",
            clauses.join(" AND ")
        );

        let rows = match self.query_rows(&sql).await {
            Ok(r) => r,
            Err(err) if is_unknown_column_error(&err) => {
                // Minimal test SpanItemV3 without `llmCallKind`/`llmResponseModel`.
                let fb_clauses: Vec<String> = clauses
                    .iter()
                    .map(|c| {
                        if c.contains("llmResponseModel") {
                            let model = cfg
                                .and_then(|m| non_empty_str(m.get("model")))
                                .unwrap_or("");
                            format!("ifNull(llmRequestModel, '') = {}", ch_quote(model))
                        } else {
                            c.clone()
                        }
                    })
                    .collect();
                let fb_sql = format!(
                    "SELECT count() AS totalCnt, countIf({bad_expr}) AS badCnt \
                     FROM SpanItemV3 WHERE {}",
                    fb_clauses.join(" AND ")
                );
                self.query_rows(&fb_sql).await?
            }
            Err(err) => return Err(err),
        };

        let row = rows.first();
        let total = row.and_then(|r| json_u64(r.get("totalCnt"))).unwrap_or(0);
        let bad = row
            .and_then(|r| json_u64(r.get("badCnt")))
            .unwrap_or(0)
            .min(total);
        let bad_pct = if total > 0 {
            ((bad as f64 / total as f64) * 10_000.0).round() / 100.0
        } else {
            0.0
        };

        Ok(json!({
            "llmAnswerCount": total,
            "llmBadAnswerCount": bad,
            "llmBadAnswerPercent": bad_pct,
            "evaluatedAt": now.to_rfc3339(),
        }))
    }

    pub(super) async fn query_metrics(
        &self,
        project_id: Uuid,
        mtype: &str,
        step: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        let cfg = metric_config_for_step(step, mtype);
        let lookback = extract_lookback_seconds_with_default(
            cfg,
            "lastXSecondsOfMetrics",
            None,
            default_metric_lookback_seconds(mtype),
        );
        let start = now - ChronoDuration::seconds(lookback);

        let view_config = cfg
            .and_then(|c| c.get("metricViewConfig"))
            .or_else(|| step.get("metricViewConfig"));

        // PromQL metric monitor path (`PromQLMetricMonitor.ts`).
        let promql_query = view_config
            .and_then(|vc| {
                non_empty_str(vc.get("promQLQuery"))
                    .or_else(|| non_empty_str(vc.get("promqlQuery")))
            })
            .or_else(|| {
                cfg.and_then(|c| {
                    non_empty_str(c.get("promQLQuery"))
                        .or_else(|| non_empty_str(c.get("promqlQuery")))
                })
            });
        if let Some(promql) = promql_query {
            return self
                .evaluate_promql_metric_step(project_id, cfg, promql, start, now)
                .await;
        }

        let aggregates_whole_window = cfg
            .and_then(|c| c.get("aggregatesWholeWindow"))
            .and_then(Value::as_bool)
            .or_else(|| {
                view_config
                    .and_then(|vc| vc.get("aggregatesWholeWindow"))
                    .and_then(Value::as_bool)
            })
            .unwrap_or(false);
        let judge_latest_reading = cfg
            .and_then(|c| c.get("judgeLatestReading"))
            .and_then(Value::as_bool)
            .or_else(|| {
                view_config
                    .and_then(|vc| vc.get("judgeLatestReading"))
                    .and_then(Value::as_bool)
            })
            .unwrap_or(false);
        let bucket_secs = if aggregates_whole_window {
            None
        } else {
            Some(aggregation_bucket_seconds(lookback))
        };

        let query_configs = view_config
            .and_then(|vc| vc.get("queryConfigs"))
            .and_then(Value::as_array);
        let all_metric_names = collect_metric_names(query_configs, cfg);
        let native_units =
            load_native_units_for_metrics(&self.pool, project_id, &all_metric_names).await;

        let anomaly_days = step_anomaly_window_days(step);
        let specs = extract_metric_query_specs(query_configs, cfg, mtype);
        let mut metric_results = Vec::new();
        let mut named_series: Vec<NamedMetricSeries> = Vec::new();
        let mut query_group_keys: Vec<String> = Vec::new();
        let mut per_query_series: Vec<(String, SeriesByFingerprint)> = Vec::new();
        let mut any_grouped = false;
        let mut baselines_by_alias: Map<String, Value> = Map::new();
        let mut first_scope = resolve_infra_scope(&self.pool, project_id, mtype, cfg, None).await;
        let mut k8s_finished_pods_cache: Option<Vec<String>> = None;

        for spec in &specs {
            let scope = resolve_infra_scope(
                &self.pool,
                project_id,
                mtype,
                cfg,
                spec.metric_name.as_deref(),
            )
            .await;
            if first_scope.absence_kind.is_none() && scope.absence_kind.is_some() {
                first_scope = scope.clone();
            }

            let is_neutron_network_alias = scope.is_openstack
                && spec.metric_name.as_deref() == Some("openstack_neutron_network");
            let effective_group_by: Vec<String> = if is_neutron_network_alias {
                spec.group_by
                    .iter()
                    .map(|k| match k.as_str() {
                        "network_id" => "id".to_string(),
                        "network_name" => "name".to_string(),
                        other => other.to_string(),
                    })
                    .collect()
            } else {
                spec.group_by.clone()
            };

            if !spec.group_by.is_empty() {
                any_grouped = true;
                if query_group_keys.is_empty() {
                    query_group_keys = spec.group_by.clone();
                }
            }

            let mut extra_clauses = scope.sql_clauses.clone();
            if mtype == monitor_type::KUBERNETES
                && matches!(
                    spec.metric_name.as_deref(),
                    Some("k8s.container.cpu_request" | "k8s.container.memory_request")
                )
            {
                let finished = match &k8s_finished_pods_cache {
                    Some(cached) => cached.clone(),
                    None => {
                        let uids = fetch_kubernetes_finished_pod_uids(
                            &self.clickhouse,
                            project_id,
                            scope.primary_identifier.as_deref(),
                            start,
                            now,
                        )
                        .await;
                        k8s_finished_pods_cache = Some(uids.clone());
                        uids
                    }
                };
                if !finished.is_empty() {
                    extra_clauses.push(format!(
                        "attributes['resource.k8s.pod.uid'] NOT IN ({})",
                        ch_in_list(&finished)
                    ));
                }
            }

            let (mut points, used_where) = match spec.metric_name.as_deref() {
                Some(name) => {
                    self.query_metric_points_aggregated(&AggregatedMetricQuery {
                        project_id,
                        metric_name: name,
                        start,
                        now,
                        bucket_secs,
                        filter_data: spec.filter_data,
                        extra_scope_clauses: &extra_clauses,
                        aggregation_type: spec.agg_type.as_deref(),
                        group_by: &effective_group_by,
                    })
                    .await?
                }
                None => (Vec::new(), Vec::new()),
            };

            if is_neutron_network_alias {
                for pt in &mut points {
                    if let Some(id_val) = pt.attributes.remove("id") {
                        pt.attributes.insert("network_id".to_string(), id_val);
                    }
                    if let Some(name_val) = pt.attributes.remove("name") {
                        pt.attributes.insert("network_name".to_string(), name_val);
                    }
                }
            }

            let native_unit = spec
                .metric_name
                .as_deref()
                .and_then(|n| native_units.get(n))
                .map(String::as_str);
            if !spec.has_transform {
                if let Some(legend) = spec.legend_unit.as_deref() {
                    for pt in &mut points {
                        pt.value = convert_value_for_legend(pt.value, native_unit, Some(legend));
                    }
                }
            }

            if judge_latest_reading && !points.is_empty() {
                points = retain_latest_per_series(points);
            }

            if let (Some(days), Some(mname)) = (anomaly_days, spec.metric_name.as_deref()) {
                if let Some(mut stats) = fetch_metric_anomaly_baseline(
                    &self.clickhouse,
                    project_id,
                    mname,
                    &used_where,
                    days,
                    now,
                )
                .await
                {
                    if !spec.has_transform {
                        if let Some(legend) = spec.legend_unit.as_deref() {
                            convert_baseline_for_legend(&mut stats, native_unit, legend);
                        }
                    }
                    baselines_by_alias.insert(spec.alias.clone(), metric_baseline_to_json(&stats));
                }
            }

            if !spec.group_by.is_empty() {
                per_query_series.push((spec.alias.clone(), group_points_by_fingerprint(&points)));
            }

            metric_results.push(series_to_metric_result_json(&spec.alias, &points));
            named_series.push(NamedMetricSeries {
                alias: spec.alias.clone(),
                points,
                is_grouped: !spec.group_by.is_empty(),
            });
        }

        let formula_configs = view_config
            .and_then(|vc| vc.get("formulaConfigs"))
            .and_then(Value::as_array);
        let parsed_formulas = evaluate_metric_formulas(
            formula_configs,
            judge_latest_reading,
            any_grouped,
            &mut metric_results,
            &mut named_series,
        )?;

        let series_breakdown = if any_grouped {
            self.build_metric_series_breakdown(&MetricSeriesBreakdownInput {
                project_id,
                mtype,
                first_scope_absence: &first_scope.absence_kind,
                query_group_keys: &query_group_keys,
                specs: &specs,
                named_series: &named_series,
                per_query_series: &per_query_series,
                parsed_formulas: &parsed_formulas,
                baselines_by_alias: &baselines_by_alias,
                judge_latest_reading,
                now,
            })
            .await
        } else {
            Vec::new()
        };

        let all_series_times = collect_metric_series_timestamps(&series_breakdown, &named_series);
        let monitor_interval_ms = monitor_interval_ms_from_series(&all_series_times);
        let judges_by_newest = mtype == monitor_type::METRICS;
        let monitor_newest_ms = judges_by_newest
            .then(|| newest_data_point_ms_from_series(&all_series_times))
            .flatten();

        let mut payload = json!({
            "metricResult": metric_results,
            "startAndEndDate": {
                "startValue": start.to_rfc3339(),
                "endValue": now.to_rfc3339(),
            },
            "dataPointIntervalMs": bucket_secs.unwrap_or(lookback).saturating_mul(1000),
            "monitorIntervalMs": monitor_interval_ms,
            "judgesFreshnessByNewestData": judges_by_newest,
            "nativeUnitsByMetricName": native_units,
            "evaluatedAt": now.to_rfc3339(),
        });
        if let Some(obj) = payload.as_object_mut() {
            if let Some(newest_ms) = monitor_newest_ms {
                obj.insert(
                    "monitorNewestDataPointMs".to_string(),
                    Value::from(newest_ms),
                );
            }
            if let Some(vc) = view_config {
                obj.insert("metricViewConfig".to_string(), vc.clone());
            }
            if !series_breakdown.is_empty() {
                obj.insert(
                    "seriesBreakdown".to_string(),
                    Value::Array(series_breakdown),
                );
            }
            if !baselines_by_alias.is_empty() {
                if let Some(first_b) = baselines_by_alias.values().next() {
                    obj.insert("metricBaseline".to_string(), first_b.clone());
                }
                obj.insert(
                    "metricBaselinesByAlias".to_string(),
                    Value::Object(baselines_by_alias),
                );
            }
        }
        Ok(payload)
    }

    async fn evaluate_promql_metric_step(
        &self,
        project_id: Uuid,
        cfg: Option<&Map<String, Value>>,
        promql: &str,
        start: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        let service_ids = cfg
            .map(|c| string_list(c.get("telemetryServiceIds")))
            .unwrap_or_default();
        let result = evaluate_promql_query(
            &self.clickhouse,
            project_id,
            promql,
            start,
            now,
            &service_ids,
        )
        .await
        .map_err(|err| EvaluationError::Locked(err.to_string()))?;
        let mut payload = promql_result_to_payload(&result, promql, now);
        if let Some(obj) = payload.as_object_mut() {
            obj.insert(
                "startAndEndDate".to_string(),
                json!({
                    "startValue": start.to_rfc3339(),
                    "endValue": now.to_rfc3339(),
                }),
            );
            obj.insert("judgesFreshnessByNewestData".to_string(), Value::Bool(true));
        }
        Ok(payload)
    }

    async fn build_metric_series_breakdown(
        &self,
        input: &MetricSeriesBreakdownInput<'_>,
    ) -> Vec<Value> {
        let MetricSeriesBreakdownInput {
            project_id,
            mtype,
            first_scope_absence,
            query_group_keys,
            specs,
            named_series,
            per_query_series,
            parsed_formulas,
            baselines_by_alias,
            judge_latest_reading,
            now,
        } = *input;
        let mut all_series_labels: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
        for (_, gmap) in per_query_series {
            for (fp, (labels, _)) in gmap {
                all_series_labels
                    .entry(fp.clone())
                    .or_insert_with(|| labels.clone());
            }
        }

        // Inject absent series for expected PG resources (Host, IoT Device, Fleet).
        let effective_absence = first_scope_absence.clone().or_else(|| {
            if mtype == monitor_type::METRICS
                && query_group_keys.len() == 1
                && matches!(
                    query_group_keys[0].as_str(),
                    "resource.host.name" | "host.name" | "oneuptime.host.name"
                )
            {
                Some(crate::infra_scoping::AbsenceKind::Host)
            } else {
                None
            }
        });
        let mut absent_fps: HashSet<String> = HashSet::new();
        if let Some(ref ak) = effective_absence {
            for (fp, labels) in
                load_absent_series_labels(&self.pool, project_id, ak, query_group_keys, now).await
            {
                if !all_series_labels.contains_key(&fp) {
                    all_series_labels.insert(fp.clone(), labels);
                    absent_fps.insert(fp);
                }
            }
        }

        let mut series_breakdown: Vec<Value> = Vec::new();
        for (fp, labels) in all_series_labels {
            let mut s_results: Vec<Value> = Vec::new();
            let mut s_named: Vec<NamedMetricSeries> = Vec::new();
            for spec in specs {
                let pts = if spec.group_by.is_empty() {
                    // Ungrouped query broadcasts to every series (e.g. total capacity denominator).
                    named_series
                        .iter()
                        .find(|ns| ns.alias == spec.alias)
                        .map(|ns| ns.points.clone())
                        .unwrap_or_default()
                } else {
                    per_query_series
                        .iter()
                        .find(|(a, _)| a == &spec.alias)
                        .and_then(|(_, gmap)| gmap.get(&fp))
                        .map(|(_, pts)| pts.clone())
                        .unwrap_or_default()
                };
                s_results.push(series_to_metric_result_json(&spec.alias, &pts));
                s_named.push(NamedMetricSeries {
                    alias: spec.alias.clone(),
                    points: pts,
                    is_grouped: false,
                });
            }
            for (f_alias, f_expr) in parsed_formulas {
                let mut f_pts = evaluate_metric_formula(f_expr, &s_named).unwrap_or_default();
                if judge_latest_reading && !f_pts.is_empty() {
                    f_pts = retain_latest_per_series(f_pts);
                }
                s_results.push(series_to_metric_result_json(f_alias, &f_pts));
                s_named.push(NamedMetricSeries {
                    alias: f_alias.clone(),
                    points: f_pts,
                    is_grouped: false,
                });
            }

            let mut entry = json!({
                "fingerprint": fp,
                "labels": labels,
                "aggregatedResults": s_results,
                "isAbsent": absent_fps.contains(&fp),
            });
            if !baselines_by_alias.is_empty() {
                if let Some(obj) = entry.as_object_mut() {
                    obj.insert(
                        "metricBaselinesByAlias".to_string(),
                        Value::Object(baselines_by_alias.clone()),
                    );
                }
            }
            series_breakdown.push(entry);
        }
        series_breakdown
    }

    /// Queries ClickHouse `MetricItemV3` using distribution-aware SQL aggregation
    /// (weighted mean, stored min/max, weighted histogram quantiles P50/P75/P90/P95/P99)
    /// and time bucketing (or single `Total` bucket), falling back gracefully to scalar
    /// SQL only if a minimal test table omits histogram columns.
    async fn query_metric_points_aggregated(
        &self,
        query: &AggregatedMetricQuery<'_>,
    ) -> Result<(Vec<MetricPoint>, Vec<String>), EvaluationError> {
        let AggregatedMetricQuery {
            project_id,
            metric_name,
            start,
            now,
            bucket_secs,
            filter_data,
            extra_scope_clauses,
            aggregation_type,
            group_by,
        } = *query;
        let mut clauses = vec![
            format!("projectId = {}", ch_quote(&project_id.to_string())),
            format!("name = {}", ch_quote(metric_name)),
            format!("time >= {}", ch_ts(start)),
            format!("time < {}", ch_ts(now)),
        ];
        clauses.extend(extra_scope_clauses.iter().cloned());
        if let Some(fd) = filter_data {
            let entities = string_list(
                fd.get("primaryEntityIds")
                    .or_else(|| fd.get("primaryEntityId"))
                    .or_else(|| fd.get("telemetryServiceIds")),
            );
            if !entities.is_empty() {
                clauses.push(format!("primaryEntityId IN ({})", ch_in_list(&entities)));
            }
            push_attribute_clauses(&mut clauses, fd.get("attributes"));
        }

        let dist_sql =
            build_distribution_metric_sql(&clauses, aggregation_type, group_by, bucket_secs, now);
        let rows = match self.query_rows(&dist_sql).await {
            Ok(r) => r,
            Err(err) if is_unknown_column_error(&err) => {
                let scalar_sql =
                    build_scalar_metric_sql(&clauses, aggregation_type, group_by, bucket_secs, now);
                self.query_rows(&scalar_sql).await?
            }
            Err(err) => return Err(err),
        };

        let mut points = Vec::with_capacity(rows.len());
        for row in rows {
            let Some(val) = json_f64(row.get("aggVal")).filter(|v| v.is_finite()) else {
                continue;
            };
            let ts = row
                .get("bucketMs")
                .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse::<i64>().ok()))
                .and_then(DateTime::from_timestamp_millis)
                .unwrap_or(now)
                .to_rfc3339();
            let mut attrs = BTreeMap::new();
            for (idx, attr_key) in group_by.iter().enumerate() {
                let alias = format!("g_{idx}");
                if let Some(s) = row.get(&alias).and_then(Value::as_str) {
                    attrs.insert(attr_key.clone(), s.to_string());
                }
            }
            points.push(MetricPoint {
                timestamp: ts,
                value: val,
                attributes: attrs,
            });
        }
        Ok((points, clauses))
    }

    pub(super) async fn query_rows(&self, sql: &str) -> Result<Vec<Value>, EvaluationError> {
        self.clickhouse
            .query_json_rows::<Value>(sql)
            .await
            .map_err(|err| EvaluationError::Locked(format!("ClickHouse query failed: {err}")))
    }

    pub(super) async fn query_single_u64(
        &self,
        sql: &str,
        field: &str,
    ) -> Result<u64, EvaluationError> {
        let rows = self.query_rows(sql).await?;
        Ok(rows
            .first()
            .and_then(|r| json_u64(r.get(field)))
            .unwrap_or(0))
    }
}

type SeriesByFingerprint = BTreeMap<String, (Map<String, Value>, Vec<MetricPoint>)>;

struct MetricQuerySpec<'a> {
    alias: String,
    metric_name: Option<String>,
    filter_data: Option<&'a Map<String, Value>>,
    agg_type: Option<String>,
    group_by: Vec<String>,
    legend_unit: Option<String>,
    has_transform: bool,
}

fn collect_metric_names(
    query_configs: Option<&Vec<Value>>,
    cfg: Option<&Map<String, Value>>,
) -> Vec<String> {
    let mut all_metric_names: Vec<String> = Vec::new();
    if let Some(configs) = query_configs {
        for qc in configs {
            let name = qc
                .pointer("/metricQueryData/filterData/metricName")
                .and_then(Value::as_str)
                .or_else(|| qc.get("metricName").and_then(Value::as_str));
            if let Some(n) = name.map(str::trim).filter(|s| !s.is_empty()) {
                if !all_metric_names.iter().any(|x| x == n) {
                    all_metric_names.push(n.to_string());
                }
            }
        }
    } else if let Some(n) = cfg.and_then(|c| non_empty_str(c.get("metricName"))) {
        all_metric_names.push(n.to_string());
    }
    all_metric_names
}

fn extract_metric_query_specs<'a>(
    query_configs: Option<&'a Vec<Value>>,
    cfg: Option<&'a Map<String, Value>>,
    mtype: &str,
) -> Vec<MetricQuerySpec<'a>> {
    let mut specs: Vec<MetricQuerySpec<'a>> = Vec::new();
    if let Some(configs) = query_configs {
        for (idx, qc) in configs.iter().enumerate() {
            let alias = qc
                .pointer("/metricAliasData/metricVariable")
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("a{idx}"));
            let query_data = qc.get("metricQueryData").and_then(Value::as_object);
            let filter_data = query_data
                .and_then(|qd| qd.get("filterData"))
                .and_then(Value::as_object);
            let metric_name = filter_data
                .and_then(|f| non_empty_str(f.get("metricName")))
                .or_else(|| non_empty_str(qc.get("metricName")))
                .map(ToString::to_string);
            let agg_type = filter_data
                .and_then(|f| {
                    non_empty_str(f.get("aggegationType"))
                        .or_else(|| non_empty_str(f.get("aggregationType")))
                })
                .or_else(|| {
                    query_data.and_then(|qd| {
                        non_empty_str(qd.get("aggegationType"))
                            .or_else(|| non_empty_str(qd.get("aggregationType")))
                    })
                })
                .map(ToString::to_string)
                .or_else(|| (mtype == monitor_type::OPENSTACK).then(|| "Max".to_string()));
            let mut group_by = extract_group_by_keys(query_data);
            if group_by.is_empty() {
                group_by = extract_group_by_keys(filter_data);
            }
            let legend_unit = qc
                .pointer("/metricAliasData/legendUnit")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let has_transform = qc
                .pointer("/metricAliasData/transformValue")
                .is_some_and(|v| !v.is_null());
            specs.push(MetricQuerySpec {
                alias,
                metric_name,
                filter_data,
                agg_type,
                group_by,
                legend_unit,
                has_transform,
            });
        }
    } else if let Some(metric_name) = cfg.and_then(|c| non_empty_str(c.get("metricName"))) {
        let agg_type = cfg
            .and_then(|c| {
                non_empty_str(c.get("aggegationType"))
                    .or_else(|| non_empty_str(c.get("aggregationType")))
            })
            .map(ToString::to_string);
        let group_by = extract_group_by_keys(cfg);
        specs.push(MetricQuerySpec {
            alias: "a".to_string(),
            metric_name: Some(metric_name.to_string()),
            filter_data: cfg,
            agg_type,
            group_by,
            legend_unit: None,
            has_transform: false,
        });
    }
    specs
}

fn convert_baseline_for_legend(
    stats: &mut crate::metric_eval::LearnedBaseline,
    native_unit: Option<&str>,
    legend: &str,
) {
    stats.mean = convert_value_for_legend(stats.mean, native_unit, Some(legend));
    stats.stddev = convert_value_for_legend(stats.stddev, native_unit, Some(legend));
    stats.median = stats
        .median
        .map(|v| convert_value_for_legend(v, native_unit, Some(legend)));
    stats.mad = stats
        .mad
        .map(|v| convert_value_for_legend(v, native_unit, Some(legend)));
    stats.min = stats
        .min
        .map(|v| convert_value_for_legend(v, native_unit, Some(legend)));
    stats.max = stats
        .max
        .map(|v| convert_value_for_legend(v, native_unit, Some(legend)));
}

fn group_points_by_fingerprint(points: &[MetricPoint]) -> SeriesByFingerprint {
    let mut grouped_map: SeriesByFingerprint = BTreeMap::new();
    for pt in points {
        let mut label_map = Map::new();
        for (k, v) in &pt.attributes {
            label_map.insert(k.clone(), Value::String(v.clone()));
        }
        let fp = compute_series_fingerprint(&label_map);
        grouped_map
            .entry(fp)
            .or_insert_with(|| (label_map, Vec::new()))
            .1
            .push(pt.clone());
    }
    grouped_map
}

fn evaluate_metric_formulas(
    formula_configs: Option<&Vec<Value>>,
    judge_latest_reading: bool,
    any_grouped: bool,
    metric_results: &mut Vec<Value>,
    named_series: &mut Vec<NamedMetricSeries>,
) -> Result<Vec<(String, String)>, EvaluationError> {
    let mut parsed_formulas: Vec<(String, String)> = Vec::new();
    if let Some(fcs) = formula_configs {
        for (idx, fc) in fcs.iter().enumerate() {
            let alias = fc
                .pointer("/metricAliasData/metricVariable")
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("f{idx}"));
            let formula_expr = fc
                .pointer("/metricFormulaData/metricFormula")
                .and_then(Value::as_str)
                .or_else(|| fc.get("metricFormula").and_then(Value::as_str))
                .unwrap_or_default()
                .to_string();
            let mut points = evaluate_metric_formula(&formula_expr, named_series)
                .map_err(|err| EvaluationError::Locked(err.to_string()))?;
            if judge_latest_reading && !points.is_empty() {
                points = retain_latest_per_series(points);
            }
            metric_results.push(series_to_metric_result_json(&alias, &points));
            named_series.push(NamedMetricSeries {
                alias: alias.clone(),
                points,
                is_grouped: any_grouped,
            });
            parsed_formulas.push((alias, formula_expr));
        }
    }
    Ok(parsed_formulas)
}

fn collect_metric_series_timestamps(
    series_breakdown: &[Value],
    named_series: &[NamedMetricSeries],
) -> Vec<Vec<i64>> {
    let mut all_series_times: Vec<Vec<i64>> = Vec::new();
    if !series_breakdown.is_empty() {
        for item in series_breakdown {
            if let Some(results) = item
                .get("aggregatedResults")
                .or_else(|| item.get("metricResult"))
                .and_then(Value::as_array)
            {
                for res in results {
                    let times: Vec<i64> = res
                        .get("data")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|pt| {
                            pt.get("timestamp").and_then(|t| {
                                t.as_i64().or_else(|| {
                                    t.as_str()
                                        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                                        .map(|dt| dt.timestamp_millis())
                                })
                            })
                        })
                        .collect();
                    if !times.is_empty() {
                        all_series_times.push(times);
                    }
                }
            }
        }
    } else {
        for s in named_series {
            let times: Vec<i64> = s
                .points
                .iter()
                .filter_map(|p| {
                    DateTime::parse_from_rfc3339(&p.timestamp)
                        .ok()
                        .map(|dt| dt.timestamp_millis())
                })
                .collect();
            if !times.is_empty() {
                all_series_times.push(times);
            }
        }
    }
    all_series_times
}

#[cfg(test)]
mod metric_queries_unit_tests {
    use super::*;
    use crate::metric_eval::LearnedBaseline;

    #[test]
    fn convert_baseline_group_points_and_formula_eval_cover_helpers() {
        let mut bl = LearnedBaseline {
            sample_count: 10,
            mean: 1_048_576.0,
            stddev: 1024.0,
            median: Some(1_048_576.0),
            mad: Some(512.0),
            min: Some(0.0),
            max: Some(2_097_152.0),
            earlier_weeks: 2,
            is_learning: false,
            is_flat_history: false,
            level_variance: 100.0,
        };
        convert_baseline_for_legend(&mut bl, Some("bytes"), "MB");
        assert!(bl.mean > 0.0);

        let pts = vec![MetricPoint {
            timestamp: Utc::now().to_rfc3339(),
            value: 10.0,
            attributes: BTreeMap::from([("host".to_string(), "h1".to_string())]),
        }];
        let grouped = group_points_by_fingerprint(&pts);
        assert_eq!(grouped.len(), 1);

        let mut results = Vec::new();
        let mut named = vec![NamedMetricSeries {
            alias: "a".to_string(),
            points: pts,
            is_grouped: true,
        }];
        let formulas = vec![json!({
            "metricAliasData": { "metricVariable": "f1" },
            "metricFormulaData": { "metricFormula": "$a * 2" }
        })];
        let parsed =
            evaluate_metric_formulas(Some(&formulas), true, true, &mut results, &mut named);
        assert!(parsed.is_ok());
        assert_eq!(results.len(), 1);
    }

    #[test]
    fn narrow_profile_types_to_one_unit_picks_busiest_unit_and_breaks_ties_consistently() {
        let types = vec![
            "cpu".to_string(),
            "process_cpu".to_string(),
            "samples".to_string(),
        ];
        // Nanoseconds (cpu + process_cpu = 150) beats Count (samples = 80).
        let activity = vec![
            ProfileTypeActivityRow {
                profile_type: "cpu".to_string(),
                unit: Some("nanoseconds".to_string()),
                sample_count: 100.0,
            },
            ProfileTypeActivityRow {
                profile_type: "process_cpu".to_string(),
                unit: Some("nanoseconds".to_string()),
                sample_count: 50.0,
            },
            ProfileTypeActivityRow {
                profile_type: "samples".to_string(),
                unit: Some("count".to_string()),
                sample_count: 80.0,
            },
        ];
        assert_eq!(
            narrow_profile_types_to_one_unit(&types, &activity),
            vec!["cpu".to_string(), "process_cpu".to_string()]
        );

        // Count (samples = 500) beats Nanoseconds (cpu = 100).
        let count_wins = vec![
            ProfileTypeActivityRow {
                profile_type: "cpu".to_string(),
                unit: Some("nanoseconds".to_string()),
                sample_count: 100.0,
            },
            ProfileTypeActivityRow {
                profile_type: "samples".to_string(),
                unit: Some("count".to_string()),
                sample_count: 500.0,
            },
        ];
        assert_eq!(
            narrow_profile_types_to_one_unit(&types, &count_wins),
            vec!["samples".to_string()]
        );

        // Exact tie breaks Nanoseconds < Bytes < Count.
        let tied = vec![
            ProfileTypeActivityRow {
                profile_type: "samples".to_string(),
                unit: Some("count".to_string()),
                sample_count: 100.0,
            },
            ProfileTypeActivityRow {
                profile_type: "cpu".to_string(),
                unit: Some("nanoseconds".to_string()),
                sample_count: 100.0,
            },
        ];
        assert_eq!(
            narrow_profile_types_to_one_unit(&types, &tied),
            vec!["cpu".to_string()]
        );

        // No matching activity preserves original list unchanged.
        assert_eq!(narrow_profile_types_to_one_unit(&types, &[]), types);
    }
}
