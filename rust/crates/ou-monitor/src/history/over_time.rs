//! Over-time series evaluation (`Count`, `Percentage`, `Status Changes`, `Previous Check`,
//! `DNS Record Value` answer change detection) and match-history window evaluation
//! (`CheckWindowCounts.ts`, `PreviousCheckComparison.ts`, `CriteriaFilterMatchHistory.ts`).

use super::{
    apply_no_data_policy, check_window_coverage, compare_numeric_op, compare_over_time_scalar,
    expected_interval_ms, format_value, is_boolean_series, metric_name_for_filter,
    sample_matches_condition, MonitorSeriesReader, MonitorStepSeriesScope, OverTimeOutcome,
    SeriesSample, WindowTextQuery, CRITERIA_FILTER_KEY_ATTRIBUTE,
    CRITERIA_FILTER_MATCH_METRIC_NAME, DEFAULT_PERCENTILE, DNS_ANSWER_TEXT_ATTRIBUTE,
    GAP_IN_CHECKS_FACTOR, PROBE_ID_ATTRIBUTE,
};
use crate::criteria::{check_on, convert_to_number, filter_type};
use crate::criteria_types::extra_check_on;
use crate::infra_scoping::MAX_MONITOR_WINDOW_MINUTES;
use crate::metric_eval::gaps_ms;
use crate::monitor_metrics::names as metric_names;
use crate::schedule::next_execution;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde_json::{Map, Value};
use uuid::Uuid;

/// The lower median of some gaps: what they are most of the time (`getTypicalGapMs`).
fn typical_gap_ms(gaps: &[i64]) -> Option<i64> {
    let mut gaps = gaps.to_vec();
    gaps.sort_unstable();
    gaps.get(gaps.len().saturating_sub(1) / 2).copied()
}

/// Per-check context threaded into over-time evaluation:
/// - `probe_id`: scopes ClickHouse queries and returned samples to the reporting probe
///   (`attributes['probeId'] = ...`) so multi-probe monitors never cross-contaminate
///   `Count`, `Percentage`, `Status Changes`, `Previous Check`, or over-time windows.
/// - `current_dns_answer`: current check's `(fingerprint, canonical_answer)` for
///   `DNS Record Value` `Previous Check` change detection.
#[derive(Debug, Clone, Default)]
pub struct OverTimeEvalContext {
    pub probe_id: Option<Uuid>,
    pub current_dns_answer: Option<(f64, String)>,
}

/// Parameters for [`evaluate_over_time_filter_with_context`].
#[derive(Debug)]
pub struct OverTimeFilterRequest<'a> {
    pub project_id: Uuid,
    pub monitor_id: Uuid,
    pub filter: &'a Map<String, Value>,
    pub monitoring_interval: Option<&'a str>,
    pub step_scope: Option<&'a MonitorStepSeriesScope>,
    pub extra_attributes: &'a [(String, String)],
    pub now: DateTime<Utc>,
    pub eval_ctx: OverTimeEvalContext,
}

