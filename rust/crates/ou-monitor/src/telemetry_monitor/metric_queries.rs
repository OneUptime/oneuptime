//! ClickHouse queries for profiles, security events, LLM, and metric/infrastructure monitors.

use super::metric_arrivals::{slot_arrivals, step_judges_freshness, ArrivalQuery, QueryArrivals};
use super::metric_baselines::{hours_of, BaselinesAsked, JudgedQuery, StepBaselines};
use super::*;
use crate::anomaly::metric_history::HistoryQuery;
use crate::anomaly::payload::{add_baselines, METRIC_BASELINES};
use crate::criteria::{counts_missing_series_as_zero, RESOURCE_STILL_REPORTS, SILENT_SERIES};
use crate::criteria_types::{is_infrastructure_monitor_type, monitor_type};
use crate::evaluator::EvaluationError;
use crate::grouping::{compute_series_fingerprint, WHOLE_MONITOR_FINGERPRINT};
use crate::infra_scoping::{
    aggregation_bucket_seconds, build_distribution_metric_sql, build_scalar_metric_sql, ch_in_list,
    ch_quote, ch_ts, compile_security_watchlist_clauses, convert_value_for_legend,
    default_metric_lookback_seconds, extract_group_by_keys, extract_lookback_seconds_with_default,
    fetch_kubernetes_finished_pod_uids, load_metric_catalog, longest_bucket_ms,
    metric_config_for_step, names_services, non_empty_str, of_services, resolve_infra_scope,
    string_list, ResolvedInfraScope, DEFAULT_LLM_LOOKBACK_SECONDS,
    DEFAULT_PROFILES_LOOKBACK_SECONDS, DEFAULT_SECURITY_EVENTS_LOOKBACK_SECONDS,
    MAX_LLM_LOOKBACK_SECONDS, MAX_METRIC_QUERY_ROWS,
};
use crate::metric_formula::{
    evaluate_metric_formula, evaluate_promql_query, promql_result_to_payload, MetricPoint,
    NamedMetricSeries, PROMQL_MONITOR_MAX_SERIES,
};
use crate::metric_zero_fill::{is_total, MetricCatalog, ZeroFill};
use crate::platform_metric_units::catalogue_unit;
use crate::retry_hints::judged_criteria;
use crate::silent_series::ExpectedSeries;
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

/// What a grouped step read, to be told apart by series.
struct GroupedRead<'a> {
    per_query_series: &'a [(String, SeriesByFingerprint)],
    parsed_formulas: &'a [(String, String)],
    zero_fill: &'a ZeroFill,
    query_arrivals: &'a [(String, Option<QueryArrivals>)],
    baselines: &'a StepBaselines,
    judge_latest_reading: bool,
}

/// What the queries of one evaluation of a metric step are read with.
struct MetricStepRead<'a> {
    project_id: Uuid,
    mtype: &'a str,
    cfg: Option<&'a Map<String, Value>>,
    start: DateTime<Utc>,
    now: DateTime<Utc>,
    /// The width of the time buckets, or `None` for one over the whole window.
    bucket_secs: Option<i64>,
    /// How long one data point stands for.
    data_point_ms: i64,
    /// The keys every query is grouped by.
    group_by: &'a [String],
    catalog: &'a MetricCatalog,
    baselines_asked: &'a BaselinesAsked,
    judges_freshness: bool,
}

/// What one query of a metric step read.
struct MetricQueryRead {
    scope: ResolvedInfraScope,
    points: Vec<MetricPoint>,
    arrivals: Option<QueryArrivals>,
    complete_from_ms: Option<i64>,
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
    /// The attributes the rows are grouped by, and the label each is in a series.
    group_by: &'a [String],
    labels: &'a [String],
}

struct AggregatedMetricRead {
    /// The oldest first.
    points: Vec<MetricPoint>,
    /// The filters they were read with, and those of them that narrow the metric.
    where_clauses: Vec<String>,
    narrowed_by: Vec<String>,
    /// From when on they are whole, when the read was cut at its row limit.
    complete_from_ms: Option<i64>,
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
        (project_id, monitor_id): (Uuid, Uuid),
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
                .evaluate_promql_metric_step((project_id, monitor_id), cfg, promql, start, now)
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
        let catalog = load_metric_catalog(&self.pool, project_id, &all_metric_names).await;

