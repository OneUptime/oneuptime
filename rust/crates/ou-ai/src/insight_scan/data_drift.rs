//! AI Insights' data drift (Node's `DataDriftDetector`): a table's rows, or a data check's
//! value, moving slowly enough that no alert will ever fire. A step down pages someone at once;
//! a table losing a few percent a day never crosses a line, and a null rate creeping from 1% to
//! 3% stays inside the baseline it teaches. So a table's week is compared with the week before,
//! from the metric table, table by table and check by check - which the metrics' rollup cannot
//! tell apart - once a day, from 06:00 UTC.
//!
//! It never pages and is never routed to a fix: growth and decline both have ordinary
//! explanations. Deterministic: no LLM.

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::{ChParamType, ParamOptions, QuerySettings, Statement, TimeoutOverflowMode};
use serde_json::{json, Value};
use uuid::Uuid;

use super::looks::LookSchedule;
use super::{
    clickhouse_time, to_fixed, DetectorContext, InsightCandidate, InsightDetector, DATA_DRIFT,
    SEVERITY_LOW,
};

/// How far a week's mean must have moved from the week before's (`DATA_DRIFT_MIN_RELATIVE_CHANGE`).
pub const DATA_DRIFT_MIN_RELATIVE_CHANGE: f64 = 0.2;

/// The samples each week needs: below it, a table is too new to compare
/// (`DATA_DRIFT_MIN_SAMPLES`).
pub const DATA_DRIFT_MIN_SAMPLES: f64 = 100.0;

/// The findings of a look, the biggest movers first (`DATA_DRIFT_MAX_INSIGHTS`).
pub const DATA_DRIFT_MAX_INSIGHTS: usize = 5;

const WEEK_IN_DAYS: i64 = 7;
const MAX_ROWS: u32 = 5000;

/// When in the day it looks, UTC (`DATA_DRIFT_SCAN_HOUR_IN_UTC`).
pub const DATA_DRIFT_SCAN_HOUR_IN_UTC: i64 = 6;

/// Once a day, from 06:00 UTC (`DATA_DRIFT_LOOK`).
pub const DATA_DRIFT_LOOK: LookSchedule = LookSchedule {
    every_minutes: 24 * 60,
    offset_minutes: DATA_DRIFT_SCAN_HOUR_IN_UTC * 60,
};

/// A data check's value (`DATA_CHECK_METRIC_NAME`) and what names its check.
pub const DATA_CHECK_METRIC_NAME: &str = "oneuptime.data.check.value";
const DATA_CHECK_ID_ATTRIBUTE: &str = "oneuptime.data.check.id";
const DATA_CHECK_NAME_ATTRIBUTE: &str = "oneuptime.data.check.name";

/// A table's rows (`DataObservabilityMetricName.RowCount`) and what names its table.
pub const DATA_TABLE_ROW_COUNT_METRIC_NAME: &str = "oneuptime.data.table.row_count";
const DATA_TABLE_ID_ATTRIBUTE: &str = "oneuptime.data.table.id";
const DATA_TABLE_KEY_ATTRIBUTE: &str = "oneuptime.data.table.key";

/// How long the read may run (`INTERACTIVE_READ_TIME_LIMIT`).
const READ_TIME_LIMIT_SECONDS: u32 = 45;

/// One table's or check's two weeks (`DataDriftRow`).
#[derive(Debug, Clone, PartialEq)]
pub struct DataDriftRow {
    pub name: String,
    pub subject: String,
    pub subject_name: String,
    pub recent_mean: f64,
    pub prior_mean: f64,
    pub recent_samples: f64,
    pub prior_samples: f64,
}

/// A table or a check that drifted (`DataDriftFinding`).
#[derive(Debug, Clone, PartialEq)]
pub struct DataDriftFinding {
    pub row: DataDriftRow,
    pub relative_change: f64,
}