/// Evaluates an `evaluateOverTime` criteria filter against ClickHouse series data with full
/// probe scoping and DNS previous-check context.
pub async fn evaluate_over_time_filter_with_context(
    reader: &dyn MonitorSeriesReader,
    req: &OverTimeFilterRequest<'_>,
) -> OverTimeOutcome {
    let OverTimeFilterRequest {
        project_id,
        monitor_id,
        filter,
        monitoring_interval,
        step_scope,
        extra_attributes,
        now,
        eval_ctx,
    } = req;
    let project_id = *project_id;
    let monitor_id = *monitor_id;
    let now = *now;
    let monitoring_interval = *monitoring_interval;
    let step_scope = *step_scope;
    let extra_attributes = *extra_attributes;
    let Some(check_on_str) = filter.get("checkOn").and_then(Value::as_str) else {
        return OverTimeOutcome::NoData(None);
    };
    let Some(opts) = filter
        .get("evaluateOverTimeOptions")
        .and_then(Value::as_object)
    else {
        return OverTimeOutcome::NoData(None);
    };
    let window_minutes = convert_to_number(opts.get("timeValueInMinutes"))
        .map(|n| (n.round() as i64).min(MAX_MONITOR_WINDOW_MINUTES))
        .unwrap_or(0);
    if window_minutes <= 0 {
        return OverTimeOutcome::NoData(None);
    }

    let Some(metric_name) = metric_name_for_filter(filter) else {
        return OverTimeOutcome::NoData(None);
    };

    let filter_type_str = filter
        .get("filterType")
        .and_then(Value::as_str)
        .unwrap_or("");
    let is_bool = is_boolean_series(check_on_str);
    let eval_type = opts
        .get("evaluateOverTimeType")
        .and_then(Value::as_str)
        .unwrap_or("All Values");
    let effective_type = if is_bool
        && matches!(
            eval_type,
            "Average" | "Sum" | "Maximum Value" | "Minimum Value" | "Percentile"
        ) {
        "All Values"
    } else {
        eval_type
    };
    let no_data_policy = opts
        .get("onNoDataPolicy")
        .and_then(Value::as_str)
        .unwrap_or("Ignore");
    let threshold = convert_to_number(filter.get("value"));
    let scale = if check_on_str == check_on::EXPIRES_IN_HOURS {
        24.0
    } else {
        1.0
    };
    let window_start = now - ChronoDuration::minutes(window_minutes);

    // Probe scoping matches Node: `Count`, `Percentage`, `Status Changes`, and `Previous Check`
    // (`CheckWindowCounts.ts`, `PreviousCheckComparison.ts`) are scoped per probe so multi-probe
    // monitors never cross-contaminate counts, flapping transitions, or previous readings;
    // `Average`/`Sum`/`Min`/`Max`/`Percentile`/`All Values`/`Any Value` (`EvaluateOverTime.ts`)
    // aggregate across the monitor/step series without a `probeId` filter.
    let probe_scoped = matches!(
        effective_type,
        "Count" | "Percentage" | "Status Changes" | "Previous Check"
    );
    let mut scoped_attrs: Vec<(String, String)> = extra_attributes.to_vec();
    if probe_scoped {
        if let Some(pid) = eval_ctx.probe_id {
            if !scoped_attrs.iter().any(|(k, _)| k == PROBE_ID_ATTRIBUTE) {
                scoped_attrs.push((PROBE_ID_ATTRIBUTE.to_string(), pid.to_string()));
            }
        }
    }

    let params = SeriesEvalParams {
        project_id,
        monitor_id,
        metric_name: &metric_name,
        window_start,
        now,
        step_scope,
        scoped_attrs: &scoped_attrs,
        monitoring_interval,
        opts,
        effective_type,
        check_on_str,
        filter_type_str,
        threshold,
        is_bool,
        scale,
        no_data_policy,
        window_minutes,
        eval_ctx,
    };

    match effective_type {
        "Average" | "Sum" | "Maximum Value" | "Minimum Value" | "Percentile" => {
            evaluate_over_time_aggregate(reader, &params).await
        }
        "All Values" | "Any Value" => evaluate_over_time_all_or_any(reader, &params).await,
        "Count" | "Percentage" | "Status Changes" => {
            evaluate_over_time_counted(reader, &params).await
        }
        "Previous Check" => {
            if check_on_str == extra_check_on::DNS_RECORD_VALUE {
                let dns_params = SeriesEvalParams {
                    metric_name: metric_names::DNS_ANSWER_FINGERPRINT,
                    ..params
                };
                evaluate_dns_previous_check(reader, &dns_params).await
            } else {
                evaluate_over_time_previous_check(reader, &params).await
            }
        }
        _ => OverTimeOutcome::NoData(None),
    }
}

async fn evaluate_over_time_aggregate(
    reader: &dyn MonitorSeriesReader,
    p: &SeriesEvalParams<'_>,
) -> OverTimeOutcome {
    let pct = (p.effective_type == "Percentile").then(|| {
        convert_to_number(p.opts.get("percentile"))
            .filter(|val| *val > 0.0 && *val < 100.0)
            .unwrap_or(DEFAULT_PERCENTILE)
    });
    let agg = match reader
        .read_window_aggregate(
            p.project_id,
            p.monitor_id,
            p.metric_name,
            p.window_start,
            p.now,
            p.step_scope,
            pct,
            p.scoped_attrs,
        )
        .await
    {
        Ok(a) => a,
        Err(err) => {
            tracing::warn!(
                project_id = %p.project_id,
                monitor_id = %p.monitor_id,
                metric_name = %p.metric_name,
                evaluate_over_time_type = %p.effective_type,
                error = %err,
                "evaluate_over_time aggregate ClickHouse query failed"
            );
            return OverTimeOutcome::Error(err);
        }
    };
    if agg.sample_count == 0 {
        return OverTimeOutcome::NoData(apply_no_data_policy(
            p.no_data_policy,
            p.check_on_str,
            p.filter_type_str,
            p.threshold,
            p.is_bool,
            p.window_minutes,
            "No samples in window.",
        ));
    }
    let raw_val = match p.effective_type {
        "Average" => agg.avg,
        "Sum" => agg.sum,
        "Maximum Value" => agg.max,
        "Minimum Value" => agg.min,
        "Percentile" => agg.percentile_value,
        _ => agg.avg,
    }
    .map(|v| v * p.scale);
    OverTimeOutcome::Data(compare_over_time_scalar(
        p.check_on_str,
        raw_val,
        p.threshold,
        p.filter_type_str,
        p.effective_type,
        p.window_minutes,
    ))
}