        let StepQueries { specs, group_by } = queries_of_step(query_configs, cfg, mtype);
        let baselines_asked = BaselinesAsked::by_step(step, view_config);
        let step_read = MetricStepRead {
            project_id,
            mtype,
            cfg,
            start,
            now,
            bucket_secs,
            data_point_ms: bucket_secs.unwrap_or(lookback).saturating_mul(1_000),
            group_by: &group_by,
            catalog: &catalog,
            baselines_asked: &baselines_asked,
            judges_freshness: step_judges_freshness(step),
        };
        let mut named_series: Vec<NamedMetricSeries> = Vec::new();
        let mut counting: Vec<String> = Vec::new();
        let mut query_arrivals: Vec<(String, Option<QueryArrivals>)> = Vec::new();
        let mut complete_from_ms: Option<i64> = None;
        let mut per_query_series: Vec<(String, SeriesByFingerprint)> = Vec::new();
        let is_grouped = !group_by.is_empty();
        let mut baselines = StepBaselines::default();
        let mut first_scope = resolve_infra_scope(&self.pool, project_id, mtype, cfg, None).await;
        let mut finished_pods: Option<Vec<String>> = None;

        for (place, spec) in specs.iter().enumerate() {
            let read = self
                .read_metric_query(&step_read, place, spec, &mut finished_pods, &mut baselines)
                .await?;
            if first_scope.absence_kind.is_none() && read.scope.absence_kind.is_some() {
                first_scope = read.scope;
            }
            // The latest of them: past it, every query's data is whole.
            complete_from_ms = complete_from_ms.max(read.complete_from_ms);
            // What a read was cut by is not nothing.
            let metric_name = spec.metric_name.as_deref().unwrap_or_default();
            if read.complete_from_ms.is_none()
                && catalog.is_counting(metric_name, spec.agg_type.as_deref())
            {
                counting.push(spec.alias.clone());
            }
            query_arrivals.push((spec.alias.clone(), read.arrivals));
            if is_grouped {
                let by_series = group_points_by_fingerprint(&read.points);
                per_query_series.push((spec.alias.clone(), by_series));
            }
            named_series.push(NamedMetricSeries {
                alias: spec.alias.clone(),
                points: read.points,
                is_grouped,
            });
        }

        let formula_configs = view_config
            .and_then(|vc| vc.get("formulaConfigs"))
            .and_then(Value::as_array);
        let zero_fill = ZeroFill::new(
            bucket_secs.map(longest_bucket_ms),
            now.timestamp_millis(),
            counting,
        );
        let parsed_formulas = named_formulas(formula_configs);
        append_formulas(&parsed_formulas, &zero_fill, is_grouped, &mut named_series);
        let metric_results: Vec<Value> = named_series
            .iter()
            .map(|series| judged_result(series, judge_latest_reading))
            .collect();

        let grouped = GroupedRead {
            per_query_series: &per_query_series,
            parsed_formulas: &parsed_formulas,
            zero_fill: &zero_fill,
            query_arrivals: &query_arrivals,
            baselines: &baselines,
            judge_latest_reading,
        };
        let mut series_breakdown = grouped.series();
        let only_where_seen = cfg
            .filter(|_| is_grouped && mtype == monitor_type::OPENSTACK)
            .and_then(|cfg| non_empty_str(cfg.get("onlyWhereSeen")));
        if let Some(fact) = only_where_seen {
            let cloud = first_scope
                .primary_identifier
                .as_deref()
                .unwrap_or_default();
            self.keep_machines_seen_with(project_id, cloud, fact, &mut series_breakdown)
                .await?;
        }
        let only_some = specs.iter().any(MetricQuerySpec::has_own_attributes);
        let watched = first_scope.absence_kind.as_ref();
        let mut silent_series = Vec::new();
        if let Some(expected) = ExpectedSeries::of_step(mtype, step, watched, &group_by, only_some)
            .filter(|expected| complete_from_ms.is_none() || !expected.needs_the_whole_window())
        {
            let reporting = series_breakdown.iter().filter_map(labels_of_entry);
            let missing = expected.missing_among(reporting, &self.pool, project_id, now);
            silent_series = grouped.without_data(&missing.await?);
        }

