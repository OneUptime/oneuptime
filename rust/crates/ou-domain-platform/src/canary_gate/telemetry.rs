//! Server-side ClickHouse cohort telemetry reader and evaluation runner
//! (`CanaryEvaluationService.ts`, `A5-T8-06`).

use super::analyzer::{
    evaluate_canary, CanaryAnalysisResult, CanaryAnalyzerConfig, CanaryMetricDirection,
    CanaryMetricInput, CanaryMetricSpec, CanaryOutlierFilter, CanaryStatisticalTest,
};
use super::statistics::RateCohortInput;
use crate::PlatformError;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, to_array_text, ChParamType, ClickHouseClient, QuerySettings,
    Statement, TimeoutOverflowMode, METRIC_ROW_HAS_RECORDED_VALUE_SQL,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::fmt;

pub const DEFAULT_CANARY_VERSION_ATTRIBUTE: &str = "resource.service.version";
pub const CANARY_QUERY_TIME_LIMIT_SECONDS: u32 = 30;
pub const MAX_CANARY_WINDOW_MS: i64 = 24 * 60 * 60 * 1000;
pub const MIN_CANARY_BUCKET_SIZE_SECONDS: i64 = 5;
pub const MAX_CANARY_BUCKET_SIZE_SECONDS: i64 = 3600;
pub const MAX_CANARY_CUSTOM_METRICS: usize = 20;
pub const MAX_CANARY_ATTRIBUTE_KEY_LENGTH: usize = 200;
pub const MAX_CANARY_VERSION_LENGTH: usize = 256;

const TARGET_CANARY_BUCKETS: f64 = 30.0;
const MAX_DEFAULT_BUCKET_SIZE_SECONDS: i64 = 300;
const EXCEPTION_ORIGINALS_SQL: &str = "duplicateOf = ''";
const DEFAULT_METRIC_IDS: [&str; 5] = [
    "error_rate",
    "exception_rate",
    "latency_p50",
    "latency_p95",
    "latency_p99",
];

/// Time-bucket aggregation for custom ClickHouse `MetricItemV3` queries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CanaryMetricBucketAggregation {
    #[default]
    Avg,
    Max,
    Min,
    Sum,
    P50,
    P95,
    P99,
}

/// Custom or saturation metric specification queried from ClickHouse `MetricItemV3`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanaryCustomMetricSpec {
    pub id: String,
    pub name: String,
    pub metric_name: String,
    pub direction: CanaryMetricDirection,
    pub weight: Option<f64>,
    pub critical: Option<bool>,
    pub alpha: Option<f64>,
    pub min_effect_size: Option<f64>,
    pub min_relative_shift: Option<f64>,
    pub min_absolute_shift: Option<f64>,
    pub min_sample_size: Option<usize>,
    pub statistical_test: Option<CanaryStatisticalTest>,
    pub outlier_filter: Option<CanaryOutlierFilter>,
    pub unit: Option<String>,
    pub aggregation: Option<CanaryMetricBucketAggregation>,
    pub attribute_filters: Option<BTreeMap<String, String>>,
}

/// Default saturation metrics appended when `includeDefaultSaturationMetrics: true`.
pub fn default_saturation_metric_specs() -> Vec<CanaryCustomMetricSpec> {
    vec![
        CanaryCustomMetricSpec {
            id: "cpu_utilization".to_owned(),
            name: "CPU Utilization".to_owned(),
            metric_name: "process.cpu.utilization".to_owned(),
            direction: CanaryMetricDirection::HigherIsWorse,
            weight: Some(10.0),
            critical: Some(false),
            alpha: None,
            min_effect_size: None,
            min_relative_shift: Some(0.1),
            min_absolute_shift: None,
            min_sample_size: Some(10),
            statistical_test: None,
            outlier_filter: None,
            unit: Some("ratio".to_owned()),
            aggregation: Some(CanaryMetricBucketAggregation::Avg),
            attribute_filters: None,
        },
        CanaryCustomMetricSpec {
            id: "memory_usage".to_owned(),
            name: "Memory Usage".to_owned(),
            metric_name: "process.memory.usage".to_owned(),
            direction: CanaryMetricDirection::HigherIsWorse,
            weight: Some(10.0),
            critical: Some(false),
            alpha: None,
            min_effect_size: None,
            min_relative_shift: Some(0.1),
            min_absolute_shift: None,
            min_sample_size: Some(10),
            statistical_test: None,
            outlier_filter: None,
            unit: Some("bytes".to_owned()),
            aggregation: Some(CanaryMetricBucketAggregation::Avg),
            attribute_filters: None,
        },
    ]
}