async fn evaluate_over_time_all_or_any(
    reader: &dyn MonitorSeriesReader,
    p: &SeriesEvalParams<'_>,
) -> OverTimeOutcome {
    let samples = match reader
        .read_window_samples(
            p.project_id,
            p.monitor_id,
            p.metric_name,
            p.window_start,
            p.now,
            p.step_scope,
            p.scoped_attrs,
        )
        .await
    {
        Ok(s) => s,
        Err(err) => {
            tracing::warn!(
                project_id = %p.project_id,
                monitor_id = %p.monitor_id,
                metric_name = %p.metric_name,
                evaluate_over_time_type = %p.effective_type,
                error = %err,
                "evaluate_over_time sample ClickHouse query failed"
            );
            return OverTimeOutcome::Error(err);
        }
    };
    if samples.is_empty() {
        return OverTimeOutcome::NoData(apply_no_data_policy(
            p.no_data_policy,
            p.check_on_str,
            p.filter_type_str,
            p.threshold,
            p.is_bool,
            p.window_minutes,
            "No samples in window.",
        ));
    }
    if p.effective_type == "All Values" {
        let times: Vec<i64> = samples.iter().map(|s| s.time.timestamp_millis()).collect();
        let iv = expected_interval_ms(p.monitoring_interval, p.now, &times);
        let coverage = check_window_coverage(
            p.window_start.timestamp_millis(),
            p.now.timestamp_millis(),
            &times,
            iv,
        );
        if !coverage.is_covered {
            return OverTimeOutcome::NoData(apply_no_data_policy(
                p.no_data_policy,
                p.check_on_str,
                p.filter_type_str,
                p.threshold,
                p.is_bool,
                p.window_minutes,
                coverage
                    .reason
                    .as_deref()
                    .unwrap_or("Insufficient coverage."),
            ));
        }
        let all_match = samples.iter().all(|s| {
            sample_matches_condition(s.value * p.scale, p.is_bool, p.filter_type_str, p.threshold)
        });
        OverTimeOutcome::Data(all_match.then(|| {
            format!(
                "All {} checks ({} checks) met the condition over the last {} minutes.",
                p.check_on_str,
                samples.len(),
                p.window_minutes
            )
        }))
    } else {
        let any_match = samples.iter().any(|s| {
            sample_matches_condition(s.value * p.scale, p.is_bool, p.filter_type_str, p.threshold)
        });
        OverTimeOutcome::Data(any_match.then(|| {
            format!(
                "At least one {} check met the condition over the last {} minutes.",
                p.check_on_str, p.window_minutes
            )
        }))
    }
}

struct SeriesEvalParams<'a> {
    project_id: Uuid,
    monitor_id: Uuid,
    metric_name: &'a str,
    window_start: DateTime<Utc>,
    now: DateTime<Utc>,
    step_scope: Option<&'a MonitorStepSeriesScope>,
    scoped_attrs: &'a [(String, String)],
    monitoring_interval: Option<&'a str>,
    opts: &'a Map<String, Value>,
    effective_type: &'a str,
    check_on_str: &'a str,
    filter_type_str: &'a str,
    threshold: Option<f64>,
    is_bool: bool,
    scale: f64,
    no_data_policy: &'a str,
    window_minutes: i64,
    eval_ctx: &'a OverTimeEvalContext,
}

fn filter_samples_for_probe(samples: &mut Vec<SeriesSample>, probe_id: Option<Uuid>) {
    let Some(pid) = probe_id else {
        return;
    };
    let want = pid.to_string();
    samples.retain(|s| {
        s.probe_id
            .as_deref()
            .is_some_and(|have| have.eq_ignore_ascii_case(&want))
    });
}

