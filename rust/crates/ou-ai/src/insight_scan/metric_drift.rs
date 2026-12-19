//! AI Insights' metric drift (Node's `MetricDriftDetector`): a metric's mean over the last
//! seven days drifted far from its mean over the seven days before, by metric and the entity it
//! was sent for. Both weeks come from the hourly rollup the metric table keeps
//! (`MetricBaselineHourly`), which the anomaly monitors read too, so the look adds no write; the
//! join of the two weeks and the decision are pure. It looks once a day, from 05:00 UTC.
//!
//! A drift is always Low and never routed to a fix: without what the metric means, its
//! direction is neither good nor bad (a 60% drop in latency is a win, in throughput an
//! outage). A look-here, nothing more. Deterministic: no LLM.

use std::collections::HashMap;

use async_trait::async_trait;
use ou_db_ch::{ChParamType, QueryGuardrailTier, QuerySettings, Statement, TimeoutOverflowMode};
use serde_json::{json, Map, Value};

use super::looks::LookSchedule;
use super::{
    to_fixed, DetectorContext, InsightCandidate, InsightDetector, METRIC_DRIFT, SEVERITY_LOW,
};

/// The samples each week needs in a cell before the two means compare
/// (`METRIC_DRIFT_MIN_SAMPLES_PER_WINDOW`).
pub const METRIC_DRIFT_MIN_SAMPLES_PER_WINDOW: f64 = 100.0;

/// The relative change of the mean that counts as drift (`METRIC_DRIFT_MIN_RELATIVE_CHANGE`).
pub const METRIC_DRIFT_MIN_RELATIVE_CHANGE: f64 = 0.5;

/// The findings of a look, the biggest movers first (`METRIC_DRIFT_MAX_INSIGHTS`).
pub const METRIC_DRIFT_MAX_INSIGHTS: usize = 5;

/// The rows read of each week, by sample count (`DRIFT_MAX_ROWS_PER_WINDOW`).
pub const METRIC_DRIFT_ROWS_PER_WINDOW: usize = 500;

/// The hour (UTC) of its one look a day (`METRIC_DRIFT_SCAN_HOUR_IN_UTC`): an hour before
/// DataDrift's.
pub const METRIC_DRIFT_SCAN_HOUR_IN_UTC: i64 = 5;

/// Once a day, from 05:00 UTC (`METRIC_DRIFT_LOOK`).
pub const METRIC_DRIFT_LOOK: LookSchedule = LookSchedule {
    every_minutes: 24 * 60,
    offset_minutes: METRIC_DRIFT_SCAN_HOUR_IN_UTC * 60,
};

/// How long each week's read may run (`INTERACTIVE_READ_TIME_LIMIT`).
const READ_TIME_LIMIT_SECONDS: u32 = 45;

/// Which week a row is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriftWeek {
    /// The last seven days, today included.
    Recent,
    /// The seven days before them.
    Prior,
}

/// One metric's mean and samples over one week, for one entity (`MetricDriftWindowRow`).
#[derive(Debug, Clone, PartialEq)]
pub struct MetricDriftWindowRow {
    pub name: String,
    pub primary_entity_id: String,
    pub mean: f64,
    pub sample_count: f64,
    pub week: DriftWeek,
}

/// A metric that drifted (`MetricDriftFinding`).
#[derive(Debug, Clone, PartialEq)]
pub struct MetricDriftFinding {
    pub metric_name: String,
    pub primary_entity_id: String,
    pub recent_mean: f64,
    pub prior_mean: f64,
    /// Signed: (recent - prior) / |prior|. Positive: the mean went up.
    pub relative_change: f64,
    pub recent_sample_count: f64,
    pub prior_sample_count: f64,
}