/// Parameters for querying baseline vs canary cohort telemetry.
#[derive(Debug, Clone)]
pub struct CanaryCohortTelemetryQuery {
    pub project_id: String,
    pub service_id: String,
    pub baseline_version: String,
    pub canary_version: String,
    pub start_time: DateTime<Utc>,
    pub end_time: DateTime<Utc>,
    pub version_attribute_key: String,
    pub bucket_size_in_seconds: i64,
}

/// Span counts and bucketed latency quantiles returned for both cohorts.
#[derive(Debug, Clone, Default)]
pub struct CanarySpanCohortSnapshot {
    pub baseline_total_spans: u64,
    pub baseline_error_spans: u64,
    pub canary_total_spans: u64,
    pub canary_error_spans: u64,
    pub baseline_p50_ms: Vec<f64>,
    pub canary_p50_ms: Vec<f64>,
    pub baseline_p95_ms: Vec<f64>,
    pub canary_p95_ms: Vec<f64>,
    pub baseline_p99_ms: Vec<f64>,
    pub canary_p99_ms: Vec<f64>,
}

/// Original exception counts for both cohorts.
#[derive(Debug, Clone, Default)]
pub struct CanaryExceptionCohortSnapshot {
    pub baseline_exception_count: u64,
    pub canary_exception_count: u64,
}

/// Bucketed values for a custom or saturation metric.
#[derive(Debug, Clone, Default)]
pub struct CanaryMetricCohortSnapshot {
    pub baseline_values: Vec<f64>,
    pub canary_values: Vec<f64>,
}

/// Pluggable cohort telemetry reader (`CanaryTelemetryReader`).
#[async_trait]
pub trait CanaryTelemetryReader: Send + Sync + fmt::Debug {
    async fn read_span_cohort_telemetry(
        &self,
        query: &CanaryCohortTelemetryQuery,
    ) -> Result<CanarySpanCohortSnapshot, PlatformError>;

    async fn read_exception_cohort_telemetry(
        &self,
        query: &CanaryCohortTelemetryQuery,
    ) -> Result<CanaryExceptionCohortSnapshot, PlatformError>;

    async fn read_metric_cohort_telemetry(
        &self,
        query: &CanaryCohortTelemetryQuery,
        metric_spec: &CanaryCustomMetricSpec,
    ) -> Result<CanaryMetricCohortSnapshot, PlatformError>;
}

/// Empty no-op telemetry reader used when no ClickHouse cluster is attached (fails closed
/// with `InsufficientData` -> `hold`).
#[derive(Debug, Default)]
pub(crate) struct EmptyCanaryTelemetryReader;

#[async_trait]
impl CanaryTelemetryReader for EmptyCanaryTelemetryReader {
    async fn read_span_cohort_telemetry(
        &self,
        _query: &CanaryCohortTelemetryQuery,
    ) -> Result<CanarySpanCohortSnapshot, PlatformError> {
        Ok(CanarySpanCohortSnapshot::default())
    }

    async fn read_exception_cohort_telemetry(
        &self,
        _query: &CanaryCohortTelemetryQuery,
    ) -> Result<CanaryExceptionCohortSnapshot, PlatformError> {
        Ok(CanaryExceptionCohortSnapshot::default())
    }

    async fn read_metric_cohort_telemetry(
        &self,
        _query: &CanaryCohortTelemetryQuery,
        _metric_spec: &CanaryCustomMetricSpec,
    ) -> Result<CanaryMetricCohortSnapshot, PlatformError> {
        Ok(CanaryMetricCohortSnapshot::default())
    }
}

/// Live ClickHouse cohort reader querying `SpanItemV3`, `ExceptionItemV3`, and `MetricItemV3`.
#[derive(Debug, Clone)]
pub struct ClickHouseCanaryTelemetryReader {
    client: ClickHouseClient,
}