/// `evaluateDrift`: enough samples in both weeks, and moved far enough - the biggest movers
/// first, five at most.
pub fn evaluate_data_drift(rows: &[DataDriftRow]) -> Vec<DataDriftFinding> {
    let mut findings: Vec<DataDriftFinding> = rows
        .iter()
        .filter(|row| {
            row.recent_samples >= DATA_DRIFT_MIN_SAMPLES
                && row.prior_samples >= DATA_DRIFT_MIN_SAMPLES
                && row.prior_mean != 0.0
        })
        .filter_map(|row| {
            let relative_change = (row.recent_mean - row.prior_mean) / row.prior_mean.abs();
            (relative_change.abs() >= DATA_DRIFT_MIN_RELATIVE_CHANGE).then(|| DataDriftFinding {
                row: row.clone(),
                relative_change,
            })
        })
        .collect();
    findings.sort_by(|a, b| {
        b.relative_change
            .abs()
            .total_cmp(&a.relative_change.abs())
            .then_with(|| a.row.subject.cmp(&b.row.subject))
    });
    findings.truncate(DATA_DRIFT_MAX_INSIGHTS);
    findings
}

/// `Number(value) || 0`.
fn number_or_zero(row: &Value, key: &str) -> f64 {
    let value = match row.get(key) {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                0.0
            } else {
                trimmed.parse().unwrap_or(0.0)
            }
        }
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)),
        _ => 0.0,
    };
    if value.is_nan() {
        0.0
    } else {
        value
    }
}