/// `evaluateDrift`: each cell's two weeks paired, with enough samples in both, kept when the
/// mean moved far enough - the biggest movers first, five at most. A cell whose prior mean is
/// zero is passed by: a change from nothing has no size.
pub fn evaluate_metric_drift(
    rows: &[MetricDriftWindowRow],
    sensitivity_multiplier: f64,
) -> Vec<MetricDriftFinding> {
    let sensitivity = if sensitivity_multiplier.is_finite() && sensitivity_multiplier > 1.0 {
        sensitivity_multiplier
    } else {
        1.0
    };
    let min_relative_change = METRIC_DRIFT_MIN_RELATIVE_CHANGE * sensitivity;
    // The cells in the order their recent week was read, as a JavaScript Map keeps them.
    let mut recent: Vec<&MetricDriftWindowRow> = Vec::new();
    let mut recent_at: HashMap<(&str, &str), usize> = HashMap::new();
    let mut prior: HashMap<(&str, &str), &MetricDriftWindowRow> = HashMap::new();
    for row in rows {
        let cell = (row.name.as_str(), row.primary_entity_id.as_str());
        match row.week {
            DriftWeek::Recent => match recent_at.get(&cell) {
                Some(index) => recent[*index] = row,
                None => {
                    recent_at.insert(cell, recent.len());
                    recent.push(row);
                }
            },
            DriftWeek::Prior => {
                prior.insert(cell, row);
            }
        }
    }
    let mut findings: Vec<MetricDriftFinding> = Vec::new();
    for row in recent {
        let Some(before) = prior.get(&(row.name.as_str(), row.primary_entity_id.as_str())) else {
            continue;
        };
        if row.sample_count < METRIC_DRIFT_MIN_SAMPLES_PER_WINDOW
            || before.sample_count < METRIC_DRIFT_MIN_SAMPLES_PER_WINDOW
            || before.mean == 0.0
        {
            continue;
        }
        let relative_change = (row.mean - before.mean) / before.mean.abs();
        // A change that is no number is no drift.
        if relative_change.abs() < min_relative_change || relative_change.is_nan() {
            continue;
        }
        findings.push(MetricDriftFinding {
            metric_name: row.name.clone(),
            primary_entity_id: row.primary_entity_id.clone(),
            recent_mean: row.mean,
            prior_mean: before.mean,
            relative_change,
            recent_sample_count: row.sample_count,
            prior_sample_count: before.sample_count,
        });
    }
    findings.sort_by(|a, b| {
        b.relative_change
            .abs()
            .total_cmp(&a.relative_change.abs())
            .then_with(|| {
                (a.metric_name.as_str(), a.primary_entity_id.as_str())
                    .cmp(&(b.metric_name.as_str(), b.primary_entity_id.as_str()))
            })
    });
    findings.truncate(METRIC_DRIFT_MAX_INSIGHTS);
    findings
}

/// `formatChangePercent`: "+62%", "-71%".
pub fn format_change_percent(relative_change: f64) -> String {
    let percent = (relative_change * 100.0 + 0.5).floor();
    let shown = ou_telemetry::inventory::js::js_number_to_string(percent + 0.0);
    if percent >= 0.0 {
        format!("+{shown}%")
    } else {
        format!("{shown}%")
    }
}

/// `buildFingerprint`: one finding per metric and entity.
pub fn metric_drift_fingerprint(metric_name: &str, primary_entity_id: &str) -> String {
    format!("metric-drift:{metric_name}:{primary_entity_id}")
}

fn number(value: f64) -> Value {
    ou_telemetry::inventory::js::js_number_value(value)
}

fn count(value: f64) -> String {
    ou_telemetry::inventory::js::js_number_to_string(value)
}

