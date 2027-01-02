//! ClickHouse queries for profiles, LLM, and metric/infrastructure monitors.

use super::attribute_filters::{attribute_clauses, attributes_of};
use super::metric_arrivals::{slot_arrivals, step_judges_freshness, ArrivalQuery, QueryArrivals};
use super::metric_baselines::{hours_of, BaselinesAsked, JudgedQuery, StepBaselines};
use super::promql::PromqlStep;
use super::step_memory::StepMemory;
use super::*;
use crate::anomaly::metric_history::HistoryQuery;
use crate::anomaly::payload::{add_baselines, METRIC_BASELINES};
use crate::criteria::{
    counts_missing_series_as_zero, NotJudged, HAS_MORE_RESOURCES, RESOURCE_STILL_REPORTS,
    SILENT_SERIES,
};
use crate::criteria_types::{is_infrastructure_monitor_type, monitor_type};
use crate::evaluator::{
    is_managed_device_quiet_window, EvaluationError, EVERY_MANAGED_DEVICE_WAS_READ,
};
use crate::grouping::{compute_series_fingerprint, WHOLE_MONITOR_FINGERPRINT};
use crate::infra_scoping::{
    aggregation_bucket_seconds, build_distribution_metric_sql, build_scalar_metric_sql, ch_in_list,
    ch_quote, ch_ts, convert_value_for_legend, default_metric_lookback_seconds,
    extract_group_by_keys, extract_lookback_seconds_with_default, latest_reading_clause,
    load_metric_catalog, longest_bucket_ms, metric_config_for_step, names_services, non_empty_str,
    of_services, resolve_infra_scope, string_list, table_of_metric, FinishedPods, MetricRows,
    ResolvedInfraScope, DEFAULT_LLM_LOOKBACK_SECONDS, DEFAULT_PROFILES_LOOKBACK_SECONDS,
    IS_PRESENT, MAX_LLM_LOOKBACK_SECONDS, MAX_METRIC_QUERY_ROWS, SCALAR_ROW_HAS_VALUE_SQL,
};
use crate::metric_formula::{
    evaluate_metric_formula, MetricPoint, NamedMetricSeries, SeriesAttributes,
};
use crate::metric_zero_fill::{is_total, MetricCatalog, ZeroFill};
use crate::packed_series::packed;
use crate::platform_metric_units::catalogue_unit;
use crate::retry_hints::judged_criteria;
use crate::silent_series::{is_between_readings, ExpectedSeries, BETWEEN_READINGS};
use crate::step_metrics::view_of_step;
use crate::stored_check::has_more_than_is_kept;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::{is_mutable_metric_name, ClickHouseError};
use ou_model_hooks::metric_name::stored_metric_name;
use ou_model_hooks::monitor_steps::telemetry_limits::queries_problem;
use ou_runtime::job_places::WaitsOutside as _;
use ou_runtime::turns::{out_of_the_way, Turns};
use ou_telemetry::profile_kinds::{OneUnit, TypeInWindow};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// The labels of each series that the queries of a check read, with its fingerprint. They are
/// there once, for all the data points of the series.
#[derive(Debug, Default)]
struct KnownSeries(HashMap<Arc<SeriesAttributes>, String>);

impl KnownSeries {
    /// These labels, if a data point had them before.
    fn labels(&self, labels: &SeriesAttributes) -> Option<Arc<SeriesAttributes>> {
        let known = self.0.get_key_value(labels);
        known.map(|(labels, _)| Arc::clone(labels))
    }

    fn add(&mut self, labels: SeriesAttributes) -> Arc<SeriesAttributes> {
        let fingerprint = compute_series_fingerprint(&labels_as_json(&labels));
        let labels = Arc::new(labels);
        self.0.insert(Arc::clone(&labels), fingerprint);
        labels
    }

    fn fingerprint_of(&self, point: &MetricPoint) -> &str {
        let known = self.0.get(&point.attributes);
        known.map_or(WHOLE_MONITOR_FINGERPRINT, String::as_str)
    }
}

/// One series of a grouped step.
struct SeriesRead<'a> {
    labels: &'a SeriesAttributes,
    /// Its data points in each query of the step.
    points: Vec<Vec<&'a MetricPoint>>,
}

/// What a grouped step read.
struct GroupedRead<'a> {
    /// By their fingerprints. A step that is not grouped has none.
    series: BTreeMap<&'a str, SeriesRead<'a>>,
    query_names: Vec<&'a str>,
    parsed_formulas: &'a [(String, String)],
    zero_fill: &'a ZeroFill,
    query_arrivals: &'a [(String, Option<QueryArrivals>)],
    baselines: &'a StepBaselines,
    judge_latest_reading: bool,
}

/// Whose metrics a step reads, and in which window.
#[derive(Clone, Copy)]
struct StepWindow<'a> {
    project_id: Uuid,
    mtype: &'a str,
    cfg: Option<&'a Map<String, Value>>,
    start: DateTime<Utc>,
    now: DateTime<Utc>,
    /// The keys every query is grouped by.
    group_by: &'a [String],
}

/// The rows of `MetricItemV3` a query of a step reads.
struct RowsOfQuery {
    scope: ResolvedInfraScope,
    /// The conditions besides the metric's name and the window.
    narrowed_by: Vec<String>,
    /// The pods whose rows do not count.
    finished_pods: Option<FinishedPods>,
    /// The attribute each key of the step has in these rows.
    group_by: Vec<String>,
}