        let mut payload = json!({
            "metricResult": metric_results,
            "startAndEndDate": {
                "startValue": start.to_rfc3339(),
                "endValue": now.to_rfc3339(),
            },
            "dataPointIntervalMs": step_read.data_point_ms,
            "nativeUnitsByMetricName": units_by_metric_name(mtype, &specs, &catalog),
            "evaluatedAt": now.to_rfc3339(),
        });
        if let Some(obj) = payload.as_object_mut() {
            if let Some(from) = complete_from_ms.and_then(DateTime::from_timestamp_millis) {
                obj.insert(
                    "dataCompleteFrom".to_string(),
                    Value::String(from.to_rfc3339()),
                );
            }
            let whole = WHOLE_MONITOR_FINGERPRINT;
            if let Some(arrivals) =
                slot_arrivals(&query_arrivals, &parsed_formulas, &zero_fill, whole)
            {
                obj.insert("metricResultArrivals".to_string(), arrivals);
            }
            if let Some(vc) = view_config {
                obj.insert("metricViewConfig".to_string(), vc.clone());
            }
            if is_grouped {
                if depends_on_heartbeat(mtype, step, &named_series, &series_breakdown) {
                    let resource = first_scope.primary_identifier.as_deref();
                    let window = (start, now);
                    let reports = self.resource_still_reports(project_id, mtype, resource, window);
                    if let Some(still_reports) = reports.await {
                        obj.insert(RESOURCE_STILL_REPORTS.to_string(), json!(still_reports));
                    }
                }
                // While others report, one that is silent is a series like them. When none does,
                // a criteria that takes silence for a recovery must not be met by it.
                if series_breakdown.is_empty() && !silent_series.is_empty() {
                    obj.insert(SILENT_SERIES.to_string(), Value::Array(silent_series));
                } else {
                    series_breakdown.append(&mut silent_series);
                }
                obj.insert(
                    "seriesBreakdown".to_string(),
                    Value::Array(series_breakdown),
                );
            }
        }
        let normal = baselines.of_series(WHOLE_MONITOR_FINGERPRINT);
        add_baselines(&mut payload, METRIC_BASELINES, &normal);
        Ok(payload)
    }

    /// Reads the query of a metric step at `place`: its data points, when its series got their
    /// data and what is normal for it, as far as a criteria of the step asks.
    async fn read_metric_query(
        &self,
        step: &MetricStepRead<'_>,
        place: usize,
        spec: &MetricQuerySpec<'_>,
        finished_pods: &mut Option<Vec<String>>,
        baselines: &mut StepBaselines,
    ) -> Result<MetricQueryRead, EvaluationError> {
        let metric_name = spec.metric_name.as_deref();
        let scope = resolve_infra_scope(
            &self.pool,
            step.project_id,
            step.mtype,
            step.cfg,
            metric_name,
        )
        .await;
        let Some(name) = metric_name else {
            return Ok(MetricQueryRead {
                scope,
                points: Vec::new(),
                arrivals: None,
                complete_from_ms: None,
            });
        };

        // A network of Neutron's names itself by `id` and `name`, and its monitor by what other
        // metrics name a network by.
        let is_neutron_network = scope.is_openstack && name == "openstack_neutron_network";
        let attribute_of = |label: &String| match label.as_str() {
            "network_id" if is_neutron_network => "id".to_string(),
            "network_name" if is_neutron_network => "name".to_string(),
            other => other.to_string(),
        };
        let group_by: Vec<String> = step.group_by.iter().map(attribute_of).collect();

        let mut scope_clauses = scope.sql_clauses.clone();
        if step.mtype == monitor_type::KUBERNETES
            && matches!(
                name,
                "k8s.container.cpu_request" | "k8s.container.memory_request"
            )
        {
            let finished = match finished_pods {
                Some(known) => known,
                None => finished_pods.insert(
                    fetch_kubernetes_finished_pod_uids(
                        &self.clickhouse,
                        step.project_id,
                        scope.primary_identifier.as_deref(),
                        step.start,
                        step.now,
                    )
                    .await,
                ),
            };
            if !finished.is_empty() {
                scope_clauses.push(format!(
                    "attributes['resource.k8s.pod.uid'] NOT IN ({})",
                    ch_in_list(finished)
                ));
            }
        }

        let AggregatedMetricRead {
            mut points,
            where_clauses,
            narrowed_by,
            complete_from_ms,
        } = self
            .query_metric_points_aggregated(&AggregatedMetricQuery {
                project_id: step.project_id,
                metric_name: name,
                start: step.start,
                now: step.now,
                bucket_secs: step.bucket_secs,
                filter_data: spec.filter_data,
                extra_scope_clauses: &scope_clauses,
                aggregation_type: spec.agg_type.as_deref(),
                group_by: &group_by,
                labels: step.group_by,
            })
            .await?;

        let arrivals = if step.judges_freshness {
            self.read_query_arrivals(&ArrivalQuery {
                where_clauses: &where_clauses,
                group_by: &group_by,
                labels: step.group_by,
                points: &points,
                window_end: step.now,
                data_point_ms: step.data_point_ms,
            })
            .await
        } else {
            None
        };

        let native_unit = step.catalog.declared_unit(name);
        let legend_unit = spec.legend_unit.as_deref().filter(|_| !spec.has_transform);
        if let Some(legend) = legend_unit {
            for point in &mut points {
                point.value = convert_value_for_legend(point.value, native_unit, Some(legend));
            }
        }
        let windows = step.baselines_asked.of_query(place);
        if !windows.is_empty() {
            let is_grouped = !step.group_by.is_empty();
            let hours = hours_of(&points, |point| {
                if is_grouped {
                    compute_series_fingerprint(&labels_of(point))
                } else {
                    WHOLE_MONITOR_FINGERPRINT.to_string()
                }
            });
            let (entity_clauses, scope_clauses): (Vec<String>, Vec<String>) = narrowed_by
                .into_iter()
                .partition(|clause| names_services(clause));
            let judged = JudgedQuery {
                place,
                history: HistoryQuery {
                    project_id: step.project_id,
                    metric_name: name,
                    entity_clauses: &entity_clauses,
                    scope_clauses: &scope_clauses,
                    aggregation: spec.agg_type.as_deref(),
                    group_by: &group_by,
                    labels: step.group_by,
                    data_point_secs: step.data_point_ms / 1_000,
                    series: hours.values().flatten().collect::<HashSet<_>>().len(),
                    reads_only_own_rows: false,
                    window: (step.now - step.start).to_std().unwrap_or_default(),
                },
                hours,
                native_unit,
                legend_unit,
            };
            self.read_query_baselines(&judged, windows, baselines).await;
        }
        Ok(MetricQueryRead {
            scope,
            points,
            arrivals,
            complete_from_ms,
        })
    }

    async fn evaluate_promql_metric_step(
        &self,
        (project_id, monitor_id): (Uuid, Uuid),
        cfg: Option<&Map<String, Value>>,
        promql: &str,
        start: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        let service_ids = cfg
            .map(|c| string_list(c.get("telemetryServiceIds")))
            .unwrap_or_default();
        let mut result = evaluate_promql_query(
            &self.clickhouse,
            project_id,
            promql,
            start,
            now,
            &service_ids,
        )
        .await
        .map_err(|err| EvaluationError::Locked(err.to_string()))?;
        if result.series.len() > PROMQL_MONITOR_MAX_SERIES {
            tracing::warn!(
                monitor = %monitor_id,
                series = result.series.len(),
                judged = PROMQL_MONITOR_MAX_SERIES,
                "a PromQL monitor has more series than a check judges: those with an open incident \
                 or alert are judged first, and then the rest by their labels"
            );
            let records = self.evaluator.records();
            let open = records.series_with_open_records(project_id, monitor_id);
            result.keep_judged_series(&open.await?);
        }
        let mut payload = promql_result_to_payload(&result, promql, now);
        if let Some(obj) = payload.as_object_mut() {
            obj.insert(
                "startAndEndDate".to_string(),
                json!({
                    "startValue": start.to_rfc3339(),
                    "endValue": now.to_rfc3339(),
                }),
            );
        }
        Ok(payload)
    }

    /// Queries ClickHouse `MetricItemV3` using distribution-aware SQL aggregation
    /// (weighted mean, stored min/max, weighted histogram quantiles P50/P75/P90/P95/P99)
    /// and time bucketing (or single `Total` bucket), falling back gracefully to scalar
    /// SQL only if a minimal test table omits histogram columns.
    async fn query_metric_points_aggregated(
        &self,
        query: &AggregatedMetricQuery<'_>,
    ) -> Result<AggregatedMetricRead, EvaluationError> {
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
            labels,
        } = *query;
        let mut narrowed_by = extra_scope_clauses.to_vec();
        if let Some(fd) = filter_data {
            let entities = string_list(
                fd.get("primaryEntityIds")
                    .or_else(|| fd.get("primaryEntityId"))
                    .or_else(|| fd.get("telemetryServiceIds")),
            );
            if !entities.is_empty() {
                narrowed_by.push(of_services(&entities));
            }
            push_attribute_clauses(&mut narrowed_by, fd.get("attributes"));
        }
        let metric_in_window = [
            format!("projectId = {}", ch_quote(&project_id.to_string())),
            format!("name = {}", ch_quote(metric_name)),
            format!("time >= {}", ch_ts(start)),
            format!("time < {}", ch_ts(now)),
        ];
        let clauses = [&metric_in_window, narrowed_by.as_slice()].concat();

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

        // The newest rows are read first, so the oldest of a cut read says from when on it is whole.
        let bucket_ms = |row: &Value| {
            let bucket = row.get("bucketMs")?;
            bucket.as_i64().or_else(|| bucket.as_str()?.parse().ok())
        };
        let complete_from_ms = (rows.len() >= MAX_METRIC_QUERY_ROWS)
            .then(|| rows.iter().filter_map(bucket_ms).min())
            .flatten();
        let mut points = Vec::with_capacity(rows.len());
        for row in rows.iter().rev() {
            let Some(val) = json_f64(row.get("aggVal")).filter(|v| v.is_finite()) else {
                continue;
            };
            let ts = bucket_ms(row)
                .and_then(DateTime::from_timestamp_millis)
                .unwrap_or(now)
                .to_rfc3339();
            let mut attrs = BTreeMap::new();
            for (idx, label) in labels.iter().enumerate() {
                let alias = format!("g_{idx}");
                if let Some(s) = row.get(&alias).and_then(Value::as_str) {
                    attrs.insert(label.clone(), s.to_string());
                }
            }
            points.push(MetricPoint {
                timestamp: ts,
                value: val,
                attributes: attrs,
            });
        }
        // Nothing counted in a whole window is a total of 0, which a formula can add up: a cloud
        // writes no point for a period without a failure (`MetricWholeWindow.ts`).
        let reads_whole_window = bucket_secs.is_none() && group_by.is_empty();
        if points.is_empty() && reads_whole_window && is_total(aggregation_type) {
            let end = DateTime::from_timestamp_millis(now.timestamp_millis()).unwrap_or(now);
            points.push(MetricPoint {
                timestamp: end.to_rfc3339(),
                value: 0.0,
                attributes: BTreeMap::new(),
            });
        }
        Ok(AggregatedMetricRead {
            points,
            where_clauses: clauses,
            narrowed_by,
            complete_from_ms,
        })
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