fn scheduled_interval_ms(monitoring_interval: Option<&str>, now: DateTime<Utc>) -> Option<i64> {
    let cron = monitoring_interval.filter(|s| !s.trim().is_empty())?;
    let first = next_execution(cron, now)?;
    let second = next_execution(cron, first)?;
    let diff = (second - first).num_milliseconds();
    (diff > 0).then_some(diff)
}

struct CountedWindowParams<'a> {
    checks: &'a [(i64, bool)],
    window_start_ms: i64,
    window_end_ms: i64,
    window_minutes: i64,
    monitoring_interval: Option<&'a str>,
    now: DateTime<Utc>,
    effective_type: &'a str,
    count_ft: &'a str,
    count_threshold: f64,
    check_on_str: &'a str,
    no_data_policy: &'a str,
}

/// Evaluates `Count`, `Percentage`, or `Status Changes` over sorted `(timestamp_ms, matched)`
/// checks with `WindowCoverage` enforcement (`CheckWindowCounts.ts:603-690`).
fn evaluate_counted_checks(p: &CountedWindowParams<'_>) -> Option<String> {
    if p.checks.is_empty() {
        return None;
    }
    let times: Vec<i64> = p.checks.iter().map(|&(t, _)| t).collect();
    let first_ts = times[0];
    let last_ts = times[times.len() - 1];

    let interval_ms = scheduled_interval_ms(p.monitoring_interval, p.now)
        .or_else(|| typical_gap_ms(&gaps_ms(&times)));

    // Coverage rule matching `CheckWindowCounts.ts:603-615` (`WindowCoverage.TOLERANCE_FACTOR = 1.5`).
    let is_covered = match interval_ms {
        Some(iv) => {
            let allowed_gap_ms = ((iv.max(1_000) as f64) * 1.5).round() as i64;
            (first_ts - p.window_start_ms) <= allowed_gap_ms
                && (p.window_end_ms - last_ts) <= allowed_gap_ms
        }
        None => first_ts <= p.window_start_ms,
    };

    let matching = p.checks.iter().filter(|&&(_, m)| m).count();
    let transitions = p.checks.windows(2).filter(|w| w[0].1 != w[1].1).count() as u64;
    let measured: f64 = match p.effective_type {
        "Count" => matching as f64,
        "Percentage" => (matching as f64 / p.checks.len() as f64) * 100.0,
        _ => transitions as f64,
    };

    let format_match = |val: f64| {
        format!(
            "{} of {} over the last {} minutes was {} (threshold: {}).",
            p.effective_type,
            p.check_on_str,
            p.window_minutes,
            format_value(val),
            format_value(p.count_threshold)
        )
    };

    if is_covered {
        return compare_numeric_op(measured, p.count_threshold, p.count_ft)
            .then(|| format_match(measured));
    }

    // Not covered yet: monotonic `Count` / `Status Changes` already past `>` / `>=` cannot drop.
    let only_grows = matches!(p.effective_type, "Count" | "Status Changes");
    let is_past_already = only_grows
        && matches!(
            p.count_ft,
            filter_type::GREATER_THAN | filter_type::GREATER_THAN_OR_EQUAL_TO
        )
        && compare_numeric_op(measured, p.count_threshold, p.count_ft);
    if is_past_already {
        return Some(format_match(measured));
    }

    match p.no_data_policy {
        "Trigger" => Some(format!(
            "{} does not yet cover the last {} minutes, and its If No Data setting is Trigger.",
            p.check_on_str, p.window_minutes
        )),
        "Treat As Zero" => {
            let expected_checks = interval_ms
                .filter(|&iv| iv > 0)
                .map(|iv| {
                    p.checks
                        .len()
                        .max(((p.window_end_ms - p.window_start_ms) / iv) as usize)
                })
                .unwrap_or(p.checks.len());
            let padded_measured = match p.effective_type {
                "Percentage" => (matching as f64 / expected_checks.max(1) as f64) * 100.0,
                _ => measured,
            };
            compare_numeric_op(padded_measured, p.count_threshold, p.count_ft)
                .then(|| format_match(padded_measured))
        }
        _ => None,
    }
}