/// The insight a drift becomes.
pub fn metric_drift_candidate(finding: &MetricDriftFinding) -> InsightCandidate {
    let change = format_change_percent(finding.relative_change);
    let mut lines = vec![
        "**Metric drift detected (week-over-week)**".to_string(),
        String::new(),
        format!("- Metric: `{}`", finding.metric_name),
    ];
    if !finding.primary_entity_id.is_empty() {
        lines.push(format!("- Entity: `{}`", finding.primary_entity_id));
    }
    lines.push(format!(
        "- Recent 7-day mean: {} ({} samples)",
        to_fixed(finding.recent_mean, 4),
        count(finding.recent_sample_count)
    ));
    lines.push(format!(
        "- Prior 7-day mean: {} ({} samples)",
        to_fixed(finding.prior_mean, 4),
        count(finding.prior_sample_count)
    ));
    lines.push(format!("- Relative change: {change}"));
    lines.push(String::new());
    lines.push(
        "Direction and goodness are metric-specific — this is a heads-up, not an alarm."
            .to_string(),
    );
    let mut drift = Map::new();
    drift.insert("metricName".to_string(), json!(finding.metric_name));
    if !finding.primary_entity_id.is_empty() {
        drift.insert(
            "primaryEntityId".to_string(),
            json!(finding.primary_entity_id),
        );
    }
    drift.insert("recentWeekMean".to_string(), number(finding.recent_mean));
    drift.insert("priorWeekMean".to_string(), number(finding.prior_mean));
    drift.insert(
        "relativeChangePercent".to_string(),
        number(finding.relative_change * 100.0),
    );
    drift.insert(
        "recentSampleCount".to_string(),
        number(finding.recent_sample_count),
    );
    drift.insert(
        "priorSampleCount".to_string(),
        number(finding.prior_sample_count),
    );
    InsightCandidate {
        insight_type: METRIC_DRIFT,
        fingerprint: metric_drift_fingerprint(&finding.metric_name, &finding.primary_entity_id),
        title: format!(
            "Metric drift: {} {change} week-over-week",
            finding.metric_name
        ),
        detail_markdown: lines.join("\n"),
        // Always Low: without what the metric means, a drift is neither good nor bad.
        severity: SEVERITY_LOW,
        evidence: json!({ "metricDrift": Value::Object(drift) }),
        service_name: None,
        telemetry_service_id: None,
        telemetry_exception_id: None,
        trace_id: None,
        metric_name: Some(finding.metric_name.clone()),
    }
}

/// `getWeekOverWeekDrift`'s rows, as the decision reads them.
pub fn to_drift_rows(rows: &[Value], week: DriftWeek) -> Vec<MetricDriftWindowRow> {
    let text = |row: &Value, key: &str| match row.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    };
    let figure = |row: &Value, key: &str| match row.get(key) {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    };
    rows.iter()
        .map(|row| MetricDriftWindowRow {
            name: text(row, "name"),
            primary_entity_id: text(row, "primaryEntityId"),
            mean: figure(row, "mean"),
            sample_count: figure(row, "sampleCount"),
            week,
        })
        .collect()
}

/// Node's `MetricDriftDetector`. Reads the project's hourly rollup in ClickHouse.
#[derive(Debug, Clone, Copy, Default)]
pub struct MetricDriftDetector;