impl GroupedRead<'_> {
    /// The series that sent something in the window, each with what every query and every formula
    /// has for it.
    fn series(&self) -> Vec<Value> {
        let mut labels_by_series: BTreeMap<&String, &Map<String, Value>> = BTreeMap::new();
        for (fingerprint, (labels, _)) in self.per_query_series.iter().flat_map(|(_, all)| all) {
            labels_by_series.entry(fingerprint).or_insert(labels);
        }
        let entry_of = |(fingerprint, labels): (&String, &Map<String, Value>)| {
            let mut queries: Vec<NamedMetricSeries> = self
                .per_query_series
                .iter()
                .map(|(alias, by_series)| NamedMetricSeries {
                    alias: alias.clone(),
                    points: by_series
                        .get(fingerprint)
                        .map(|(_, points)| points.clone())
                        .unwrap_or_default(),
                    is_grouped: false,
                })
                .collect();
            append_formulas(self.parsed_formulas, self.zero_fill, false, &mut queries);
            let results: Vec<Value> = queries
                .iter()
                .map(|series| judged_result(series, self.judge_latest_reading))
                .collect();
            let mut entry = series_entry(fingerprint, labels, results);
            let arrivals = slot_arrivals(
                self.query_arrivals,
                self.parsed_formulas,
                self.zero_fill,
                fingerprint,
            );
            if let (Some(entry), Some(arrivals)) = (entry.as_object_mut(), arrivals) {
                entry.insert("arrivals".to_string(), arrivals);
            }
            let normal = self.baselines.of_series(fingerprint);
            add_baselines(&mut entry, METRIC_BASELINES, &normal);
            entry
        };
        labels_by_series.into_iter().map(entry_of).collect()
    }

    /// Series with these labels that have no data for any query or formula.
    fn without_data(&self, silent: &[Map<String, Value>]) -> Vec<Value> {
        let queries = self.per_query_series.iter().map(|(alias, _)| alias);
        let formulas = self.parsed_formulas.iter().map(|(alias, _)| alias);
        let nothing: Vec<Value> = queries
            .chain(formulas)
            .map(|alias| series_to_metric_result_json(alias, &[]))
            .collect();
        silent
            .iter()
            .map(|labels| {
                series_entry(&compute_series_fingerprint(labels), labels, nothing.clone())
            })
            .collect()
    }
}