impl ClickHouseCanaryTelemetryReader {
    /// Creates a ClickHouse-backed canary cohort telemetry reader.
    pub fn new(client: ClickHouseClient) -> Self {
        Self { client }
    }

    fn query_settings() -> QuerySettings {
        QuerySettings {
            max_execution_time_secs: Some(CANARY_QUERY_TIME_LIMIT_SECONDS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            bound_scan_memory: true,
            ..QuerySettings::default()
        }
    }

    fn build_span_statement(&self, query: &CanaryCohortTelemetryQuery) -> Statement {
        let versions = vec![query.baseline_version.clone(), query.canary_version.clone()];
        let mut stmt = Statement::from_sql("SELECT attributes[");
        stmt.push_param(ChParamType::String, query.version_attribute_key.clone());
        stmt.push_sql("] AS cohortVersion, intDiv(toUnixTimestamp(startTime), ");
        stmt.push_param(ChParamType::Int64, query.bucket_size_in_seconds.to_string());
        stmt.push_sql(") * ");
        stmt.push_param(ChParamType::Int64, query.bucket_size_in_seconds.to_string());
        stmt.push_sql(
            " AS bucketEpoch, count() AS spanCount, countIf(statusCode = 2) AS errorSpanCount, \
             quantile(0.50)(toFloat64(durationUnixNano) / 1000000.0) AS p50Ms, \
             quantile(0.95)(toFloat64(durationUnixNano) / 1000000.0) AS p95Ms, \
             quantile(0.99)(toFloat64(durationUnixNano) / 1000000.0) AS p99Ms FROM ",
        );
        stmt.push_identifier(self.client.database());
        stmt.push_sql(".SpanItemV3 WHERE projectId = ");
        stmt.push_param(ChParamType::String, query.project_id.clone());
        stmt.push_sql(" AND primaryEntityId = ");
        stmt.push_param(ChParamType::String, query.service_id.clone());
        stmt.push_sql(" AND startTime >= ");
        stmt.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(query.start_time),
        );
        stmt.push_sql(" AND startTime < ");
        stmt.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(query.end_time),
        );
        stmt.push_sql(" AND isEntrySpan = 1 AND retentionDate >= now() AND attributes[");
        stmt.push_param(ChParamType::String, query.version_attribute_key.clone());
        stmt.push_sql("] IN ");
        stmt.push_param(ChParamType::ArrayString, to_array_text(&versions));
        stmt.push_sql(" GROUP BY cohortVersion, bucketEpoch ORDER BY bucketEpoch ASC");
        stmt
    }

    fn build_exception_statement(&self, query: &CanaryCohortTelemetryQuery) -> Statement {
        let versions = vec![query.baseline_version.clone(), query.canary_version.clone()];
        let use_release_fallback = query.version_attribute_key == DEFAULT_CANARY_VERSION_ATTRIBUTE;
        let mut stmt = Statement::from_sql("SELECT ");
        if use_release_fallback {
            stmt.push_sql("if(ifNull(release, '') != '', ifNull(release, ''), attributes[");
            stmt.push_param(ChParamType::String, query.version_attribute_key.clone());
            stmt.push_sql("]) AS cohortVersion, count() AS exceptionCount FROM ");
        } else {
            stmt.push_sql("attributes[");
            stmt.push_param(ChParamType::String, query.version_attribute_key.clone());
            stmt.push_sql("] AS cohortVersion, count() AS exceptionCount FROM ");
        }
        stmt.push_identifier(self.client.database());
        stmt.push_sql(".ExceptionItemV3 WHERE projectId = ");
        stmt.push_param(ChParamType::String, query.project_id.clone());
        stmt.push_sql(" AND primaryEntityId = ");
        stmt.push_param(ChParamType::String, query.service_id.clone());
        stmt.push_sql(" AND time >= ");
        stmt.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(query.start_time),
        );
        stmt.push_sql(" AND time < ");
        stmt.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(query.end_time),
        );
        stmt.push_sql(" AND retentionDate >= now() AND ");
        if use_release_fallback {
            stmt.push_sql("(ifNull(release, '') IN ");
            stmt.push_param(ChParamType::ArrayString, to_array_text(&versions));
            stmt.push_sql(" OR attributes[");
            stmt.push_param(ChParamType::String, query.version_attribute_key.clone());
            stmt.push_sql("] IN ");
            stmt.push_param(ChParamType::ArrayString, to_array_text(&versions));
            stmt.push_sql(")");
        } else {
            stmt.push_sql("attributes[");
            stmt.push_param(ChParamType::String, query.version_attribute_key.clone());
            stmt.push_sql("] IN ");
            stmt.push_param(ChParamType::ArrayString, to_array_text(&versions));
        }
        stmt.push_sql(&format!(
            " AND {EXCEPTION_ORIGINALS_SQL} GROUP BY cohortVersion"
        ));
        stmt
    }

    fn build_metric_statement(
        &self,
        query: &CanaryCohortTelemetryQuery,
        spec: &CanaryCustomMetricSpec,
    ) -> Statement {
        let versions = vec![query.baseline_version.clone(), query.canary_version.clone()];
        let val_expr = "if(isNotNull(value), toFloat64(value), if(ifNull(count, 0) > 0, toFloat64(ifNull(sum, 0)) / toFloat64(ifNull(count, 1)), NULL))";
        let agg_expr = match spec.aggregation.unwrap_or_default() {
            CanaryMetricBucketAggregation::Avg => format!("avg({val_expr})"),
            CanaryMetricBucketAggregation::Max => format!("max({val_expr})"),
            CanaryMetricBucketAggregation::Min => format!("min({val_expr})"),
            CanaryMetricBucketAggregation::Sum => format!("sum({val_expr})"),
            CanaryMetricBucketAggregation::P50 => format!("quantile(0.50)({val_expr})"),
            CanaryMetricBucketAggregation::P95 => format!("quantile(0.95)({val_expr})"),
            CanaryMetricBucketAggregation::P99 => format!("quantile(0.99)({val_expr})"),
        };

        let mut stmt = Statement::from_sql("SELECT attributes[");
        stmt.push_param(ChParamType::String, query.version_attribute_key.clone());
        stmt.push_sql("] AS cohortVersion, intDiv(toUnixTimestamp(time), ");
        stmt.push_param(ChParamType::Int64, query.bucket_size_in_seconds.to_string());
        stmt.push_sql(") * ");
        stmt.push_param(ChParamType::Int64, query.bucket_size_in_seconds.to_string());
        stmt.push_sql(&format!(
            " AS bucketEpoch, {agg_expr} AS metricPointValue FROM "
        ));
        stmt.push_identifier(self.client.database());
        stmt.push_sql(".MetricItemV3 WHERE projectId = ");
        stmt.push_param(ChParamType::String, query.project_id.clone());
        stmt.push_sql(" AND primaryEntityId = ");
        stmt.push_param(ChParamType::String, query.service_id.clone());
        stmt.push_sql(" AND name = ");
        stmt.push_param(ChParamType::String, spec.metric_name.clone());
        stmt.push_sql(" AND time >= ");
        stmt.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(query.start_time),
        );
        stmt.push_sql(" AND time < ");
        stmt.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(query.end_time),
        );
        stmt.push_sql(" AND retentionDate >= now() AND attributes[");
        stmt.push_param(ChParamType::String, query.version_attribute_key.clone());
        stmt.push_sql("] IN ");
        stmt.push_param(ChParamType::ArrayString, to_array_text(&versions));
        stmt.push_sql(&format!(" AND {METRIC_ROW_HAS_RECORDED_VALUE_SQL}"));
        if let Some(filters) = &spec.attribute_filters {
            for (k, v) in filters {
                stmt.push_sql(" AND attributes[");
                stmt.push_param(ChParamType::String, k.clone());
                stmt.push_sql("] = ");
                stmt.push_param(ChParamType::String, v.clone());
            }
        }
        stmt.push_sql(" GROUP BY cohortVersion, bucketEpoch ORDER BY bucketEpoch ASC");
        stmt
    }
}