/// The rows behind what a check read, for its reasons to name their resources.
pub(crate) struct RowsOfCheck {
    /// What the monitor watches.
    pub(crate) scope: ResolvedInfraScope,
    pub(crate) conditions: Vec<String>,
    /// The labels of its series, each with the attribute it is in these rows.
    pub(crate) labels: Vec<(String, String)>,
}

/// What the queries of one evaluation of a metric step are read with.
struct MetricStepRead<'a> {
    window: StepWindow<'a>,
    /// The width of the time buckets, or `None` for one over the whole window.
    bucket_secs: Option<i64>,
    /// How long one data point stands for.
    data_point_ms: i64,
    catalog: &'a MetricCatalog,
    baselines_asked: &'a BaselinesAsked,
    judges_freshness: bool,
    judges_latest_reading: bool,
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
    /// The conditions besides the metric's name and the window.
    narrowed_by: &'a [String],
    /// The pods whose rows do not count.
    finished_pods: Option<&'a FinishedPods>,
    aggregation_type: Option<&'a str>,
    /// Whether a data point is what its series said last in the point's time, and not all it said.
    reads_latest: bool,
    /// The attributes the rows are grouped by, and the label each is in a series.
    group_by: &'a [String],
    labels: &'a [String],
}

struct AggregatedMetricRead {
    /// The oldest first.
    points: Vec<MetricPoint>,
    /// The conditions they were read with.
    where_clauses: Vec<String>,
    /// From when on they are whole, when the read was cut at its row limit.
    complete_from_ms: Option<i64>,
}

/// What can be wrong with an AI answer, as ingest stores it in `llmIssues`.
const LLM_ANSWER_ISSUES: [&str; 5] = ["failed", "refused", "cut_off", "empty", "flagged"];

/// The longest an AI monitor can wait before it calls an answer slow.
const MAX_SLOW_ANSWER_SECONDS: f64 = 24.0 * 60.0 * 60.0;