async fn evaluate_over_time_counted(
    reader: &dyn MonitorSeriesReader,
    p: &SeriesEvalParams<'_>,
) -> OverTimeOutcome {
    let mut samples = match reader
        .read_window_samples(
            p.project_id,
            p.monitor_id,
            p.metric_name,
            p.window_start,
            p.now,
            p.step_scope,
            p.scoped_attrs,
        )
        .await
    {
        Ok(s) => s,
        Err(err) => {
            tracing::warn!(
                project_id = %p.project_id,
                monitor_id = %p.monitor_id,
                metric_name = %p.metric_name,
                evaluate_over_time_type = %p.effective_type,
                error = %err,
                "evaluate_over_time counted ClickHouse query failed"
            );
            return OverTimeOutcome::Error(err);
        }
    };
    filter_samples_for_probe(&mut samples, p.eval_ctx.probe_id);
    if samples.is_empty() {
        return OverTimeOutcome::NoData(apply_no_data_policy(
            p.no_data_policy,
            p.check_on_str,
            p.filter_type_str,
            p.threshold,
            p.is_bool,
            p.window_minutes,
            "No samples in window.",
        ));
    }

    samples.sort_by_key(|s| s.time);
    let checks: Vec<(i64, bool)> = samples
        .iter()
        .map(|s| {
            (
                s.time.timestamp_millis(),
                sample_matches_condition(
                    s.value * p.scale,
                    p.is_bool,
                    p.filter_type_str,
                    p.threshold,
                ),
            )
        })
        .collect();
    let count_ft = p
        .opts
        .get("countFilterType")
        .and_then(Value::as_str)
        .unwrap_or(filter_type::GREATER_THAN);
    let count_threshold = convert_to_number(p.opts.get("countValue")).unwrap_or(0.0);

    OverTimeOutcome::Data(evaluate_counted_checks(&CountedWindowParams {
        checks: &checks,
        window_start_ms: p.window_start.timestamp_millis(),
        window_end_ms: p.now.timestamp_millis(),
        window_minutes: p.window_minutes,
        monitoring_interval: p.monitoring_interval,
        now: p.now,
        effective_type: p.effective_type,
        count_ft,
        count_threshold,
        check_on_str: p.check_on_str,
        no_data_policy: p.no_data_policy,
    }))
}

/// Evaluates `DNS Record Value` with `evaluateOverTimeType == "Previous Check"`
/// (`PreviousCheckComparison.judgeAnswer`). Compares the current check's canonical DNS
/// answer against the prior check's `dnsAnswer` / fingerprint (scoped by `probeId`),
/// returning `None` when the current check received no DNS answer.
async fn evaluate_dns_previous_check(
    reader: &dyn MonitorSeriesReader,
    p: &SeriesEvalParams<'_>,
) -> OverTimeOutcome {
    let asks_for_change = match p.filter_type_str {
        filter_type::NOT_EQUAL_TO | "Changed" => true,
        filter_type::EQUAL_TO | "Not Changed" => false,
        _ => return OverTimeOutcome::Data(None),
    };
    let Some((curr_fp, curr_text)) = p.eval_ctx.current_dns_answer.as_ref() else {
        // A DNS check that received no answer is not compared with the previous check.
        return OverTimeOutcome::Data(None);
    };

    let rows = match reader
        .read_window_samples_with_text(&WindowTextQuery {
            project_id: p.project_id,
            monitor_id: p.monitor_id,
            metric_name: p.metric_name,
            window_start: p.window_start,
            window_end: p.now,
            step_scope: p.step_scope,
            extra_attributes: p.scoped_attrs,
            text_attribute: DNS_ANSWER_TEXT_ATTRIBUTE,
        })
        .await
    {
        Ok(r) => r,
        Err(err) => {
            tracing::warn!(
                project_id = %p.project_id,
                monitor_id = %p.monitor_id,
                metric_name = %p.metric_name,
                error = %err,
                "evaluate_dns_previous_check ClickHouse query failed"
            );
            return OverTimeOutcome::Error(err);
        }
    };

    let probe_str = p.eval_ctx.probe_id.map(|id| id.to_string());
    let prev = rows
        .into_iter()
        .filter(|(s, _)| {
            if s.time >= p.now {
                return false;
            }
            match (&probe_str, &s.probe_id) {
                (Some(want), Some(have)) => want.eq_ignore_ascii_case(have),
                (Some(_), None) => false,
                (None, _) => true,
            }
        })
        .max_by_key(|(s, _)| s.time);

    let Some((prev_sample, prev_text)) = prev else {
        return match p.no_data_policy {
            "Trigger" => OverTimeOutcome::Data(Some(format!(
                "The DNS answer has no previous check in the last {} minutes, and its If No Data setting is Trigger. This check's answer: {curr_text}.",
                p.window_minutes
            ))),
            "Treat As Zero" => OverTimeOutcome::Data(asks_for_change.then(|| {
                format!(
                    "The DNS answer has no previous check in the last {} minutes, which its If No Data setting (Treat As Zero) reads as a different answer. This check's answer: {curr_text}.",
                    p.window_minutes
                )
            })),
            _ => OverTimeOutcome::Data(None),
        };
    };

    let has_changed = match prev_text.as_deref().filter(|t| !t.is_empty()) {
        Some(pt) => pt != curr_text.as_str(),
        None => (prev_sample.value - *curr_fp).abs() > 0.5,
    };
    if has_changed != asks_for_change {
        return OverTimeOutcome::Data(None);
    }
    let msg = if has_changed {
        format!(
            "The DNS answer is different from the previous check: it was {}, and is now {curr_text}.",
            prev_text.as_deref().filter(|t| !t.is_empty()).unwrap_or("another answer")
        )
    } else {
        format!("The DNS answer is the same as on the previous check: {curr_text}.")
    };
    OverTimeOutcome::Data(Some(msg))
}