fn text(row: &Value, key: &str) -> String {
    match row.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// `readRow`.
pub fn read_data_drift_row(row: &Value) -> DataDriftRow {
    DataDriftRow {
        name: text(row, "name"),
        subject: text(row, "subject"),
        subject_name: text(row, "subjectName"),
        recent_mean: number_or_zero(row, "recentMean"),
        prior_mean: number_or_zero(row, "priorMean"),
        recent_samples: number_or_zero(row, "recentSamples"),
        prior_samples: number_or_zero(row, "priorSamples"),
    }
}

/// `toCandidate`: the insight a drift becomes.
pub fn data_drift_candidate(finding: &DataDriftFinding) -> InsightCandidate {
    let row = &finding.row;
    let is_check = row.name == DATA_CHECK_METRIC_NAME;
    let percent = (finding.relative_change * 100.0 + 0.5).floor() + 0.0;
    let change = format!(
        "{}{}%",
        if percent >= 0.0 { "+" } else { "" },
        ou_telemetry::inventory::js::js_number_to_string(percent)
    );
    let what = if is_check {
        format!("Data check \"{}\"", row.subject_name)
    } else {
        format!("Rows in {}", row.subject_name)
    };
    InsightCandidate {
        insight_type: DATA_DRIFT,
        fingerprint: format!("data-drift:{}:{}", row.name, row.subject),
        title: format!("{what} moved {change} in a week"),
        detail_markdown: [
            "**Slow change in data (week over week)**".to_string(),
            String::new(),
            format!("- {what}"),
            format!("- This week's average: {}", to_fixed(row.recent_mean, 2)),
            format!("- Last week's average: {}", to_fixed(row.prior_mean, 2)),
            format!("- Change: {change}"),
            String::new(),
            "It moved too slowly for an alert. This is a heads-up, not an alarm: growth and decline both have ordinary explanations.".to_string(),
        ]
        .join("\n"),
        severity: SEVERITY_LOW,
        evidence: json!({ "dataDrift": {
            "metricName": row.name,
            "subject": row.subject_name,
            "recentMean": ou_telemetry::inventory::js::js_number_value(row.recent_mean),
            "priorMean": ou_telemetry::inventory::js::js_number_value(row.prior_mean),
            "relativeChange": ou_telemetry::inventory::js::js_number_value(finding.relative_change),
        } }),
        service_name: None,
        resource_id: Uuid::parse_str(&row.subject).ok(),
        telemetry_service_id: None,
        telemetry_exception_id: None,
        trace_id: None,
        metric_name: Some(row.name.clone()),
    }
}

/// `buildDataDriftStatement`: each table's rows and each check's value over the two weeks
/// before `now`, by what they are of.
pub fn data_drift_statement(project_id: Uuid, now: DateTime<Utc>) -> Statement {
    let recent_start = clickhouse_time(now - ChronoDuration::days(WEEK_IN_DAYS));
    let prior_start = clickhouse_time(now - ChronoDuration::days(2 * WEEK_IN_DAYS));
    let mut statement = Statement::new();
    statement
        .push_sql("SELECT name, subject, any(subjectName) AS subjectName, avgIf(value, time >= ")
        .push_param(ChParamType::DateTime64, recent_start.clone())
        .push_sql(") AS recentMean, avgIf(value, time < ")
        .push_param(ChParamType::DateTime64, recent_start.clone())
        .push_sql(") AS priorMean, countIf(time >= ")
        .push_param(ChParamType::DateTime64, recent_start.clone())
        .push_sql(") AS recentSamples, countIf(time < ")
        .push_param(ChParamType::DateTime64, recent_start)
        .push_sql(") AS priorSamples FROM (SELECT name, time, value, multiIf(name = ")
        .push_text_param(DATA_CHECK_METRIC_NAME, ParamOptions::plain())
        .push_sql(", attributes[")
        .push_text_param(DATA_CHECK_ID_ATTRIBUTE, ParamOptions::plain())
        .push_sql("], attributes[")
        .push_text_param(DATA_TABLE_ID_ATTRIBUTE, ParamOptions::plain())
        .push_sql("]) AS subject, multiIf(name = ")
        .push_text_param(DATA_CHECK_METRIC_NAME, ParamOptions::plain())
        .push_sql(", attributes[")
        .push_text_param(DATA_CHECK_NAME_ATTRIBUTE, ParamOptions::plain())
        .push_sql("], attributes[")
        .push_text_param(DATA_TABLE_KEY_ATTRIBUTE, ParamOptions::plain())
        .push_sql("]) AS subjectName FROM MetricItemV3 WHERE projectId = ")
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND name IN (")
        .push_text_param(DATA_TABLE_ROW_COUNT_METRIC_NAME, ParamOptions::plain())
        .push_sql(", ")
        .push_text_param(DATA_CHECK_METRIC_NAME, ParamOptions::plain())
        .push_sql(") AND time >= ")
        .push_param(ChParamType::DateTime64, prior_start)
        .push_sql(" AND time < ")
        .push_param(ChParamType::DateTime64, clickhouse_time(now))
        .push_sql(") WHERE subject != '' GROUP BY name, subject LIMIT ")
        .push_param(ChParamType::UInt64, MAX_ROWS.to_string());
    statement
}

/// Node's `DataDriftDetector`. Reads the project's metric table in ClickHouse.
#[derive(Debug, Clone, Copy, Default)]
pub struct DataDriftDetector;

#[async_trait]
impl InsightDetector for DataDriftDetector {
    fn insight_type(&self) -> &'static str {
        DATA_DRIFT
    }

    async fn detect(&self, ctx: &DetectorContext<'_>) -> Result<Vec<InsightCandidate>, String> {
        let Some(clickhouse) = ctx.clickhouse else {
            return Ok(Vec::new());
        };
        let settings = QuerySettings {
            max_execution_time_secs: Some(READ_TIME_LIMIT_SECONDS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            ..QuerySettings::default()
        };
        let rows = clickhouse
            .query_statement_json_values(&data_drift_statement(ctx.project_id, ctx.now), &settings)
            .await
            .map_err(|error| error.to_string())?;
        let rows: Vec<DataDriftRow> = rows.iter().map(read_data_drift_row).collect();
        Ok(evaluate_data_drift(&rows)
            .iter()
            .map(data_drift_candidate)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, subject: &str, recent: f64, prior: f64, samples: f64) -> DataDriftRow {
        DataDriftRow {
            name: name.to_string(),
            subject: subject.to_string(),
            subject_name: format!("public.{subject}"),
            recent_mean: recent,
            prior_mean: prior,
            recent_samples: samples,
            prior_samples: samples,
        }
    }

    #[test]
    fn a_week_that_moved_a_fifth_or_more_is_drift() {
        let found = evaluate_data_drift(&[
            row(
                DATA_TABLE_ROW_COUNT_METRIC_NAME,
                "orders",
                70.0,
                100.0,
                150.0,
            ),
            row(
                DATA_TABLE_ROW_COUNT_METRIC_NAME,
                "carts",
                110.0,
                100.0,
                150.0,
            ),
            row(DATA_TABLE_ROW_COUNT_METRIC_NAME, "young", 10.0, 100.0, 99.0),
            row(DATA_TABLE_ROW_COUNT_METRIC_NAME, "empty", 10.0, 0.0, 150.0),
            row(DATA_CHECK_METRIC_NAME, "nulls", 3.0, 1.0, 150.0),
        ]);
        let named: Vec<(&str, f64)> = found
            .iter()
            .map(|finding| (finding.row.subject.as_str(), finding.relative_change))
            .collect();
        assert_eq!(named, [("nulls", 2.0), ("orders", -0.3)]);
    }

    #[test]
    fn five_at_most_ties_by_subject() {
        let rows: Vec<DataDriftRow> = ["e", "d", "c", "b", "a", "f"]
            .iter()
            .map(|subject| {
                row(
                    DATA_TABLE_ROW_COUNT_METRIC_NAME,
                    subject,
                    50.0,
                    100.0,
                    150.0,
                )
            })
            .collect();
        let subjects: Vec<String> = evaluate_data_drift(&rows)
            .into_iter()
            .map(|finding| finding.row.subject)
            .collect();
        assert_eq!(subjects, ["a", "b", "c", "d", "e"]);
    }

    #[test]
    fn a_drift_is_a_low_insight_of_its_table_or_check() {
        let table = data_drift_candidate(&DataDriftFinding {
            row: row(DATA_TABLE_ROW_COUNT_METRIC_NAME, "t-1", 70.0, 100.0, 150.0),
            relative_change: -0.3,
        });
        assert_eq!(table.insight_type, "DataDrift");
        assert_eq!(
            table.fingerprint,
            "data-drift:oneuptime.data.table.row_count:t-1"
        );
        assert_eq!(table.title, "Rows in public.t-1 moved -30% in a week");
        assert_eq!(table.severity, "Low");
        assert_eq!(
            table.detail_markdown,
            "**Slow change in data (week over week)**\n\n- Rows in public.t-1\n- This week's average: 70.00\n- Last week's average: 100.00\n- Change: -30%\n\nIt moved too slowly for an alert. This is a heads-up, not an alarm: growth and decline both have ordinary explanations."
        );
        assert_eq!(
            table.evidence,
            json!({ "dataDrift": {
                "metricName": "oneuptime.data.table.row_count", "subject": "public.t-1",
                "recentMean": 70, "priorMean": 100, "relativeChange": -0.3,
            } })
        );
        assert_eq!(
            table.metric_name.as_deref(),
            Some(DATA_TABLE_ROW_COUNT_METRIC_NAME)
        );
        assert_eq!(table.resource_id, None);
        let id = Uuid::from_u128(1);
        let mut check = row(DATA_CHECK_METRIC_NAME, &id.to_string(), 3.0, 1.0, 150.0);
        check.subject_name = "null rate of orders.email".to_string();
        let check = data_drift_candidate(&DataDriftFinding {
            row: check,
            relative_change: 2.0,
        });
        assert_eq!(
            check.title,
            "Data check \"null rate of orders.email\" moved +200% in a week"
        );
        assert_eq!(check.resource_id, Some(id));
        assert_eq!(
            read_data_drift_row(&json!({
                "name": "n", "subject": "s", "subjectName": "t",
                "recentMean": "70.5", "priorMean": null, "recentSamples": "150", "priorSamples": 99,
            })),
            DataDriftRow {
                name: "n".to_string(),
                subject: "s".to_string(),
                subject_name: "t".to_string(),
                recent_mean: 70.5,
                prior_mean: 0.0,
                recent_samples: 150.0,
                prior_samples: 99.0,
            }
        );
    }
}