/// What makes an answer bad for an AI monitor (Node's `getBadAnswerRule`): a problem it counts,
/// or taking longer than its limit. A monitor with neither could never see a bad answer, so it
/// counts every problem.
fn bad_answer_sql(cfg: Option<&Map<String, Value>>) -> String {
    let picked = cfg.and_then(|cfg| cfg.get("issues")?.as_array());
    let is_picked = |issue: &&str| {
        picked.is_none_or(|picked| {
            picked
                .iter()
                .any(|value| value.as_str().map(str::trim) == Some(*issue))
        })
    };
    let mut issues: Vec<&str> = LLM_ANSWER_ISSUES.into_iter().filter(is_picked).collect();
    let slow_after_ms = cfg
        .and_then(|cfg| cfg.get("slowAnswerSeconds"))
        .and_then(|seconds| {
            seconds
                .as_f64()
                .or_else(|| seconds.as_str()?.trim().parse::<f64>().ok())
        })
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
        .map(|seconds| (seconds.min(MAX_SLOW_ANSWER_SECONDS) * 1000.0).round() as u64);
    if issues.is_empty() && slow_after_ms.is_none() {
        issues = LLM_ANSWER_ISSUES.to_vec();
    }
    let mut conditions: Vec<String> = issues
        .into_iter()
        .map(|issue| match issue {
            // By its status too, so the calls from before the column count.
            "failed" => "statusCode = 2 OR has(llmIssues, 'failed')".to_string(),
            other => format!("has(llmIssues, '{other}')"),
        })
        .collect();
    if let Some(milliseconds) = slow_after_ms {
        conditions.push(format!("durationUnixNano > {}", milliseconds * 1_000_000));
    }
    format!("({})", conditions.join(" OR "))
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

        let mut clauses = vec![
            format!("projectId = {}", ch_quote(&project_id.to_string())),
            format!("startTime >= {}", ch_ts(start)),
            format!("startTime < {}", ch_ts(now)),
            "retentionDate >= now()".to_string(),
        ];
        if let Some(cfg) = cfg {
            let service_ids = string_list(cfg.get("telemetryServiceIds"));
            if !service_ids.is_empty() {
                clauses.push(format!("primaryEntityId IN ({})", ch_in_list(&service_ids)));
            }
            let entity_keys = string_list(cfg.get("entityKeys"));
            if !entity_keys.is_empty() {
                clauses.push(format!(
                    "hasAny(entityKeys, [{}])",
                    ch_in_list(&entity_keys)
                ));
            }
            let profile_types = string_list(cfg.get("profileTypes"));
            if let Some(text) = typed_text(cfg.get("profileType")) {
                // Asked of no index: one says what types every project has. See
                // `ou_db_ch::not_by_index`.
                clauses.push(format!(
                    "bitOr(positionCaseInsensitiveUTF8(ifNull(profileType, ''), {}) > 0, \
                     ignore(projectId))",
                    ch_quote(text)
                ));
            } else if !profile_types.is_empty() {
                clauses.push(format!("profileType IN ({})", ch_in_list(&profile_types)));
            }
            clauses.extend(attribute_clauses(attributes_of(cfg))?);
        }

        let profile_where = clauses.join(" AND ");
        let sql = format!("SELECT count() AS cnt FROM ProfileItemV3 WHERE {profile_where}");
        let count = self.query_single_u64(&sql, "cnt").await?;

        let mut payload = json!({
            "profileCount": count,
            "evaluatedAt": now.to_rfc3339(),
        });

        if let Some(func_name) = cfg.and_then(|c| non_empty_str(c.get("functionName"))) {
            // Nanoseconds, bytes and counts cannot be added: whichever types the monitor reads, the
            // share is of those with one unit.
            let (columns, grouping) = (TypeInWindow::COLUMNS, TypeInWindow::GROUPING);
            let sql =
                format!("SELECT {columns} FROM ProfileItemV3 WHERE {profile_where} {grouping}");
            let types = self.clickhouse.query_json_rows::<TypeInWindow>(&sql).await;
            let types = types.map_err(|err| EvaluationError::Telemetry(err.to_string()))?;
            let read = OneUnit::of(&types);
            let share_profile_where = match &read {
                Some(read) => {
                    let types = ch_in_list(&read.types);
                    format!("{profile_where} AND profileType IN ({types})")
                }
                None => profile_where,
            };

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
            // A read that fails, fails the check: without its share the check would end the incident
            // of a function that is as hot as before.
            let rows = self.query_rows(&sample_sql).await?;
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
                            "profileTypes": read.as_ref().map(|read| &read.types),
                            "leftOutProfileTypes": read.as_ref().map(|read| &read.left_out),
                        }),
                    );
                }
            }
        }

        Ok(payload)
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
        ];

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
        }
        // Last, as the keys of a span's attributes take the longest to read.
        clauses.push(
            "(isLlmSpan = 1 OR has(attributeKeys, 'gen_ai.system') OR has(attributeKeys, 'gen_ai.request.model'))".to_string(),
        );

        let bad_expr = bad_answer_sql(cfg);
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
        steps: &Value,
        step: &Map<String, Value>,
        now: DateTime<Utc>,
        memory: &mut StepMemory,
    ) -> Result<Value, EvaluationError> {
        let cfg = metric_config_for_step(step, mtype);
        let lookback = extract_lookback_seconds_with_default(
            cfg,
            "lastXSecondsOfMetrics",
            None,
            default_metric_lookback_seconds(mtype),
        );
        let start = now - ChronoDuration::seconds(lookback);

        let view_config = view_of_step(cfg, step);
        let view_config = view_config.as_ref();

        if cfg.is_none() && view_config.is_none() {
            let why = format!("This {mtype} monitor has no settings that say what it checks.");
            return Err(NotJudged(why).into());
        }

        // The form keeps the PromQL query of a step that is written with the query builder again
        // (`MonitorStepMetricMonitor.ts`).
        let language = cfg.and_then(|cfg| cfg.get("queryLanguage")?.as_str());
        if let Some(config) = cfg.filter(|_| language == Some("PromQL")) {
            let of = PromqlStep {
                project_id,
                monitor_id,
                monitor_type: mtype,
                steps,
                step,
                config,
            };
            return self.evaluate_promql(&of, (start, now), memory).await;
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
        let formula_configs = view_config
            .and_then(|vc| vc.get("formulaConfigs"))
            .and_then(Value::as_array);
        let StepQueries { specs, group_by } = queries_of_step(query_configs, cfg, mtype);
        let parsed_formulas = named_formulas(formula_configs);
        let has_query = specs.iter().any(|spec| spec.metric_name.is_some());
        let has_formula = parsed_formulas
            .iter()
            .any(|(_, formula)| !formula.trim().is_empty());
        if !has_query && !has_formula {
            let why = format!("This {mtype} monitor has no settings that say what it checks.");
            return Err(NotJudged(why).into());
        }
        let filters: Vec<_> = specs.iter().map(|spec| spec.filter_data).collect();
        let formulas = parsed_formulas.iter().map(|(_, formula)| formula.as_str());
        if let Some(why) = queries_problem(&filters, &formulas.collect::<Vec<_>>()) {
            return Err(EvaluationError::OverLimit(NotJudged(why)));
        }
        let names = specs.iter().filter_map(|spec| spec.metric_name.clone());
        let names: Vec<String> = names.collect();
        let catalog = load_metric_catalog(&self.pool, project_id, &names).await;
        let baselines_asked = BaselinesAsked::by_step(step, view_config);
        let step_read = MetricStepRead {
            window: StepWindow {
                project_id,
                mtype,
                cfg,
                start,
                now,
                group_by: &group_by,
            },
            bucket_secs,
            data_point_ms: bucket_secs.unwrap_or(lookback).saturating_mul(1_000),
            catalog: &catalog,
            baselines_asked: &baselines_asked,
            judges_freshness: step_judges_freshness(step),
            judges_latest_reading: judge_latest_reading,
        };
        let mut named_series: Vec<NamedMetricSeries> = Vec::new();
        let mut counting: Vec<String> = Vec::new();
        let mut query_arrivals: Vec<(String, Option<QueryArrivals>)> = Vec::new();
        let mut complete_from_ms: Option<i64> = None;
        let mut query_attributes: Vec<Value> = Vec::new();
        let is_grouped = !group_by.is_empty();
        let mut baselines = StepBaselines::default();
        let mut known = KnownSeries::default();
        let mut first_scope = resolve_infra_scope(&self.pool, project_id, mtype, cfg, None).await;

        for (place, spec) in specs.iter().enumerate() {
            let query = (place, spec);
            let read = self
                .read_metric_query(&step_read, query, &mut baselines, &mut known, memory)
                .await?;
            query_attributes.push(spec.attributes_read(&read.scope.applied_attributes));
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
            named_series.push(NamedMetricSeries {
                alias: spec.alias.clone(),
                points: read.points,
                is_grouped,
            });
        }

        let nothing_came = named_series.iter().all(|series| series.points.is_empty());
        let watched_one = first_scope.primary_identifier.as_deref();
        let mut is_between = match watched_one.filter(|_| nothing_came) {
            Some(one) => {
                let window = (start, now);
                is_between_readings(&self.pool, project_id, (mtype, one), window).await?
                    // A reading that came in this window had none of what is looked at.
                    && self
                        .resource_still_reports(project_id, mtype, watched_one, window)
                        .await
                        != Some(true)
            }
            None => false,
        };

        let zero_fill = ZeroFill::new(
            bucket_secs.map(longest_bucket_ms),
            now.timestamp_millis(),
            counting,
        );
        let mut grouped = GroupedRead {
            series: BTreeMap::new(),
            query_names: specs.iter().map(|spec| spec.alias.as_str()).collect(),
            parsed_formulas: &parsed_formulas,
            zero_fill: &zero_fill,
            query_arrivals: &query_arrivals,
            baselines: &baselines,
            judge_latest_reading,
        };
        if is_grouped {
            grouped.tell_apart(&named_series, &known).await;
        }
        let only_where_seen = cfg
            .filter(|_| is_grouped && mtype == monitor_type::OPENSTACK)
            .and_then(|cfg| non_empty_str(cfg.get("onlyWhereSeen")));
        if let Some(fact) = only_where_seen {
            let cloud = first_scope
                .primary_identifier
                .as_deref()
                .unwrap_or_default();
            let machines = self.machines_seen_with(project_id, cloud, fact).await?;
            let is_seen = |series: &SeriesRead<'_>| machines.have(series.labels);
            grouped.series.retain(|_, series| is_seen(series));
        }
        let mut series_breakdown = grouped.entries(memory).await?;
        let only_some = specs.iter().any(MetricQuerySpec::has_own_attributes);
        let watched = first_scope.absence_kind.as_ref();
        let mut silent_series = Vec::new();
        let mut has_more_resources = false;
        if let Some(expected) = ExpectedSeries::of_step(mtype, step, watched, &group_by, only_some)
            .filter(|expected| complete_from_ms.is_none() || !expected.needs_the_whole_window())
        {
            let reporting = grouped.series.values().map(|series| series.labels);
            let missing = expected.missing_among(reporting, &self.pool, project_id, (start, now));
            let mut missing = missing.await?;
            if !missing.between_readings.is_empty() {
                let read = self.resources_that_report(project_id, &expected.kind, (start, now));
                expected.miss_those_read(&read.await?, &mut missing);
            }
            is_between |=
                nothing_came && missing.labels.is_empty() && !missing.between_readings.is_empty();
            silent_series = grouped.without_data(&missing.labels, memory).await?;
            has_more_resources = missing.has_more;
        }
        drop(grouped);

        let is_shown = !has_more_than_is_kept(&series_breakdown);
        let named_series = of_all_series(
            named_series,
            &parsed_formulas,
            &zero_fill,
            (is_grouped, is_shown),
        )
        .await;
        let points = named_series.iter().map(|series| series.points.len());
        memory.hold_results(points.sum()).await?;
        let mut turns = Turns::start();
        let mut metric_results: Vec<Value> = Vec::with_capacity(named_series.len());
        for series in &named_series {
            metric_results.push(judged_result(series, judge_latest_reading));
            turns.next().await;
        }
        let judged = series_breakdown.len() + silent_series.len();
        memory.hold_judged(judged).await?;

        let mut payload = json!({
            "metricResult": metric_results,
            "startAndEndDate": {
                "startValue": start.to_rfc3339(),
                "endValue": now.to_rfc3339(),
            },
            "dataPointIntervalMs": step_read.data_point_ms,
            "nativeUnitsByMetricName": units_by_metric_name(mtype, &specs, &catalog),
            "queryAttributes": query_attributes,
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
            if has_more_resources {
                obj.insert(HAS_MORE_RESOURCES.to_string(), json!(true));
            }
            if is_between {
                obj.insert(BETWEEN_READINGS.to_string(), json!(true));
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
        if mtype == monitor_type::METRICS && is_managed_device_quiet_window(&payload) {
            let queries = specs.iter().map(|spec| spec.filter_data);
            let queries: Vec<_> = queries.map(|query| query.and_then(attributes_of)).collect();
            let was_read = self.every_managed_device_was_read(project_id, &queries, (start, now));
            payload[EVERY_MANAGED_DEVICE_WAS_READ] = json!(was_read.await);
        }
        Ok(payload)
    }

    /// Reads the query of a metric step at `place`: its data points, when its series got their
    /// data and what is normal for it, as far as a criteria of the step asks.
    async fn read_metric_query(
        &self,
        step: &MetricStepRead<'_>,
        (place, spec): (usize, &MetricQuerySpec<'_>),
        baselines: &mut StepBaselines,
        known: &mut KnownSeries,
        memory: &mut StepMemory,
    ) -> Result<MetricQueryRead, EvaluationError> {
        let StepWindow {
            project_id,
            start,
            now,
            group_by: labels,
            ..
        } = step.window;
        let RowsOfQuery {
            scope,
            narrowed_by,
            finished_pods,
            group_by,
        } = rows_of_query(&self.pool, &step.window, spec).await?;
        let Some(name) = spec.metric_name.as_deref() else {
            return Ok(MetricQueryRead {
                scope,
                points: Vec::new(),
                arrivals: None,
                complete_from_ms: None,
            });
        };

        let AggregatedMetricRead {
            mut points,
            where_clauses,
            complete_from_ms,
        } = {
            let query = AggregatedMetricQuery {
                project_id,
                metric_name: name,
                start,
                now,
                bucket_secs: step.bucket_secs,
                narrowed_by: &narrowed_by,
                finished_pods: finished_pods.as_ref(),
                aggregation_type: spec.agg_type.as_deref(),
                // The one value of a whole window is made of all that was said in it.
                reads_latest: step.judges_latest_reading && step.bucket_secs.is_some(),
                group_by: &group_by,
                labels,
            };
            self.query_metric_points_aggregated(&query, known, memory)
                .await?
        };

        // What is corrected is written again, which says nothing of when its data came.
        let arrivals = if step.judges_freshness && !is_mutable_metric_name(name) {
            self.read_query_arrivals(&ArrivalQuery {
                where_clauses: &where_clauses,
                group_by: &group_by,
                labels,
                points: &points,
                window_end: now,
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
            let is_grouped = !labels.is_empty();
            let hours = hours_of(&points, |point| {
                let fingerprint = if is_grouped {
                    known.fingerprint_of(point)
                } else {
                    WHOLE_MONITOR_FINGERPRINT
                };
                fingerprint.to_string()
            });
            let (entity_clauses, scope_clauses): (Vec<String>, Vec<String>) = narrowed_by
                .into_iter()
                .partition(|clause| names_services(clause));
            let judged = JudgedQuery {
                place,
                history: HistoryQuery {
                    project_id,
                    metric_name: name,
                    entity_clauses: &entity_clauses,
                    scope_clauses: &scope_clauses,
                    finished_pods: finished_pods.as_ref(),
                    aggregation: spec.agg_type.as_deref(),
                    group_by: &group_by,
                    labels,
                    data_point_secs: step.data_point_ms / 1_000,
                    series: hours.values().flatten().collect::<HashSet<_>>().len(),
                    reads_only_own_rows: false,
                    window: (now - start).to_std().unwrap_or_default(),
                },
                hours,
                native_unit,
                legend_unit,
            };
            let of_hours = judged.hours.values().map(|series| series.len());
            let count = of_hours.sum::<usize>().saturating_mul(windows.len());
            memory.hold_baselines(count).await?;
            self.read_query_baselines(&judged, windows, baselines).await;
        }
        Ok(MetricQueryRead {
            scope,
            points,
            arrivals,
            complete_from_ms,
        })
    }

    /// Queries the metric's rows in ClickHouse using distribution-aware SQL aggregation
    /// (weighted mean, stored min/max, weighted histogram quantiles P50/P75/P90/P95/P99)
    /// and time bucketing (or single `Total` bucket). What OneUptime measures of incidents and
    /// alerts are plain values, as in the explorer's chart, and so are the rows of a minimal test
    /// table that omits the columns of histograms.
    async fn query_metric_points_aggregated(
        &self,
        query: &AggregatedMetricQuery<'_>,
        known: &mut KnownSeries,
        memory: &mut StepMemory,
    ) -> Result<AggregatedMetricRead, EvaluationError> {
        let AggregatedMetricQuery {
            project_id,
            metric_name,
            start,
            now,
            bucket_secs,
            narrowed_by,
            finished_pods,
            aggregation_type,
            reads_latest,
            group_by,
            labels,
        } = *query;
        let (metric_in_window, of_pods) =
            rows_in_window((project_id, metric_name), (start, now), finished_pods);
        let clauses = [&metric_in_window, narrowed_by, of_pods.as_slice()].concat();
        let scalar_sql = || {
            let table = table_of_metric(project_id, metric_name);
            let mut clauses = clauses.clone();
            if reads_latest {
                let rows = clauses.join(" AND ");
                let rows = format!("{table} WHERE {rows} AND {SCALAR_ROW_HAS_VALUE_SQL}");
                clauses.push(latest_reading_clause(&rows, group_by, bucket_secs, now));
            }
            build_scalar_metric_sql(
                &table,
                &clauses,
                aggregation_type,
                group_by,
                bucket_secs,
                now,
            )
        };

        let (mut points, complete_from_ms) = if is_mutable_metric_name(metric_name) {
            self.read_points(&scalar_sql(), labels, now, known, memory)
                .await?
        } else {
            let [of_project, of_name, _] = metric_in_window;
            let of_metric = [&[of_project, of_name], narrowed_by, of_pods.as_slice()].concat();
            let rows = MetricRows {
                metric_name,
                conditions: &of_metric,
                starts: &[start],
                lasting: now - start,
                only_latest: reads_latest,
            };
            let dist_sql =
                build_distribution_metric_sql(&rows, aggregation_type, group_by, bucket_secs, now);
            let read = self.read_points(&dist_sql, labels, now, known, memory);
            match read.await {
                Err(err) if is_unknown_column_error(&err) => {
                    self.read_points(&scalar_sql(), labels, now, known, memory)
                        .await?
                }
                read => read?,
            }
        };

        // Nothing counted in a whole window is a total of 0, which a formula can add up: a cloud
        // writes no point for a period without a failure (`MetricWholeWindow.ts`).
        let reads_whole_window = bucket_secs.is_none() && group_by.is_empty();
        if points.is_empty() && reads_whole_window && is_total(aggregation_type) {
            let end = DateTime::from_timestamp_millis(now.timestamp_millis()).unwrap_or(now);
            points.push(MetricPoint {
                timestamp: end.to_rfc3339(),
                value: 0.0,
                attributes: Arc::default(),
            });
        }
        Ok(AggregatedMetricRead {
            points,
            where_clauses: clauses,
            complete_from_ms,
        })
    }

    /// The data points that `sql` reads, the oldest first, and from when on they are whole, when
    /// the read was cut at its row limit. Each is counted as it comes, so that a check which finds
    /// too much never has all of it.
    async fn read_points(
        &self,
        sql: &str,
        labels: &[String],
        now: DateTime<Utc>,
        known: &mut KnownSeries,
        memory: &mut StepMemory,
    ) -> Result<(Vec<MetricPoint>, Option<i64>), EvaluationError> {
        let unread = |err: ClickHouseError| EvaluationError::Telemetry(err.to_string());
        let waited_before = memory.waited();
        let read = async {
            let rows = self.clickhouse.stream_json_rows(sql).await;
            let mut rows = rows.map_err(unread)?;
            let mut points = Vec::new();
            // The newest rows are read first, so the oldest of a cut read says from when on it is
            // whole.
            let (mut count, mut oldest_ms) = (0, None);
            loop {
                let row = match rows.next_row().await {
                    Ok(Some(row)) => row,
                    Ok(None) => break,
                    // The time of a query goes on while its check waits with the answer half read.
                    Err(error) if memory.waited() > waited_before => {
                        tracing::debug!(%error, "a query ended whose check had to wait for memory");
                        return Err(EvaluationError::Busy);
                    }
                    Err(error) => return Err(unread(error)),
                };
                let at_ms = row
                    .get("bucketMs")
                    .and_then(|bucket| bucket.as_i64().or_else(|| bucket.as_str()?.parse().ok()));
                count += 1;
                oldest_ms = oldest_ms.into_iter().chain(at_ms).min();
                let value = json_f64(row.get("aggVal"));
                let Some(value) = value.filter(|value| value.is_finite()) else {
                    continue;
                };
                let attribute_of = |(place, label): (usize, &String)| {
                    let value = row.get(format!("g_{place}"))?.as_str()?;
                    Some((label.clone(), value.to_string()))
                };
                let of_row = labels.iter().enumerate().filter_map(attribute_of);
                let of_row: SeriesAttributes = of_row.collect();
                let attributes = if let Some(attributes) = known.labels(&of_row) {
                    attributes
                } else {
                    memory.hold_labels(&of_row).await?;
                    known.add(of_row)
                };
                memory.hold_point().await?;
                points.push(MetricPoint {
                    timestamp: at_ms
                        .and_then(DateTime::from_timestamp_millis)
                        .unwrap_or(now)
                        .to_rfc3339(),
                    value,
                    attributes,
                });
            }
            points.reverse();
            Ok((points, oldest_ms.filter(|_| count >= MAX_METRIC_QUERY_ROWS)))
        };
        read.outside().await
    }

    pub(super) async fn query_rows(&self, sql: &str) -> Result<Vec<Value>, EvaluationError> {
        self.clickhouse
            .query_json_rows::<Value>(sql)
            .await
            .map_err(|err| EvaluationError::Telemetry(err.to_string()))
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

/// What the queries and the formulas of a check give for all its series together. Each series is
/// judged by its own results: these are for who looks at the check, and have no data points when
/// it has more series than anybody is shown.
async fn of_all_series(
    mut named_series: Vec<NamedMetricSeries>,
    formulas: &[(String, String)],
    zero_fill: &ZeroFill,
    (is_grouped, is_shown): (bool, bool),
) -> Vec<NamedMetricSeries> {
    if !is_shown {
        let of_formulas = formulas.iter().map(|(alias, _)| alias.clone());
        let names = named_series.into_iter().map(|series| series.alias);
        let without_points = |alias| NamedMetricSeries {
            alias,
            points: Vec::new(),
            is_grouped,
        };
        return names.chain(of_formulas).map(without_points).collect();
    }
    for formula in formulas {
        let points = named_series.iter().map(|series| series.points.len());
        let bytes = points.sum::<usize>() * size_of::<MetricPoint>();
        let work = || formula_series(formula, zero_fill, is_grouped, &named_series);
        let of_formula = out_of_the_way(bytes, work).await;
        named_series.push(of_formula);
    }
    named_series
}

/// The conditions on the rows of a metric in a window, and that on the pods that do not count.
fn rows_in_window(
    (project_id, metric_name): (Uuid, &str),
    (start, end): (DateTime<Utc>, DateTime<Utc>),
    finished_pods: Option<&FinishedPods>,
) -> ([String; 3], Option<String>) {
    let in_window = format!("time >= {} AND time < {}", ch_ts(start), ch_ts(end));
    let of_pods = finished_pods.map(|pods| pods.left_out_of_window(&in_window));
    let metric_in_window = [
        format!("projectId = {}", ch_quote(&project_id.to_string())),
        format!("name = {}", ch_quote(metric_name)),
        in_window,
    ];
    (metric_in_window, of_pods)
}

/// The rows a query reads: those of what the monitor watches that the query's own filters keep.
async fn rows_of_query(
    pool: &PgPool,
    step: &StepWindow<'_>,
    spec: &MetricQuerySpec<'_>,
) -> Result<RowsOfQuery, NotJudged> {
    let metric_name = spec.metric_name.as_deref();
    let scope = resolve_infra_scope(pool, step.project_id, step.mtype, step.cfg, metric_name).await;
    let Some(name) = metric_name else {
        return Ok(RowsOfQuery {
            scope,
            narrowed_by: Vec::new(),
            finished_pods: None,
            group_by: Vec::new(),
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

    let mut narrowed_by = scope.sql_clauses.clone();
    narrowed_by.extend(spec.own_clauses(&scope.applied_attributes)?);
    let finished_pods = if step.mtype == monitor_type::KUBERNETES {
        let cluster = scope.primary_identifier.as_deref();
        FinishedPods::not_counted_in(name, step.project_id, cluster)
    } else {
        None
    };
    Ok(RowsOfQuery {
        scope,
        narrowed_by,
        finished_pods,
        group_by,
    })
}

/// The rows that the query of a step at `place` read in a window. The conditions are worked out
/// from the monitor again: what a check says may come from outside.
pub(crate) async fn rows_of_check(
    pool: &PgPool,
    (project_id, mtype): (Uuid, &str),
    step: &Map<String, Value>,
    place: usize,
    (start, now): (DateTime<Utc>, DateTime<Utc>),
) -> Result<Option<RowsOfCheck>, NotJudged> {
    let cfg = metric_config_for_step(step, mtype);
    let view_config = cfg.and_then(|cfg| cfg.get("metricViewConfig"));
    let view_config = view_config.or_else(|| step.get("metricViewConfig"));
    let query_configs = view_config.and_then(|view| view.get("queryConfigs")?.as_array());
    let StepQueries { specs, group_by } = queries_of_step(query_configs, cfg, mtype);
    let spec = specs.get(place);
    let Some((spec, name)) = spec.and_then(|spec| Some((spec, spec.metric_name.as_deref()?)))
    else {
        return Ok(None);
    };
    let window = StepWindow {
        project_id,
        mtype,
        cfg,
        start,
        now,
        group_by: &group_by,
    };
    let rows = rows_of_query(pool, &window, spec).await?;
    let finished_pods = rows.finished_pods.as_ref();
    let (in_window, of_pods) = rows_in_window((project_id, name), (start, now), finished_pods);
    let narrowed_by = rows.narrowed_by.as_slice();
    Ok(Some(RowsOfCheck {
        scope: rows.scope,
        conditions: [&in_window, narrowed_by, of_pods.as_slice()].concat(),
        labels: group_by.into_iter().zip(rows.group_by).collect(),
    }))
}

impl<'a> GroupedRead<'a> {
    /// Tells the data points of the queries apart by their series.
    async fn tell_apart(&mut self, queries: &'a [NamedMetricSeries], known: &'a KnownSeries) {
        let mut turns = Turns::start();
        for (place, query) in queries.iter().enumerate() {
            for point in &query.points {
                let series = self.series.entry(known.fingerprint_of(point));
                let series = series.or_insert_with(|| SeriesRead {
                    labels: &point.attributes,
                    points: vec![Vec::new(); queries.len()],
                });
                if let Some(of_query) = series.points.get_mut(place) {
                    of_query.push(point);
                }
            }
            turns.next().await;
        }
    }

    /// The series that sent something in the window, each with what every query and every formula
    /// has for it, packed.
    async fn entries(&self, memory: &mut StepMemory) -> Result<Vec<Value>, EvaluationError> {
        let mut entries = Vec::with_capacity(self.series.len());
        let mut turns = Turns::start();
        for (fingerprint, series) in &self.series {
            let entry = packed(self.entry_of(fingerprint, series));
            memory.hold_packed(&entry).await?;
            entries.push(entry);
            turns.next().await;
        }
        Ok(entries)
    }

    fn entry_of(&self, fingerprint: &str, series: &SeriesRead<'_>) -> Value {
        let of_queries = self.query_names.iter().zip(&series.points);
        let mut queries: Vec<NamedMetricSeries> = of_queries
            .map(|(alias, points)| NamedMetricSeries {
                alias: (*alias).to_string(),
                points: points.iter().copied().cloned().collect(),
                is_grouped: false,
            })
            .collect();
        for formula in self.parsed_formulas {
            let series = formula_series(formula, self.zero_fill, false, &queries);
            queries.push(series);
        }
        let results: Vec<Value> = queries
            .iter()
            .map(|series| judged_result(series, self.judge_latest_reading))
            .collect();
        let mut entry = series_entry(fingerprint, &labels_as_json(series.labels), results);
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
    }

    /// Series with these labels that have no data for any query or formula, packed.
    async fn without_data(
        &self,
        silent: &[Map<String, Value>],
        memory: &mut StepMemory,
    ) -> Result<Vec<Value>, EvaluationError> {
        let formulas = self.parsed_formulas.iter().map(|(alias, _)| alias.as_str());
        let names = self.query_names.iter().copied().chain(formulas);
        let nothing = names.map(|alias| series_to_metric_result_json(alias, &[]));
        let nothing: Vec<Value> = nothing.collect();
        let mut entries = Vec::with_capacity(silent.len());
        let mut turns = Turns::start();
        for labels in silent {
            let fingerprint = compute_series_fingerprint(labels);
            let entry = packed(series_entry(&fingerprint, labels, nothing.clone()));
            memory.hold_packed(&entry).await?;
            entries.push(entry);
            turns.next().await;
        }
        Ok(entries)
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
        let attributes = self.filter_data.and_then(attributes_of);
        attributes.is_some_and(|attributes| !attributes.is_empty())
    }

    /// The filters on attributes the query itself is saved with. What the monitor watches is said
    /// by the monitor: one on an attribute in `watched` is left out, as it may still name the
    /// resource the monitor watched before.
    fn own_attributes(&self, watched: &Map<String, Value>) -> Map<String, Value> {
        let own = self.filter_data.and_then(attributes_of);
        let mut own = own.cloned().unwrap_or_default();
        own.retain(|attribute, _| {
            let watched = watched.get(attribute);
            watched.is_none_or(|filter| filter.get("_type") == Some(&json!(IS_PRESENT)))
        });
        own
    }

    /// All filters on attributes the query is read with.
    fn attributes_read(&self, watched: &Map<String, Value>) -> Value {
        let mut read = watched.clone();
        read.extend(self.own_attributes(watched));
        Value::Object(read)
    }

    /// The conditions the query itself is saved with, beside those of what the monitor watches.
    fn own_clauses(&self, watched: &Map<String, Value>) -> Result<Vec<String>, NotJudged> {
        let Some(filters) = self.filter_data else {
            return Ok(Vec::new());
        };
        let services = string_list(
            filters
                .get("primaryEntityIds")
                .or_else(|| filters.get("primaryEntityId"))
                .or_else(|| filters.get("telemetryServiceIds")),
        );
        let mut clauses = attribute_clauses(Some(&self.own_attributes(watched)))?;
        if !services.is_empty() {
            clauses.push(of_services(&services));
        }
        Ok(clauses)
    }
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
            metric_name: Some(stored_metric_name(metric_name)),
            filter_data: cfg,
            agg_type,
            legend_unit: None,
            has_transform: false,
        });
    }
    StepQueries { specs, group_by }
}

fn labels_as_json(labels: &SeriesAttributes) -> Map<String, Value> {
    let labels = labels.iter();
    labels
        .map(|(label, value)| (label.clone(), Value::String(value.clone())))
        .collect()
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
        let attributes = spec.filter_data.and_then(attributes_of);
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

/// Works out a formula over the queries and formulas before it. One that cannot be read has no
/// data: the rest of the monitor is judged all the same.
fn formula_series(
    (alias, formula): &(String, String),
    zero_fill: &ZeroFill,
    is_grouped: bool,
    before: &[NamedMetricSeries],
) -> NamedMetricSeries {
    let points = evaluate_metric_formula(formula, before, zero_fill);
    let points = points.unwrap_or_else(|err| {
        tracing::error!(error = %err, alias, "Failed to evaluate a metric monitor's formula.");
        Vec::new()
    });
    NamedMetricSeries {
        alias: alias.clone(),
        points,
        is_grouped,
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
    use crate::packed_series::unpacked;

    #[tokio::test]
    async fn the_data_points_of_a_check_are_told_apart_by_their_series(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut known = KnownSeries::default();
        let mut point = |host: &str, value: f64| {
            let labels = SeriesAttributes::from([("host".to_string(), host.to_string())]);
            let attributes = known.labels(&labels);
            MetricPoint {
                timestamp: "2027-01-01T00:00:00+00:00".to_string(),
                value,
                attributes: attributes.unwrap_or_else(|| known.add(labels)),
            }
        };
        let queries = [
            ("a", vec![point("h1", 10.0), point("h2", 20.0)]),
            ("b", vec![point("h1", 1.0)]),
        ];
        let queries = queries.map(|(alias, points)| NamedMetricSeries {
            alias: alias.to_string(),
            points,
            is_grouped: true,
        });
        // The labels of a series are there once.
        assert!(Arc::ptr_eq(
            &queries[0].points[0].attributes,
            &queries[1].points[0].attributes
        ));

        let formulas = named_formulas(Some(&vec![json!({
            "metricAliasData": { "metricVariable": "f1" },
            "metricFormulaData": { "metricFormula": "$a * 2" },
        })]));
        let mut grouped = GroupedRead {
            series: BTreeMap::new(),
            query_names: vec!["a", "b"],
            parsed_formulas: &formulas,
            zero_fill: &ZeroFill::default(),
            query_arrivals: &[],
            baselines: &StepBaselines::default(),
            judge_latest_reading: true,
        };
        grouped.tell_apart(&queries, &known).await;
        let mut memory = CheckMemory::default().of_check(Uuid::new_v4());
        let silent = [labels_as_json(&SeriesAttributes::from([(
            "host".to_string(),
            "h3".to_string(),
        )]))];
        let mut entries = grouped.entries(&mut memory).await?;
        entries.extend(grouped.without_data(&silent, &mut memory).await?);

        let mut told: Vec<(Value, Vec<Value>)> = entries
            .iter()
            .map(|entry| {
                let entry = unpacked(entry);
                let results = entry["aggregatedResults"].as_array().into_iter().flatten();
                let values = results.map(|result| result["data"][0]["value"].clone());
                (entry["labels"]["host"].clone(), values.collect())
            })
            .collect();
        told.sort_by_key(|(host, _)| host.to_string());
        let nothing = Value::Null;
        assert_eq!(
            told,
            [
                (json!("h1"), vec![json!(10.0), json!(1.0), json!(20.0)]),
                (json!("h2"), vec![json!(20.0), nothing.clone(), json!(40.0)]),
                (json!("h3"), vec![nothing; 3]),
            ]
        );
        Ok(())
    }
}