async fn evaluate_over_time_previous_check(
    reader: &dyn MonitorSeriesReader,
    p: &SeriesEvalParams<'_>,
) -> OverTimeOutcome {
    let mut samples = match reader
        .read_window_samples(
            p.project_id,
            p.monitor_id,
            p.metric_name,
            p.window_start,
            p.now,
            p.step_scope,
            p.scoped_attrs,
        )
        .await
    {
        Ok(s) => s,
        Err(err) => {
            tracing::warn!(
                project_id = %p.project_id,
                monitor_id = %p.monitor_id,
                metric_name = %p.metric_name,
                evaluate_over_time_type = "Previous Check",
                error = %err,
                "evaluate_over_time previous-check ClickHouse query failed"
            );
            return OverTimeOutcome::Error(err);
        }
    };
    filter_samples_for_probe(&mut samples, p.eval_ctx.probe_id);
    samples.sort_by_key(|s| s.time);

    let has_node_change = p.opts.contains_key("changeType") || p.opts.contains_key("changeValue");
    let is_percentage = if has_node_change {
        p.opts
            .get("changeType")
            .and_then(Value::as_str)
            .is_some_and(|s| s.eq_ignore_ascii_case("Percentage"))
    } else {
        p.opts.get("compareAsPercent") == Some(&Value::Bool(true))
    };
    let change_value = if has_node_change {
        convert_to_number(p.opts.get("changeValue"))
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(0.0)
    } else {
        p.threshold.unwrap_or(0.0).abs()
    };

    let (prev, curr) = if samples.len() >= 2 {
        (
            samples[samples.len() - 2].value * p.scale,
            samples[samples.len() - 1].value * p.scale,
        )
    } else if samples.len() == 1 && p.no_data_policy == "Treat As Zero" {
        (0.0, samples[0].value * p.scale)
    } else {
        return OverTimeOutcome::NoData(apply_no_data_policy(
            p.no_data_policy,
            p.check_on_str,
            p.filter_type_str,
            p.threshold,
            p.is_bool,
            p.window_minutes,
            "Fewer than two checks in window.",
        ));
    };

    if p.is_bool {
        let cur_m = sample_matches_condition(curr, true, p.filter_type_str, None);
        let prev_m = sample_matches_condition(prev, true, p.filter_type_str, None);
        return OverTimeOutcome::Data((cur_m && !prev_m).then(|| {
            format!(
                "{} changed to {} compared to the previous check.",
                p.check_on_str, p.filter_type_str
            )
        }));
    }

    if !has_node_change && p.threshold.is_some() {
        let delta = curr - prev;
        let cmp_val = if is_percentage && prev != 0.0 {
            (delta / prev.abs()) * 100.0
        } else {
            delta
        };
        let Some(th) = p.threshold else {
            return OverTimeOutcome::Data(None);
        };
        return OverTimeOutcome::Data(compare_numeric_op(cmp_val, th, p.filter_type_str).then(
            || {
                format!(
                    "{} changed by {} compared to the previous check (threshold: {}).",
                    p.check_on_str,
                    format_value(cmp_val),
                    format_value(th)
                )
            },
        ));
    }

    let matched = match p.filter_type_str {
        filter_type::EQUAL_TO => (curr - prev).abs() < 1e-9,
        filter_type::NOT_EQUAL_TO => (curr - prev).abs() >= 1e-9,
        filter_type::GREATER_THAN
        | filter_type::GREATER_THAN_OR_EQUAL_TO
        | filter_type::LESS_THAN
        | filter_type::LESS_THAN_OR_EQUAL_TO => {
            let amount = if is_percentage {
                prev.abs() * change_value / 100.0
            } else {
                change_value
            };
            let is_above = matches!(
                p.filter_type_str,
                filter_type::GREATER_THAN | filter_type::GREATER_THAN_OR_EQUAL_TO
            );
            let eff_threshold = ((if is_above {
                prev + amount
            } else {
                prev - amount
            }) * 1e10)
                .round()
                / 1e10;
            let eff_ft = if is_percentage && change_value > 0.0 && prev == 0.0 {
                match p.filter_type_str {
                    filter_type::GREATER_THAN_OR_EQUAL_TO => filter_type::GREATER_THAN,
                    filter_type::LESS_THAN_OR_EQUAL_TO => filter_type::LESS_THAN,
                    other => other,
                }
            } else {
                p.filter_type_str
            };
            compare_numeric_op(curr, eff_threshold, eff_ft)
        }
        _ => false,
    };
    OverTimeOutcome::Data(matched.then(|| {
        let unit = if is_percentage { "%" } else { "" };
        format!(
            "{} is {} vs previous check {} ({} by {}{unit}).",
            p.check_on_str,
            format_value(curr),
            format_value(prev),
            p.filter_type_str,
            format_value(change_value)
        )
    }))
}