/// A series of the breakdown of a check (`MetricSeriesResult`).
fn series_entry(fingerprint: &str, labels: &Map<String, Value>, results: Vec<Value>) -> Value {
    json!({
        "fingerprint": fingerprint,
        "labels": labels,
        "aggregatedResults": results,
    })
}

/// The labels of a series of the breakdown.
fn labels_of_entry(series: &Value) -> Option<&Map<String, Value>> {
    series.get("labels").and_then(Value::as_object)
}

/// Whether the verdict on the check of a grouped monitor depends on whether its resource still
/// reports: it read nothing, and a criteria counts what is missing as 0
/// (`GroupedSeriesGone.needsResourceReport`).
fn depends_on_heartbeat(
    monitor_type: &str,
    step: &Map<String, Value>,
    read: &[NamedMetricSeries],
    series: &[Value],
) -> bool {
    is_infrastructure_monitor_type(monitor_type)
        && series.is_empty()
        && read.iter().all(|query| query.points.is_empty())
        && judged_criteria(step)
            .into_iter()
            .any(counts_missing_series_as_zero)
}

type SeriesByFingerprint = BTreeMap<String, (Map<String, Value>, Vec<MetricPoint>)>;

struct MetricQuerySpec<'a> {
    alias: String,
    metric_name: Option<String>,
    filter_data: Option<&'a Map<String, Value>>,
    agg_type: Option<String>,
    legend_unit: Option<String>,
    has_transform: bool,
}