#[async_trait]
impl InsightDetector for MetricDriftDetector {
    fn insight_type(&self) -> &'static str {
        METRIC_DRIFT
    }

    async fn detect(&self, ctx: &DetectorContext<'_>) -> Result<Vec<InsightCandidate>, String> {
        let Some(clickhouse) = ctx.clickhouse else {
            return Ok(Vec::new());
        };
        let settings = QuerySettings {
            max_execution_time_secs: Some(READ_TIME_LIMIT_SECONDS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            tier: Some(QueryGuardrailTier::Interactive),
            bound_scan_memory: true,
            ..QuerySettings::default()
        };
        let mut rows = Vec::new();
        for (week, days) in [
            (DriftWeek::Recent, "day >= today() - INTERVAL 7 DAY"),
            (
                DriftWeek::Prior,
                "day BETWEEN today() - INTERVAL 14 DAY AND today() - INTERVAL 8 DAY",
            ),
        ] {
            let mut statement = Statement::new();
            statement
                .push_sql("SELECT name, primaryEntityId, avgMerge(meanState) AS mean, countMerge(sampleCountState) AS sampleCount FROM MetricBaselineHourly WHERE projectId = ")
                .push_param(ChParamType::String, ctx.project_id.to_string())
                .push_sql(" AND ")
                .push_sql(days)
                .push_sql(" GROUP BY name, primaryEntityId ORDER BY sampleCount DESC LIMIT ")
                .push_param(ChParamType::UInt64, METRIC_DRIFT_ROWS_PER_WINDOW.to_string());
            let read = clickhouse
                .query_statement_json_values(&statement, &settings)
                .await
                .map_err(|error| error.to_string())?;
            rows.extend(to_drift_rows(&read, week));
        }
        Ok(evaluate_metric_drift(&rows, ctx.sensitivity_multiplier)
            .iter()
            .map(metric_drift_candidate)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(
        name: &str,
        entity: &str,
        mean: f64,
        samples: f64,
        week: DriftWeek,
    ) -> MetricDriftWindowRow {
        MetricDriftWindowRow {
            name: name.to_string(),
            primary_entity_id: entity.to_string(),
            mean,
            sample_count: samples,
            week,
        }
    }

    #[test]
    fn a_mean_that_moved_half_its_size_or_more_is_drift() {
        let rows = [
            row("latency", "svc", 162.0, 500.0, DriftWeek::Recent),
            row("latency", "svc", 100.0, 500.0, DriftWeek::Prior),
            // Moved less than half.
            row("throughput", "svc", 140.0, 500.0, DriftWeek::Recent),
            row("throughput", "svc", 100.0, 500.0, DriftWeek::Prior),
            // Too few samples in a week.
            row("queue", "svc", 900.0, 99.0, DriftWeek::Recent),
            row("queue", "svc", 100.0, 500.0, DriftWeek::Prior),
            // From nothing: no size.
            row("errors", "svc", 50.0, 500.0, DriftWeek::Recent),
            row("errors", "svc", 0.0, 500.0, DriftWeek::Prior),
            // Down, on a negative mean.
            row("balance", "", -29.0, 300.0, DriftWeek::Recent),
            row("balance", "", -100.0, 300.0, DriftWeek::Prior),
            // A recent week alone.
            row("new", "svc", 10.0, 500.0, DriftWeek::Recent),
        ];
        let found = evaluate_metric_drift(&rows, 1.0);
        let named: Vec<(&str, String)> = found
            .iter()
            .map(|finding| {
                (
                    finding.metric_name.as_str(),
                    format_change_percent(finding.relative_change),
                )
            })
            .collect();
        assert_eq!(
            named,
            [
                ("balance", "+71%".to_string()),
                ("latency", "+62%".to_string())
            ]
        );
        // A tuned-down detector needs a bigger move.
        assert_eq!(evaluate_metric_drift(&rows, 1.5).len(), 0);
        assert_eq!(evaluate_metric_drift(&rows, f64::NAN).len(), 2);
    }

    #[test]
    fn five_at_most_the_biggest_movers_first() {
        let mut rows = Vec::new();
        for index in 0..8 {
            let name = format!("metric.{index}");
            rows.push(row(
                &name,
                "svc",
                200.0 + f64::from(index) * 10.0,
                500.0,
                DriftWeek::Recent,
            ));
            rows.push(row(&name, "svc", 100.0, 500.0, DriftWeek::Prior));
        }
        let found = evaluate_metric_drift(&rows, 1.0);
        let names: Vec<&str> = found
            .iter()
            .map(|finding| finding.metric_name.as_str())
            .collect();
        assert_eq!(
            names,
            ["metric.7", "metric.6", "metric.5", "metric.4", "metric.3"]
        );
    }

    #[test]
    fn a_drift_is_a_low_insight_of_its_metric() {
        let candidate = metric_drift_candidate(&MetricDriftFinding {
            metric_name: "http.server.duration".to_string(),
            primary_entity_id: "svc-1".to_string(),
            recent_mean: 162.5,
            prior_mean: 100.0,
            relative_change: 0.625,
            recent_sample_count: 500.0,
            prior_sample_count: 480.0,
        });
        assert_eq!(candidate.insight_type, "MetricDrift");
        assert_eq!(
            candidate.fingerprint,
            "metric-drift:http.server.duration:svc-1"
        );
        assert_eq!(
            candidate.title,
            "Metric drift: http.server.duration +63% week-over-week"
        );
        assert_eq!(candidate.severity, "Low");
        assert_eq!(
            candidate.detail_markdown,
            "**Metric drift detected (week-over-week)**\n\n- Metric: `http.server.duration`\n- Entity: `svc-1`\n- Recent 7-day mean: 162.5000 (500 samples)\n- Prior 7-day mean: 100.0000 (480 samples)\n- Relative change: +63%\n\nDirection and goodness are metric-specific — this is a heads-up, not an alarm."
        );
        assert_eq!(
            candidate.evidence,
            json!({ "metricDrift": {
                "metricName": "http.server.duration", "primaryEntityId": "svc-1",
                "recentWeekMean": 162.5, "priorWeekMean": 100, "relativeChangePercent": 62.5,
                "recentSampleCount": 500, "priorSampleCount": 480,
            } })
        );
        assert_eq!(
            candidate.metric_name.as_deref(),
            Some("http.server.duration")
        );
        assert_eq!(format_change_percent(-0.714), "-71%");
        assert_eq!(format_change_percent(0.0), "+0%");
        assert_eq!(format_change_percent(-0.004), "+0%");
    }
}