fn json_value_to_f64(val: &Value) -> Option<f64> {
    match val {
        Value::Number(num) => num.as_f64().filter(|v| v.is_finite()),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
        _ => None,
    }
}

fn non_neg_u64(val: Option<&Value>) -> u64 {
    val.and_then(json_value_to_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| v.round() as u64)
        .unwrap_or(0)
}

#[async_trait]
impl CanaryTelemetryReader for ClickHouseCanaryTelemetryReader {
    async fn read_span_cohort_telemetry(
        &self,
        query: &CanaryCohortTelemetryQuery,
    ) -> Result<CanarySpanCohortSnapshot, PlatformError> {
        let stmt = self.build_span_statement(query);
        let rows = self
            .client
            .query_statement_json_values(&stmt, &Self::query_settings())
            .await
            .map_err(|err| {
                tracing::warn!(error = %err, service_id = %query.service_id, "canary span query failed");
                PlatformError::Internal("Failed to query span telemetry for canary gate.".to_owned())
            })?;

        let mut snap = CanarySpanCohortSnapshot::default();
        for row in rows {
            let version = row
                .get("cohortVersion")
                .and_then(Value::as_str)
                .unwrap_or("");
            let span_count = non_neg_u64(row.get("spanCount"));
            let err_count = non_neg_u64(row.get("errorSpanCount")).min(span_count);
            let p50 = row.get("p50Ms").and_then(json_value_to_f64);
            let p95 = row.get("p95Ms").and_then(json_value_to_f64);
            let p99 = row.get("p99Ms").and_then(json_value_to_f64);

            if version == query.baseline_version {
                snap.baseline_total_spans = snap.baseline_total_spans.saturating_add(span_count);
                snap.baseline_error_spans = snap.baseline_error_spans.saturating_add(err_count);
                if span_count > 0 {
                    if let Some(v) = p50.filter(|v| v.is_finite()) {
                        snap.baseline_p50_ms.push(v);
                    }
                    if let Some(v) = p95.filter(|v| v.is_finite()) {
                        snap.baseline_p95_ms.push(v);
                    }
                    if let Some(v) = p99.filter(|v| v.is_finite()) {
                        snap.baseline_p99_ms.push(v);
                    }
                }
            } else if version == query.canary_version {
                snap.canary_total_spans = snap.canary_total_spans.saturating_add(span_count);
                snap.canary_error_spans = snap.canary_error_spans.saturating_add(err_count);
                if span_count > 0 {
                    if let Some(v) = p50.filter(|v| v.is_finite()) {
                        snap.canary_p50_ms.push(v);
                    }
                    if let Some(v) = p95.filter(|v| v.is_finite()) {
                        snap.canary_p95_ms.push(v);
                    }
                    if let Some(v) = p99.filter(|v| v.is_finite()) {
                        snap.canary_p99_ms.push(v);
                    }
                }
            }
        }
        Ok(snap)
    }