impl MetricQuerySpec<'_> {
    /// Whether the query reads only the rows with an attribute it names itself
    /// (`queriesScopeHostSubset`).
    fn has_own_attributes(&self) -> bool {
        let attributes = self
            .filter_data
            .and_then(|filters| filters.get("attributes"));
        attributes
            .and_then(Value::as_object)
            .is_some_and(|attributes| !attributes.is_empty())
    }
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

/// The queries of a metric step.
struct StepQueries<'a> {
    specs: Vec<MetricQuerySpec<'a>>,
    /// The keys every query is grouped by: those of all of them. Without that, the errors of a
    /// service are divided by the requests of all services where only the errors say "by service",
    /// and series by host line up with none by host and region
    /// (`MonitorStep.getGroupByAttributeKeysFromQueryConfigs`).
    group_by: Vec<String>,
}

fn queries_of_step<'a>(
    query_configs: Option<&'a Vec<Value>>,
    cfg: Option<&'a Map<String, Value>>,
    mtype: &str,
) -> StepQueries<'a> {
    let mut specs: Vec<MetricQuerySpec<'a>> = Vec::new();
    let mut group_by: Vec<String> = Vec::new();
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
            let mut own_keys = extract_group_by_keys(query_data);
            if own_keys.is_empty() {
                own_keys = extract_group_by_keys(filter_data);
            }
            own_keys.retain(|key| !group_by.contains(key));
            group_by.append(&mut own_keys);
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
        group_by = extract_group_by_keys(cfg);
        specs.push(MetricQuerySpec {
            alias: "a".to_string(),
            metric_name: Some(metric_name.to_string()),
            filter_data: cfg,
            agg_type,
            legend_unit: None,
            has_transform: false,
        });
    }
    StepQueries { specs, group_by }
}

/// The labels of the series a data point is of.
fn labels_of(point: &MetricPoint) -> Map<String, Value> {
    let labels = point.attributes.iter();
    labels
        .map(|(label, value)| (label.clone(), Value::String(value.clone())))
        .collect()
}