/// Parameters for [`judge_match_history_window_inner`].
pub(super) struct MatchHistoryRequest<'a> {
    pub(super) project_id: Uuid,
    pub(super) monitor_id: Uuid,
    pub(super) probe_id: Option<Uuid>,
    pub(super) filter_key: &'a str,
    pub(super) filter: &'a Map<String, Value>,
    pub(super) current_matched: bool,
    pub(super) monitoring_interval: Option<&'a str>,
    pub(super) now: DateTime<Utc>,
}

/// Evaluates a match-history filter (`All Values`, `Any Value`, `Count`, `Percentage`,
/// `Status Changes`, `Previous Check`) using this check's instantaneous `current_matched`
/// plus prior rows read from `MonitorSeriesReader` (`CriteriaFilterMatchHistory.judgeWindow`,
/// `CheckWindowCounts.ts`, `PreviousCheckComparison.ts`).
pub(super) async fn judge_match_history_window_inner(
    reader: &dyn MonitorSeriesReader,
    req: &MatchHistoryRequest<'_>,
) -> Option<String> {
    let MatchHistoryRequest {
        project_id,
        monitor_id,
        probe_id,
        filter_key,
        filter,
        current_matched,
        monitoring_interval,
        now,
    } = *req;
    let check_on_str = filter
        .get("checkOn")
        .and_then(Value::as_str)
        .unwrap_or("Filter");
    let opts = filter.get("evaluateOverTimeOptions")?.as_object()?;
    let window_minutes = convert_to_number(opts.get("timeValueInMinutes"))
        .map(|n| (n.round() as i64).min(MAX_MONITOR_WINDOW_MINUTES))
        .unwrap_or(0);
    if window_minutes <= 0 {
        return current_matched.then(|| {
            format!("{check_on_str} matched on this check, and has no window to look back over.")
        });
    }
    let window_name = if window_minutes == 1 {
        "minute".to_string()
    } else {
        format!("{window_minutes} minutes")
    };
    let eot_type = opts
        .get("evaluateOverTimeType")
        .and_then(Value::as_str)
        .unwrap_or("All Values");
    let no_data_policy = opts
        .get("onNoDataPolicy")
        .and_then(Value::as_str)
        .unwrap_or("Ignore");

    // Fast short-circuits for `Any Value` and `All Values` (`CriteriaFilterMatchHistory.judgeWindow`):
    if eot_type == "Any Value" && current_matched {
        return Some(format!(
            "{check_on_str} matched on this check (Any Value over the last {window_name})."
        ));
    }
    if eot_type == "All Values" && !current_matched {
        return None;
    }

    let window_ms = window_minutes * 60_000;
    let now_ms = now.timestamp_millis();
    let window_start_ms = now_ms - window_ms;
    let interval_ms = expected_interval_ms(monitoring_interval, now, &[]);
    let read_from = if matches!(eot_type, "All Values" | "Any Value") {
        let look_back_ms = ((interval_ms as f64) * GAP_IN_CHECKS_FACTOR * 2.0).round() as i64;
        DateTime::from_timestamp_millis(window_start_ms - look_back_ms)
            .unwrap_or(now - ChronoDuration::minutes(window_minutes * 2))
    } else {
        DateTime::from_timestamp_millis(window_start_ms)
            .unwrap_or(now - ChronoDuration::minutes(window_minutes))
    };

    let mut extra = vec![(
        CRITERIA_FILTER_KEY_ATTRIBUTE.to_string(),
        filter_key.to_string(),
    )];
    if let Some(pid) = probe_id {
        extra.push((PROBE_ID_ATTRIBUTE.to_string(), pid.to_string()));
    }
    let history = match reader
        .read_window_samples(
            project_id,
            monitor_id,
            CRITERIA_FILTER_MATCH_METRIC_NAME,
            read_from,
            now,
            None,
            &extra,
        )
        .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(
                project_id = %project_id,
                monitor_id = %monitor_id,
                filter_key = %filter_key,
                error = %err,
                "match history ClickHouse query failed"
            );
            return None;
        }
    };

    // Scope to the reporting probe when probe_id is given.
    let probe_str = probe_id.map(|p| p.to_string());
    let mut prior_checks: Vec<(i64, bool)> = history
        .into_iter()
        .filter(|s| match (&probe_str, &s.probe_id) {
            (Some(want), Some(have)) => want.eq_ignore_ascii_case(have),
            (Some(_), None) => false,
            (None, _) => true,
        })
        .map(|s| (s.time.timestamp_millis(), s.value >= 0.5))
        .collect();
    prior_checks.sort_by_key(|&(ts, _)| ts);

    match eot_type {
        "Any Value" => {
            let matched_in_window = prior_checks
                .iter()
                .any(|&(ts, m)| ts >= window_start_ms && m);
            matched_in_window.then(|| {
                format!("{check_on_str} matched within the last {window_name} (Any Value).")
            })
        }
        "Count" | "Percentage" | "Status Changes" => {
            let mut checks: Vec<(i64, bool)> = prior_checks
                .into_iter()
                .filter(|&(ts, _)| ts >= window_start_ms && ts < now_ms)
                .collect();
            checks.push((now_ms, current_matched));
            checks.sort_by_key(|&(ts, _)| ts);
            let count_ft = opts
                .get("countFilterType")
                .and_then(Value::as_str)
                .unwrap_or(filter_type::GREATER_THAN);
            let count_threshold = convert_to_number(opts.get("countValue")).unwrap_or(0.0);
            evaluate_counted_checks(&CountedWindowParams {
                checks: &checks,
                window_start_ms,
                window_end_ms: now_ms,
                window_minutes,
                monitoring_interval,
                now,
                effective_type: eot_type,
                count_ft,
                count_threshold,
                check_on_str,
                no_data_policy,
            })
        }
        "Previous Check" => {
            let prev = prior_checks
                .into_iter()
                .filter(|&(ts, _)| ts >= window_start_ms && ts < now_ms)
                .max_by_key(|&(ts, _)| ts);
            match prev {
                None => match no_data_policy {
                    "Trigger" => Some(format!(
                        "{check_on_str} has no previous check in the last {window_name}, and its If No Data setting is Trigger."
                    )),
                    "Treat As Zero" => current_matched.then(|| {
                        format!(
                            "{check_on_str} matched on this check, and has no previous check in the last {window_name} (Treat As Zero)."
                        )
                    }),
                    _ => None,
                },
                Some((_, was_matched)) => (current_matched && !was_matched).then(|| {
                    format!(
                        "{check_on_str} matched on this check, and did not on the previous check: it started matching."
                    )
                }),
            }
        }
        _ => {
            // All Values: walk backwards from newest check while matched and without gaps > 2.5 * interval.
            let mut checks = prior_checks;
            checks.push((now_ms, current_matched));
            checks.sort_by_key(|&(ts, _)| ts);
            let allowed_gap_ms = ((interval_ms as f64) * GAP_IN_CHECKS_FACTOR).round() as i64;
            let mut run_start = now_ms;
            let mut run_count = 0usize;
            let mut prev_ts = now_ms;
            for &(ts, matched) in checks.iter().rev() {
                if prev_ts - ts > allowed_gap_ms {
                    break;
                }
                if !matched {
                    break;
                }
                run_start = ts;
                run_count += 1;
                prev_ts = ts;
            }
            if run_count >= 2 && run_start <= window_start_ms + allowed_gap_ms {
                Some(format!(
                    "{check_on_str} matched on all {run_count} checks over the last {window_name}."
                ))
            } else {
                None
            }
        }
    }
}