    async fn read_exception_cohort_telemetry(
        &self,
        query: &CanaryCohortTelemetryQuery,
    ) -> Result<CanaryExceptionCohortSnapshot, PlatformError> {
        let stmt = self.build_exception_statement(query);
        let rows = self
            .client
            .query_statement_json_values(&stmt, &Self::query_settings())
            .await
            .map_err(|err| {
                tracing::warn!(error = %err, service_id = %query.service_id, "canary exception query failed");
                PlatformError::Internal(
                    "Failed to query exception telemetry for canary gate.".to_owned(),
                )
            })?;

        let mut snap = CanaryExceptionCohortSnapshot::default();
        for row in rows {
            let version = row
                .get("cohortVersion")
                .and_then(Value::as_str)
                .unwrap_or("");
            let count = non_neg_u64(row.get("exceptionCount"));
            if version == query.baseline_version {
                snap.baseline_exception_count = snap.baseline_exception_count.saturating_add(count);
            } else if version == query.canary_version {
                snap.canary_exception_count = snap.canary_exception_count.saturating_add(count);
            }
        }
        Ok(snap)
    }

    async fn read_metric_cohort_telemetry(
        &self,
        query: &CanaryCohortTelemetryQuery,
        metric_spec: &CanaryCustomMetricSpec,
    ) -> Result<CanaryMetricCohortSnapshot, PlatformError> {
        let stmt = self.build_metric_statement(query, metric_spec);
        let rows = self
            .client
            .query_statement_json_values(&stmt, &Self::query_settings())
            .await
            .map_err(|err| {
                tracing::warn!(
                    error = %err,
                    service_id = %query.service_id,
                    metric = %metric_spec.metric_name,
                    "canary metric query failed"
                );
                PlatformError::Internal(
                    "Failed to query metric telemetry for canary gate.".to_owned(),
                )
            })?;

        let mut snap = CanaryMetricCohortSnapshot::default();
        for row in rows {
            let version = row
                .get("cohortVersion")
                .and_then(Value::as_str)
                .unwrap_or("");
            let Some(val) = row
                .get("metricPointValue")
                .and_then(json_value_to_f64)
                .filter(|v| v.is_finite())
            else {
                continue;
            };
            if version == query.baseline_version {
                snap.baseline_values.push(val);
            } else if version == query.canary_version {
                snap.canary_values.push(val);
            }
        }
        Ok(snap)
    }
}