fn group_points_by_fingerprint(points: &[MetricPoint]) -> SeriesByFingerprint {
    let mut grouped_map: SeriesByFingerprint = BTreeMap::new();
    for pt in points {
        let label_map = labels_of(pt);
        let fp = compute_series_fingerprint(&label_map);
        grouped_map
            .entry(fp)
            .or_insert_with(|| (label_map, Vec::new()))
            .1
            .push(pt.clone());
    }
    grouped_map
}

/// The unit each metric's values are in, by its name in lower case: as the catalogue of the
/// monitor's platform has it, and else as the metric's source declared it. For a metric that is
/// read twice the first query decides.
fn units_by_metric_name(
    mtype: &str,
    specs: &[MetricQuerySpec<'_>],
    catalog: &MetricCatalog,
) -> Map<String, Value> {
    let mut units = Map::new();
    for spec in specs {
        let Some(name) = spec.metric_name.as_deref() else {
            continue;
        };
        let attributes = spec
            .filter_data
            .and_then(|filter| filter.get("attributes")?.as_object());
        let unit = catalogue_unit(mtype, name, attributes).or(catalog.declared_unit(name));
        if let Some(unit) = unit {
            units
                .entry(name.to_lowercase())
                .or_insert_with(|| json!(unit));
        }
    }
    units
}

/// The formulas of a step in their order, each with the name that later ones and the criteria
/// call it by.
fn named_formulas(formula_configs: Option<&Vec<Value>>) -> Vec<(String, String)> {
    let configs = formula_configs.into_iter().flatten().enumerate();
    configs
        .map(|(place, config)| {
            let alias = config
                .pointer("/metricAliasData/metricVariable")
                .and_then(Value::as_str)
                .map_or_else(|| format!("f{place}"), ToString::to_string);
            let formula = config
                .pointer("/metricFormulaData/metricFormula")
                .or_else(|| config.get("metricFormula"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            (alias, formula.to_string())
        })
        .collect()
}

/// Works out the formulas over the queries before them. One that cannot be read has no data: the
/// rest of the monitor is judged all the same.
fn append_formulas(
    formulas: &[(String, String)],
    zero_fill: &ZeroFill,
    is_grouped: bool,
    named_series: &mut Vec<NamedMetricSeries>,
) {
    for (alias, formula) in formulas {
        let points = evaluate_metric_formula(formula, named_series, zero_fill);
        let points = points.unwrap_or_else(|err| {
            tracing::error!(error = %err, alias, "Failed to evaluate a metric monitor's formula.");
            Vec::new()
        });
        named_series.push(NamedMetricSeries {
            alias: alias.clone(),
            points,
            is_grouped,
        });
    }
}

/// What the criteria read of a query or a formula: all of it, or the latest reading of each
/// series. The formulas were worked out over all of it before.
fn judged_result(series: &NamedMetricSeries, judges_latest_reading: bool) -> Value {
    if judges_latest_reading {
        let latest = retain_latest_per_series(series.points.clone());
        series_to_metric_result_json(&series.alias, &latest)
    } else {
        series_to_metric_result_json(&series.alias, &series.points)
    }
}

#[cfg(test)]
mod metric_queries_unit_tests {
    use super::*;

    #[test]
    fn group_points_and_formula_eval_cover_helpers() {
        let pts = vec![MetricPoint {
            timestamp: Utc::now().to_rfc3339(),
            value: 10.0,
            attributes: BTreeMap::from([("host".to_string(), "h1".to_string())]),
        }];
        let grouped = group_points_by_fingerprint(&pts);
        assert_eq!(grouped.len(), 1);

        let mut named = vec![NamedMetricSeries {
            alias: "a".to_string(),
            points: pts,
            is_grouped: true,
        }];
        let formulas = vec![json!({
            "metricAliasData": { "metricVariable": "f1" },
            "metricFormulaData": { "metricFormula": "$a * 2" }
        })];
        let formulas = named_formulas(Some(&formulas));
        append_formulas(&formulas, &ZeroFill::default(), true, &mut named);
        let results: Vec<Value> = named
            .iter()
            .map(|series| judged_result(series, true))
            .collect();
        assert_eq!(results.len(), 2);
        assert_eq!(results[1]["data"][0]["value"], 20.0);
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