/// Request parameters for evaluating canary telemetry (`CanaryEvaluationRequest`).
#[derive(Debug, Clone)]
pub struct CanaryEvaluationRequest {
    pub project_id: String,
    pub service_id: String,
    pub baseline_version: String,
    pub canary_version: String,
    pub start_time: DateTime<Utc>,
    pub end_time: DateTime<Utc>,
    pub version_attribute_key: Option<String>,
    pub bucket_size_in_seconds: Option<i64>,
    pub include_default_saturation_metrics: bool,
    pub custom_metrics: Vec<CanaryCustomMetricSpec>,
    pub analyzer_config: Option<CanaryAnalyzerConfig>,
}

/// Output report returned by [`evaluate_canary_telemetry`].
#[derive(Debug, Clone)]
pub struct CanaryEvaluationReport {
    pub service_id: String,
    pub baseline_version: String,
    pub canary_version: String,
    pub start_time: DateTime<Utc>,
    pub end_time: DateTime<Utc>,
    pub bucket_size_in_seconds: i64,
    pub analysis: CanaryAnalysisResult,
}

fn is_valid_attribute_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_CANARY_ATTRIBUTE_KEY_LENGTH
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'/' | b'-'))
}

pub(crate) fn resolve_bucket_size_in_seconds(
    start_time: DateTime<Utc>,
    end_time: DateTime<Utc>,
    requested: Option<i64>,
) -> Result<i64, PlatformError> {
    if let Some(val) = requested {
        if !(MIN_CANARY_BUCKET_SIZE_SECONDS..=MAX_CANARY_BUCKET_SIZE_SECONDS).contains(&val) {
            return Err(PlatformError::BadData(format!(
                "Send bucketSizeInSeconds as a whole number from {MIN_CANARY_BUCKET_SIZE_SECONDS} to {MAX_CANARY_BUCKET_SIZE_SECONDS}."
            )));
        }
        return Ok(val);
    }
    let window_secs = ((end_time - start_time).num_milliseconds() as f64 / 1000.0).max(1.0);
    let ideal = (window_secs / TARGET_CANARY_BUCKETS).round() as i64;
    Ok(ideal.clamp(
        MIN_CANARY_BUCKET_SIZE_SECONDS,
        MAX_DEFAULT_BUCKET_SIZE_SECONDS,
    ))
}

/// Validates request fields, queries telemetry cohorts, and runs [`evaluate_canary`].
pub async fn evaluate_canary_telemetry(
    request: &CanaryEvaluationRequest,
    reader: &dyn CanaryTelemetryReader,
) -> Result<CanaryEvaluationReport, PlatformError> {
    let baseline_version = request.baseline_version.trim().to_owned();
    let canary_version = request.canary_version.trim().to_owned();
    if baseline_version.is_empty() || baseline_version.len() > MAX_CANARY_VERSION_LENGTH {
        return Err(PlatformError::BadData(format!(
            "Send the baseline's version as baselineVersion, at most {MAX_CANARY_VERSION_LENGTH} characters long."
        )));
    }
    if canary_version.is_empty() || canary_version.len() > MAX_CANARY_VERSION_LENGTH {
        return Err(PlatformError::BadData(format!(
            "Send the canary's version as canaryVersion, at most {MAX_CANARY_VERSION_LENGTH} characters long."
        )));
    }
    if baseline_version == canary_version {
        return Err(PlatformError::BadData(
            "The baselineVersion and canaryVersion fields hold the same version. Send two different versions to compare.".to_owned(),
        ));
    }

    let window_ms = (request.end_time - request.start_time).num_milliseconds();
    if window_ms <= 0 {
        return Err(PlatformError::BadData(
            "The endTime field must be after startTime. Send a window that starts before it ends."
                .to_owned(),
        ));
    }
    if window_ms > MAX_CANARY_WINDOW_MS {
        return Err(PlatformError::BadData(
            "Canary evaluation window cannot exceed 24 hours.".to_owned(),
        ));
    }

    let version_attribute_key = request
        .version_attribute_key
        .as_deref()
        .unwrap_or(DEFAULT_CANARY_VERSION_ATTRIBUTE)
        .trim()
        .to_owned();
    if !is_valid_attribute_key(&version_attribute_key) {
        return Err(PlatformError::BadData(format!(
            "Send versionAttributeKey as an attribute key of at most {MAX_CANARY_ATTRIBUTE_KEY_LENGTH} letters, digits, dots, underscores, colons, slashes and hyphens."
        )));
    }

    let bucket_size_in_seconds = resolve_bucket_size_in_seconds(
        request.start_time,
        request.end_time,
        request.bucket_size_in_seconds,
    )?;

    let mut metric_specs = Vec::new();
    if request.include_default_saturation_metrics {
        metric_specs.extend(default_saturation_metric_specs());
    }
    metric_specs.extend(request.custom_metrics.iter().cloned());
    if metric_specs.len() > MAX_CANARY_CUSTOM_METRICS {
        return Err(PlatformError::BadData(format!(
            "At most {MAX_CANARY_CUSTOM_METRICS} custom and saturation metrics may be evaluated at once."
        )));
    }

    let mut seen_ids: HashSet<String> =
        DEFAULT_METRIC_IDS.iter().map(|s| (*s).to_owned()).collect();
    for spec in &metric_specs {
        if spec.id.trim().is_empty() {
            return Err(PlatformError::BadData(
                "Each custom metric must have an id.".to_owned(),
            ));
        }
        if spec.metric_name.trim().is_empty() {
            return Err(PlatformError::BadData(format!(
                "Custom metric \"{}\" must specify a metricName.",
                spec.id
            )));
        }
        if !seen_ids.insert(spec.id.clone()) {
            return Err(PlatformError::BadData(format!(
                "Duplicate canary metric id \"{}\".",
                spec.id
            )));
        }
        if let Some(filters) = &spec.attribute_filters {
            for k in filters.keys() {
                if !is_valid_attribute_key(k) {
                    return Err(PlatformError::BadData(format!(
                        "Invalid attribute filter key \"{k}\" on custom metric \"{}\".",
                        spec.id
                    )));
                }
            }
        }
    }

    let query = CanaryCohortTelemetryQuery {
        project_id: request.project_id.clone(),
        service_id: request.service_id.clone(),
        baseline_version: baseline_version.clone(),
        canary_version: canary_version.clone(),
        start_time: request.start_time,
        end_time: request.end_time,
        version_attribute_key,
        bucket_size_in_seconds,
    };

    let (span_snap, exc_snap) = tokio::try_join!(
        reader.read_span_cohort_telemetry(&query),
        reader.read_exception_cohort_telemetry(&query),
    )?;
    let mut custom_snaps = Vec::with_capacity(metric_specs.len());
    for spec in &metric_specs {
        custom_snaps.push(reader.read_metric_cohort_telemetry(&query, spec).await?);
    }

    let mut metric_inputs: Vec<CanaryMetricInput> = vec![
        CanaryMetricInput::Rate {
            spec: CanaryMetricSpec {
                id: "error_rate".to_owned(),
                name: "Error Rate".to_owned(),
                direction: CanaryMetricDirection::HigherIsWorse,
                weight: Some(30.0),
                critical: true,
                alpha: None,
                min_effect_size: None,
                min_relative_shift: None,
                min_absolute_shift: None,
                min_sample_size: Some(30),
                unit: None,
            },
            baseline: RateCohortInput {
                events: span_snap.baseline_error_spans as f64,
                total: span_snap.baseline_total_spans as f64,
            },
            canary: RateCohortInput {
                events: span_snap.canary_error_spans as f64,
                total: span_snap.canary_total_spans as f64,
            },
        },
        CanaryMetricInput::Rate {
            spec: CanaryMetricSpec {
                id: "exception_rate".to_owned(),
                name: "Exception Rate".to_owned(),
                direction: CanaryMetricDirection::HigherIsWorse,
                weight: Some(20.0),
                critical: true,
                alpha: None,
                min_effect_size: None,
                min_relative_shift: None,
                min_absolute_shift: None,
                min_sample_size: Some(30),
                unit: None,
            },
            baseline: RateCohortInput {
                events: exc_snap.baseline_exception_count as f64,
                total: span_snap.baseline_total_spans as f64,
            },
            canary: RateCohortInput {
                events: exc_snap.canary_exception_count as f64,
                total: span_snap.canary_total_spans as f64,
            },
        },
        CanaryMetricInput::SampleSeries {
            spec: CanaryMetricSpec {
                id: "latency_p50".to_owned(),
                name: "Latency p50".to_owned(),
                direction: CanaryMetricDirection::HigherIsWorse,
                weight: Some(10.0),
                critical: false,
                alpha: None,
                min_effect_size: None,
                min_relative_shift: None,
                min_absolute_shift: Some(2.0),
                min_sample_size: Some(10),
                unit: Some("ms".to_owned()),
            },
            baseline: span_snap.baseline_p50_ms,
            canary: span_snap.canary_p50_ms,
            statistical_test: None,
            outlier_filter: None,
        },
        CanaryMetricInput::SampleSeries {
            spec: CanaryMetricSpec {
                id: "latency_p95".to_owned(),
                name: "Latency p95".to_owned(),
                direction: CanaryMetricDirection::HigherIsWorse,
                weight: Some(15.0),
                critical: false,
                alpha: None,
                min_effect_size: None,
                min_relative_shift: None,
                min_absolute_shift: Some(5.0),
                min_sample_size: Some(10),
                unit: Some("ms".to_owned()),
            },
            baseline: span_snap.baseline_p95_ms,
            canary: span_snap.canary_p95_ms,
            statistical_test: None,
            outlier_filter: None,
        },
        CanaryMetricInput::SampleSeries {
            spec: CanaryMetricSpec {
                id: "latency_p99".to_owned(),
                name: "Latency p99".to_owned(),
                direction: CanaryMetricDirection::HigherIsWorse,
                weight: Some(25.0),
                critical: false,
                alpha: None,
                min_effect_size: None,
                min_relative_shift: None,
                min_absolute_shift: Some(10.0),
                min_sample_size: Some(10),
                unit: Some("ms".to_owned()),
            },
            baseline: span_snap.baseline_p99_ms,
            canary: span_snap.canary_p99_ms,
            statistical_test: None,
            outlier_filter: None,
        },
    ];

    for (spec, snap) in metric_specs.into_iter().zip(custom_snaps) {
        metric_inputs.push(CanaryMetricInput::SampleSeries {
            spec: CanaryMetricSpec {
                id: spec.id,
                name: spec.name,
                direction: spec.direction,
                weight: Some(spec.weight.unwrap_or(10.0)),
                critical: spec.critical.unwrap_or(false),
                alpha: spec.alpha,
                min_effect_size: spec.min_effect_size,
                min_relative_shift: spec.min_relative_shift,
                min_absolute_shift: spec.min_absolute_shift,
                min_sample_size: Some(spec.min_sample_size.unwrap_or(10)),
                unit: spec.unit,
            },
            baseline: snap.baseline_values,
            canary: snap.canary_values,
            statistical_test: spec.statistical_test,
            outlier_filter: spec.outlier_filter,
        });
    }

    let analysis = evaluate_canary(&metric_inputs, request.analyzer_config.as_ref());

    Ok(CanaryEvaluationReport {
        service_id: request.service_id.clone(),
        baseline_version,
        canary_version,
        start_time: request.start_time,
        end_time: request.end_time,
        bucket_size_in_seconds,
        analysis,
    })
}
