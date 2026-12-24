//! History-based criteria evaluation: ClickHouse monitor series reader,
//! `MonitorStepSeries`, `WindowCoverage`, `EvaluateOverTime`,
//! `CriteriaFilterMatchHistory`, `CriteriaInEffect`, and `CriteriaRecovery`.
//!
//! Matches Node's:
//! - `Types/Monitor/MonitorStepSeries.ts`
//! - `Types/Monitor/MonitorMetricType.ts`
//! - `Types/Monitor/CriteriaFilterMatchHistory.ts`
//! - `Server/Utils/Monitor/Criteria/WindowCoverage.ts`
//! - `Server/Utils/Monitor/Criteria/EvaluateOverTime.ts`
//! - `Server/Utils/Monitor/Criteria/CriteriaFilterMatchHistory.ts`
//! - `Server/Utils/Monitor/CriteriaInEffect.ts`
//! - `Server/Utils/Monitor/CriteriaRecovery.ts`

use crate::criteria::{check_on, convert_to_number, filter_type, js_number, stored_id};
use crate::criteria_types::extra_check_on;
use crate::evaluation_summary::MonitorEvaluationCriteriaResult;
use crate::infra_scoping::{ch_quote, ch_ts, MAX_MONITOR_WINDOW_MINUTES};
use crate::json::truthy;
use crate::monitor_metrics::{
    names as metric_names, serialize_metric_points_ndjson, MonitorMetricPoint,
};
use crate::schedule::next_execution;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::ClickHouseClient;
use ou_markdown::escape::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::{self, Write as _};
use uuid::Uuid;

/// ClickHouse table storing monitor series and match history rows.
pub const MONITOR_METRIC_TABLE: &str = "MetricItemV3";
/// Metric name for match history rows (`CRITERIA_FILTER_MATCH_METRIC_NAME`).
pub const CRITERIA_FILTER_MATCH_METRIC_NAME: &str = "oneuptime.monitor.criteria.filter.matched";
/// Attribute key storing the 32-char SHA-256 filter key (`CRITERIA_FILTER_KEY_ATTRIBUTE`).
pub const CRITERIA_FILTER_KEY_ATTRIBUTE: &str = "criteriaFilterKey";
/// Attribute key storing the step id (`MONITOR_STEP_ID_ATTRIBUTE`).
pub const MONITOR_STEP_ID_ATTRIBUTE: &str = "monitorStepId";
/// Attribute key storing the probe id (`PROBE_ID_ATTRIBUTE`).
pub const PROBE_ID_ATTRIBUTE: &str = "probeId";
/// Gap factor matching Node's `GAP_IN_CHECKS_FACTOR` (2.5x expected interval).
pub const GAP_IN_CHECKS_FACTOR: f64 = 2.5;
/// Default percentile matching Node's `DEFAULT_EVALUATE_OVER_TIME_PERCENTILE`.
pub const DEFAULT_PERCENTILE: f64 = 95.0;
/// Default match-history retention in days.
const MATCH_HISTORY_RETENTION_DAYS: i64 = 30;
/// Maximum raw window rows read when ordered series samples are needed.
const MAX_WINDOW_ROWS: usize = 50_000;

/// Step series scope matching Node's `MonitorStepSeriesScope` (#10906).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorStepSeriesScope {
    pub monitor_step_id: String,
    /// `true` when the monitor has `<= 1` step (reads legacy rows with empty `monitorStepId`).
    pub reads_rows_without_step: bool,
}

impl MonitorStepSeriesScope {
    /// Builds the scope for `step_id` given the monitor's `monitorSteps` JSON.
    pub fn for_step(step_id: &str, monitor_steps: &Value) -> Self {
        let step_count = monitor_steps
            .pointer("/value/monitorStepsInstanceArray")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        Self {
            monitor_step_id: step_id.to_string(),
            reads_rows_without_step: step_count <= 1,
        }
    }

    /// Allowed `monitorStepId` values in ClickHouse queries.
    pub fn step_values(&self) -> Vec<&str> {
        if self.reads_rows_without_step {
            vec![self.monitor_step_id.as_str(), ""]
        } else {
            vec![self.monitor_step_id.as_str()]
        }
    }
}

/// Maps a criteria filter (`checkOn` + optional `databaseMonitorOptions.metricType`)
/// to its ClickHouse `MetricItemV3.name` (`MonitorMetricTypeUtil.getMonitorMetricTypeByCriteriaFilterOrNull`).
pub fn metric_name_for_filter(filter: &Map<String, Value>) -> Option<String> {
    let co = filter.get("checkOn").and_then(Value::as_str)?;
    if co == extra_check_on::DATABASE_METRIC {
        return filter
            .get("databaseMonitorOptions")
            .and_then(|o| o.get("metricType"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
    }
    let mapped = match co {
        check_on::RESPONSE_TIME
        | extra_check_on::DNS_RESPONSE_TIME
        | extra_check_on::NTP_RESPONSE_TIME
        | extra_check_on::SNMP_RESPONSE_TIME
        | extra_check_on::EXT_STATUS_RESPONSE_TIME => metric_names::RESPONSE_TIME,
        check_on::RESPONSE_STATUS_CODE => metric_names::RESPONSE_STATUS_CODE,
        check_on::IS_ONLINE
        | extra_check_on::DNS_IS_ONLINE
        | extra_check_on::NTP_IS_ONLINE
        | extra_check_on::SQL_IS_ONLINE
        | extra_check_on::DATABASE_IS_ONLINE
        | extra_check_on::SNMP_IS_ONLINE
        | extra_check_on::EXT_STATUS_IS_ONLINE => metric_names::ONLINE,
        extra_check_on::EXECUTION_TIME | extra_check_on::SQL_QUERY_EXECUTION_TIME => {
            metric_names::EXECUTION_TIME
        }
        check_on::PACKET_LOSS_PERCENT | extra_check_on::ICMP_PACKET_LOSS => {
            metric_names::PING_PACKET_LOSS_PERCENT
        }
        check_on::JITTER => metric_names::PING_JITTER,
        extra_check_on::ICMP_IS_REACHABLE => metric_names::PING_REACHABLE,
        extra_check_on::ICMP_RESPONSE_TIME => metric_names::PING_ROUND_TRIP_TIME,
        check_on::PORT_DNS_LOOKUP_TIME => metric_names::PORT_DNS_LOOKUP_TIME,
        check_on::PORT_TCP_CONNECT_TIME => metric_names::PORT_TCP_CONNECT_TIME,
        check_on::EXPIRES_IN_DAYS | check_on::EXPIRES_IN_HOURS => {
            metric_names::SSL_CERT_EXPIRES_IN_DAYS
        }
        extra_check_on::CPU_USAGE_PERCENT => metric_names::CPU_USAGE_PERCENT,
        extra_check_on::CPU_IO_WAIT_PERCENT => metric_names::CPU_TIME_IOWAIT_PERCENT,
        extra_check_on::MEMORY_USAGE_PERCENT => metric_names::MEMORY_USAGE_PERCENT,
        extra_check_on::SWAP_USAGE_PERCENT => metric_names::MEMORY_SWAP_USAGE_PERCENT,
        extra_check_on::DISK_USAGE_PERCENT => metric_names::DISK_USAGE_PERCENT,
        extra_check_on::LOAD_AVERAGE_1M => metric_names::LOAD_AVG_1MIN,
        extra_check_on::LOAD_AVERAGE_5M => metric_names::LOAD_AVG_5MIN,
        extra_check_on::LOAD_AVERAGE_15M => metric_names::LOAD_AVG_15MIN,
        extra_check_on::NTP_CLOCK_OFFSET => metric_names::NTP_CLOCK_OFFSET,
        extra_check_on::NTP_STRATUM => metric_names::NTP_STRATUM,
        extra_check_on::NTP_IS_SYNCHRONIZED => metric_names::NTP_SYNCHRONIZED,
        extra_check_on::NTP_ROOT_DISPERSION => metric_names::NTP_ROOT_DISPERSION,
        extra_check_on::SNMP_OID_VALUE => metric_names::SNMP_OID_VALUE,
        extra_check_on::SNMP_INTERFACE_UTILIZATION => metric_names::SNMP_INTERFACE_UTILIZATION,
        extra_check_on::SNMP_INTERFACE_ERRORS => metric_names::SNMP_INTERFACE_ERRORS,
        extra_check_on::SNMP_TABLE_VALUE => metric_names::SNMP_TABLE_VALUE,
        extra_check_on::CONNECTED_PROBES => metric_names::PROBES_CONNECTED,
        extra_check_on::DISCONNECTED_PROBES => metric_names::PROBES_DISCONNECTED,
        extra_check_on::PROBES_BEHIND => metric_names::PROBES_BEHIND,
        _ => return None,
    };
    Some(mapped.to_string())
}

/// Returns `true` if `check_on` is stored as a boolean (0/1) series
/// (`CriteriaFilterUtil.isBooleanSeries`).
pub fn is_boolean_series(check_on_str: &str) -> bool {
    matches!(
        check_on_str,
        check_on::IS_ONLINE
            | check_on::IS_REQUEST_TIMEOUT
            | extra_check_on::DNS_IS_ONLINE
            | extra_check_on::NTP_IS_ONLINE
            | extra_check_on::NTP_IS_SYNCHRONIZED
            | extra_check_on::SQL_IS_ONLINE
            | extra_check_on::DATABASE_IS_ONLINE
            | extra_check_on::SNMP_IS_ONLINE
            | extra_check_on::ICMP_IS_REACHABLE
            | extra_check_on::EXT_STATUS_IS_ONLINE
            | extra_check_on::DNSSEC_IS_VALID
            | extra_check_on::DNSSEC_CHAIN_VALID
    )
}

/// Returns `true` if `(monitor_type, check_on)` has no metric series and uses
/// match history (`CriteriaFilterUtil.hasMatchHistory`).
pub fn has_match_history(monitor_type: &str, check_on_str: &str) -> bool {
    match monitor_type {
        "Website" | "API" => matches!(
            check_on_str,
            check_on::IS_REQUEST_TIMEOUT
                | check_on::RESPONSE_BODY
                | check_on::RESPONSE_HEADER
                | check_on::RESPONSE_HEADER_VALUE
                | check_on::JAVASCRIPT_EXPRESSION
        ),
        "Ping" | "IP" | "Port" => check_on_str == check_on::IS_REQUEST_TIMEOUT,
        _ => check_on_str == check_on::JAVASCRIPT_EXPRESSION,
    }
}

/// One time-stamped reading from a monitor series in ClickHouse.
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesSample {
    pub time: DateTime<Utc>,
    pub value: f64,
    pub probe_id: Option<String>,
}

/// Pushdown aggregate over a monitor series window (`MonitorWindowAggregate`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WindowAggregate {
    pub sample_count: u64,
    pub avg: Option<f64>,
    pub sum: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub percentile_value: Option<f64>,
    pub min_time: Option<DateTime<Utc>>,
    pub max_time: Option<DateTime<Utc>>,
}

/// Pluggable reader/writer for monitor metric series and filter match history
/// (ClickHouse `MetricItemV3` in production; in-memory mocks in unit tests).
#[async_trait]
pub trait MonitorSeriesReader: Send + Sync + fmt::Debug {
    /// Reads pushdown window aggregates (`count`, `avg`, `sum`, `min`, `max`, `quantile`,
    /// `min(time)`, `max(time)`) for `(project_id, monitor_id, metric_name)` in `[start, end]`.
    #[allow(clippy::too_many_arguments)]
    async fn read_window_aggregate(
        &self,
        project_id: Uuid,
        monitor_id: Uuid,
        metric_name: &str,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
        step_scope: Option<&MonitorStepSeriesScope>,
        percentile: Option<f64>,
        extra_attributes: &[(String, String)],
    ) -> Result<WindowAggregate, String>;

    /// Reads ordered time-stamped samples in `[start, end]` for `All Values`, `Any Value`,
    /// `Count`, `Percentage`, `Status Changes`, `Previous Check`, and `WindowCoverage`.
    #[allow(clippy::too_many_arguments)]
    async fn read_window_samples(
        &self,
        project_id: Uuid,
        monitor_id: Uuid,
        metric_name: &str,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
        step_scope: Option<&MonitorStepSeriesScope>,
        extra_attributes: &[(String, String)],
    ) -> Result<Vec<SeriesSample>, String>;

    /// Writes match-history rows (`oneuptime.monitor.criteria.filter.matched`) to storage.
    async fn record_match_history(
        &self,
        project_id: Uuid,
        monitor_id: Uuid,
        probe_id: Option<Uuid>,
        step_id: Option<&str>,
        checks: &[(String, bool, DateTime<Utc>)],
    ) -> Result<(), String>;

    /// Writes monitor metric rows (`oneuptime.monitor.*` and `custom.monitor.*`) to `MetricItemV3`.
    async fn write_monitor_metrics(&self, points: &[MonitorMetricPoint]) -> Result<(), String> {
        let _ = points;
        Ok(())
    }
}

/// Production ClickHouse `MetricItemV3` monitor series & match-history reader/writer.
#[derive(Clone)]
pub struct ClickHouseMonitorSeriesReader {
    client: ClickHouseClient,
}

impl fmt::Debug for ClickHouseMonitorSeriesReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClickHouseMonitorSeriesReader")
            .finish_non_exhaustive()
    }
}

impl ClickHouseMonitorSeriesReader {
    /// Creates a ClickHouse-backed monitor series reader targeting `client`.
    pub fn new(client: ClickHouseClient) -> Self {
        Self { client }
    }
}

#[async_trait]
impl MonitorSeriesReader for ClickHouseMonitorSeriesReader {
    async fn read_window_aggregate(
        &self,
        project_id: Uuid,
        monitor_id: Uuid,
        metric_name: &str,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
        step_scope: Option<&MonitorStepSeriesScope>,
        percentile: Option<f64>,
        extra_attributes: &[(String, String)],
    ) -> Result<WindowAggregate, String> {
        let where_clause = build_series_where(
            project_id,
            monitor_id,
            metric_name,
            window_start,
            window_end,
            step_scope,
            extra_attributes,
        );
        let q = percentile
            .map(|p| (p / 100.0).clamp(0.001, 0.999))
            .unwrap_or(0.95);
        let sql = format!(
            "SELECT count() AS cnt, \
                    avg(value) AS avgVal, \
                    sum(value) AS sumVal, \
                    min(value) AS minVal, \
                    max(value) AS maxVal, \
                    quantile({q:.4})(value) AS pctVal, \
                    toUnixTimestamp64Milli(min(time)) AS minMs, \
                    toUnixTimestamp64Milli(max(time)) AS maxMs \
             FROM {MONITOR_METRIC_TABLE} \
             WHERE {where_clause}"
        );
        let rows = self
            .client
            .query_json_rows::<Value>(&sql)
            .await
            .map_err(|e| e.to_string())?;
        let Some(row) = rows.first() else {
            return Ok(WindowAggregate::default());
        };
        let cnt = json_u64(row.get("cnt")).unwrap_or(0);
        if cnt == 0 {
            return Ok(WindowAggregate::default());
        }
        Ok(WindowAggregate {
            sample_count: cnt,
            avg: json_f64(row.get("avgVal")),
            sum: json_f64(row.get("sumVal")),
            min: json_f64(row.get("minVal")),
            max: json_f64(row.get("maxVal")),
            percentile_value: json_f64(row.get("pctVal")),
            min_time: json_i64(row.get("minMs")).and_then(DateTime::from_timestamp_millis),
            max_time: json_i64(row.get("maxMs")).and_then(DateTime::from_timestamp_millis),
        })
    }

    async fn read_window_samples(
        &self,
        project_id: Uuid,
        monitor_id: Uuid,
        metric_name: &str,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
        step_scope: Option<&MonitorStepSeriesScope>,
        extra_attributes: &[(String, String)],
    ) -> Result<Vec<SeriesSample>, String> {
        let where_clause = build_series_where(
            project_id,
            monitor_id,
            metric_name,
            window_start,
            window_end,
            step_scope,
            extra_attributes,
        );
        let sql = format!(
            "SELECT toUnixTimestamp64Milli(time) AS tsMs, \
                    value, \
                    attributes['{PROBE_ID_ATTRIBUTE}'] AS probeId \
             FROM {MONITOR_METRIC_TABLE} \
             WHERE {where_clause} \
             ORDER BY time ASC \
             LIMIT {MAX_WINDOW_ROWS}"
        );
        let rows = self
            .client
            .query_json_rows::<Value>(&sql)
            .await
            .map_err(|e| e.to_string())?;
        let mut samples = Vec::with_capacity(rows.len());
        for row in rows {
            let (Some(ts_ms), Some(val)) = (json_i64(row.get("tsMs")), json_f64(row.get("value")))
            else {
                continue;
            };
            let Some(time) = DateTime::from_timestamp_millis(ts_ms) else {
                continue;
            };
            let probe_id = row
                .get("probeId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            samples.push(SeriesSample {
                time,
                value: val,
                probe_id,
            });
        }
        Ok(samples)
    }

    async fn record_match_history(
        &self,
        project_id: Uuid,
        monitor_id: Uuid,
        probe_id: Option<Uuid>,
        step_id: Option<&str>,
        checks: &[(String, bool, DateTime<Utc>)],
    ) -> Result<(), String> {
        if checks.is_empty() {
            return Ok(());
        }
        let mut ndjson = String::new();
        for (filter_key, matched, at) in checks {
            let mut attrs = Map::new();
            attrs.insert(
                CRITERIA_FILTER_KEY_ATTRIBUTE.to_string(),
                Value::String(filter_key.clone()),
            );
            if let Some(pid) = probe_id {
                attrs.insert(
                    PROBE_ID_ATTRIBUTE.to_string(),
                    Value::String(pid.to_string()),
                );
            }
            if let Some(sid) = step_id.filter(|s| !s.is_empty()) {
                attrs.insert(
                    MONITOR_STEP_ID_ATTRIBUTE.to_string(),
                    Value::String(sid.to_string()),
                );
            }
            let retention = *at + ChronoDuration::days(MATCH_HISTORY_RETENTION_DAYS);
            let mut attr_keys: Vec<String> = attrs.keys().cloned().collect();
            attr_keys.sort();
            let row = json!({
                "_id": Uuid::now_v7().to_string(),
                "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
                "projectId": project_id.to_string(),
                "primaryEntityId": monitor_id.to_string(),
                "primaryEntityType": "Monitor",
                "name": CRITERIA_FILTER_MATCH_METRIC_NAME,
                "metricPointType": "Sum",
                "time": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
                "timeUnixNano": at.timestamp_nanos_opt().unwrap_or(0).max(0) as u64,
                "attributes": Value::Object(attrs),
                "attributeKeys": attr_keys,
                "monitorStepId": step_id.unwrap_or(""),
                "entityKeys": [format!("monitor:{monitor_id}")],
                "serviceEntityKey": "",
                "hostEntityKey": "",
                "k8sPodEntityKey": "",
                "k8sNodeEntityKey": "",
                "k8sClusterEntityKey": "",
                "containerEntityKey": "",
                "value": if *matched { 1.0 } else { 0.0 },
                "retentionDate": retention.format("%Y-%m-%d %H:%M:%S").to_string(),
            });
            ndjson.push_str(&row.to_string());
            ndjson.push('\n');
        }
        self.client
            .insert_json_each_row_bytes(MONITOR_METRIC_TABLE, ndjson.as_bytes())
            .await
            .map_err(|e| e.to_string())
    }

    async fn write_monitor_metrics(&self, points: &[MonitorMetricPoint]) -> Result<(), String> {
        if points.is_empty() {
            return Ok(());
        }
        let ndjson = serialize_metric_points_ndjson(points);
        if ndjson.is_empty() {
            return Ok(());
        }
        // Behind the check, which would wait for ClickHouse with its monitor held (#17211).
        self.client
            .insert_behind(MONITOR_METRIC_TABLE, ndjson.into_bytes())
            .await
            .map_err(|e| e.to_string())
    }
}

fn build_series_where(
    project_id: Uuid,
    monitor_id: Uuid,
    metric_name: &str,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
    step_scope: Option<&MonitorStepSeriesScope>,
    extra_attributes: &[(String, String)],
) -> String {
    let mut clauses = vec![
        format!("projectId = {}", ch_quote(&project_id.to_string())),
        format!("primaryEntityId = {}", ch_quote(&monitor_id.to_string())),
        format!("name = {}", ch_quote(metric_name)),
        format!("time >= {}", ch_ts(window_start)),
        format!("time <= {}", ch_ts(window_end)),
        "value IS NOT NULL".to_string(),
    ];
    if let Some(scope) = step_scope {
        let vals: Vec<String> = scope.step_values().into_iter().map(ch_quote).collect();
        clauses.push(format!("monitorStepId IN ({})", vals.join(", ")));
    }
    for (k, v) in extra_attributes {
        clauses.push(format!("attributes[{}] = {}", ch_quote(k), ch_quote(v)));
    }
    clauses.join(" AND ")
}

/// Computes the expected sampling interval in milliseconds from a monitor's
/// `monitoringInterval` cron, falling back to median sample gap or 60 seconds.
pub fn expected_interval_ms(
    monitoring_interval: Option<&str>,
    now: DateTime<Utc>,
    sample_times_ms: &[i64],
) -> i64 {
    if let Some(cron) = monitoring_interval.filter(|s| !s.trim().is_empty()) {
        if let Some(first) = next_execution(cron, now) {
            if let Some(second) = next_execution(cron, first) {
                let diff = (second - first).num_milliseconds();
                if diff > 0 {
                    return diff;
                }
            }
        }
    }
    if sample_times_ms.len() >= 2 {
        let mut gaps: Vec<i64> = sample_times_ms
            .windows(2)
            .map(|w| w[1] - w[0])
            .filter(|&g| g > 0)
            .collect();
        if !gaps.is_empty() {
            gaps.sort_unstable();
            return gaps[(gaps.len() - 1) / 2];
        }
    }
    60_000
}

/// Outcome of checking whether a window's samples cover `[window_start, window_end]`
/// (`WindowCoverage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowCoverageCheck {
    pub is_covered: bool,
    pub reason: Option<String>,
}

/// Checks whether sorted sample timestamps cover `[window_start_ms, window_end_ms]`
/// with allowed gap `GAP_IN_CHECKS_FACTOR * interval_ms` (`WindowCoverage.check`).
pub fn check_window_coverage(
    window_start_ms: i64,
    window_end_ms: i64,
    sorted_times_ms: &[i64],
    interval_ms: i64,
) -> WindowCoverageCheck {
    if sorted_times_ms.is_empty() {
        return WindowCoverageCheck {
            is_covered: false,
            reason: Some("No checks recorded in the evaluation window.".to_string()),
        };
    }
    let allowed_gap_ms = ((interval_ms.max(1000) as f64) * GAP_IN_CHECKS_FACTOR).round() as i64;
    let first = sorted_times_ms[0];
    let last = sorted_times_ms[sorted_times_ms.len() - 1];

    if window_end_ms - last > allowed_gap_ms {
        return WindowCoverageCheck {
            is_covered: false,
            reason: Some("The newest check in the window is stale.".to_string()),
        };
    }
    if first - window_start_ms > allowed_gap_ms {
        return WindowCoverageCheck {
            is_covered: false,
            reason: Some("The evaluation window is still filling up.".to_string()),
        };
    }
    for pair in sorted_times_ms.windows(2) {
        if pair[1] - pair[0] > allowed_gap_ms {
            return WindowCoverageCheck {
                is_covered: false,
                reason: Some("There is a gap in checks within the evaluation window.".to_string()),
            };
        }
    }
    WindowCoverageCheck {
        is_covered: true,
        reason: None,
    }
}

/// Distinguishes whether an over-time evaluation judged actual series samples (`Data`),
/// hit an empty/uncovered window (`NoData`), or encountered a backend query failure (`Error`)
/// so callers like Server `Is Online` can exempt themselves from `NoDataPolicy::Ignore`
/// without confusing ClickHouse errors for healthy no-data windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverTimeOutcome {
    /// Window had sufficient data and produced this match result (`Some(finding)` or `None`).
    Data(Option<String>),
    /// Window had no data (or insufficient coverage/samples); payload is the `NoDataPolicy` result.
    NoData(Option<String>),
    /// Reading historical series from the backing store (e.g. ClickHouse) failed.
    Error(String),
}

impl OverTimeOutcome {
    /// Collapses the outcome into the finding string (`Some` if met, `None` if not met or errored).
    pub fn into_option(self) -> Option<String> {
        match self {
            Self::Data(v) | Self::NoData(v) => v,
            Self::Error(_) => None,
        }
    }
}

/// Evaluates an `evaluateOverTime` criteria filter against ClickHouse monitor series
/// (`EvaluateOverTime.ts`), handling `Average`, `Sum`, `Maximum Value`, `Minimum Value`,
/// `Percentile`, `All Values`, `Any Value`, `Count`, `Percentage`, `Status Changes`,
/// `Previous Check`, and `NoDataPolicy` (`Ignore`, `Trigger`, `Treat As Zero`).
#[allow(clippy::too_many_arguments)]
pub async fn evaluate_over_time_filter(
    reader: &dyn MonitorSeriesReader,
    project_id: Uuid,
    monitor_id: Uuid,
    filter: &Map<String, Value>,
    monitoring_interval: Option<&str>,
    step_scope: Option<&MonitorStepSeriesScope>,
    now: DateTime<Utc>,
) -> Option<String> {
    evaluate_over_time_filter_detailed(
        reader,
        project_id,
        monitor_id,
        filter,
        monitoring_interval,
        step_scope,
        &[],
        now,
    )
    .await
    .into_option()
}

/// Evaluates an `evaluateOverTime` criteria filter with optional `extra_attributes`
/// (such as `("diskPath", "/mnt/data")`) and reports whether actual data was read.
#[allow(clippy::too_many_arguments)]
pub async fn evaluate_over_time_filter_detailed(
    reader: &dyn MonitorSeriesReader,
    project_id: Uuid,
    monitor_id: Uuid,
    filter: &Map<String, Value>,
    monitoring_interval: Option<&str>,
    step_scope: Option<&MonitorStepSeriesScope>,
    extra_attributes: &[(String, String)],
    now: DateTime<Utc>,
) -> OverTimeOutcome {
    let Some(check_on_str) = filter.get("checkOn").and_then(Value::as_str) else {
        return OverTimeOutcome::NoData(None);
    };
    let filter_type_str = filter
        .get("filterType")
        .and_then(Value::as_str)
        .unwrap_or("");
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
    let is_bool = is_boolean_series(check_on_str);
    let raw_type = opts
        .get("evaluateOverTimeType")
        .and_then(Value::as_str)
        .unwrap_or("All Values");
    let effective_type = if is_bool
        && matches!(
            raw_type,
            "Average" | "Sum" | "Maximum Value" | "Minimum Value" | "Percentile"
        ) {
        "All Values"
    } else {
        raw_type
    };
    let no_data_policy = opts
        .get("onNoDataPolicy")
        .and_then(Value::as_str)
        .unwrap_or("Ignore");

    let window_start = now - ChronoDuration::minutes(window_minutes);
    let threshold = convert_to_number(filter.get("value"));
    // For Expires In Hours over the SSL days series, convert stored days to hours.
    let scale = if check_on_str == check_on::EXPIRES_IN_HOURS {
        24.0
    } else {
        1.0
    };

    match effective_type {
        "Average" | "Sum" | "Maximum Value" | "Minimum Value" | "Percentile" => {
            let pct = (effective_type == "Percentile").then(|| {
                convert_to_number(opts.get("percentile"))
                    .filter(|p| *p > 0.0 && *p < 100.0)
                    .unwrap_or(DEFAULT_PERCENTILE)
            });
            let agg = match reader
                .read_window_aggregate(
                    project_id,
                    monitor_id,
                    &metric_name,
                    window_start,
                    now,
                    step_scope,
                    pct,
                    extra_attributes,
                )
                .await
            {
                Ok(a) => a,
                Err(err) => {
                    tracing::warn!(
                        project_id = %project_id,
                        monitor_id = %monitor_id,
                        metric_name = %metric_name,
                        evaluate_over_time_type = %effective_type,
                        error = %err,
                        "evaluate_over_time aggregate ClickHouse query failed"
                    );
                    return OverTimeOutcome::Error(err);
                }
            };
            if agg.sample_count == 0 {
                return OverTimeOutcome::NoData(apply_no_data_policy(
                    no_data_policy,
                    check_on_str,
                    filter_type_str,
                    threshold,
                    is_bool,
                    window_minutes,
                    "No samples in window.",
                ));
            }
            let raw_val = match effective_type {
                "Average" => agg.avg,
                "Sum" => agg.sum,
                "Maximum Value" => agg.max,
                "Minimum Value" => agg.min,
                "Percentile" => agg.percentile_value,
                _ => agg.avg,
            }
            .map(|v| v * scale);
            OverTimeOutcome::Data(compare_over_time_scalar(
                check_on_str,
                raw_val,
                threshold,
                filter_type_str,
                effective_type,
                window_minutes,
            ))
        }
        "All Values" | "Any Value" => {
            let samples = match reader
                .read_window_samples(
                    project_id,
                    monitor_id,
                    &metric_name,
                    window_start,
                    now,
                    step_scope,
                    extra_attributes,
                )
                .await
            {
                Ok(s) => s,
                Err(err) => {
                    tracing::warn!(
                        project_id = %project_id,
                        monitor_id = %monitor_id,
                        metric_name = %metric_name,
                        evaluate_over_time_type = %effective_type,
                        error = %err,
                        "evaluate_over_time sample ClickHouse query failed"
                    );
                    return OverTimeOutcome::Error(err);
                }
            };
            if samples.is_empty() {
                return OverTimeOutcome::NoData(apply_no_data_policy(
                    no_data_policy,
                    check_on_str,
                    filter_type_str,
                    threshold,
                    is_bool,
                    window_minutes,
                    "No samples in window.",
                ));
            }
            if effective_type == "All Values" {
                let times: Vec<i64> = samples.iter().map(|s| s.time.timestamp_millis()).collect();
                let iv = expected_interval_ms(monitoring_interval, now, &times);
                let coverage = check_window_coverage(
                    window_start.timestamp_millis(),
                    now.timestamp_millis(),
                    &times,
                    iv,
                );
                if !coverage.is_covered {
                    return OverTimeOutcome::NoData(apply_no_data_policy(
                        no_data_policy,
                        check_on_str,
                        filter_type_str,
                        threshold,
                        is_bool,
                        window_minutes,
                        coverage
                            .reason
                            .as_deref()
                            .unwrap_or("Insufficient coverage."),
                    ));
                }
                let all_match = samples.iter().all(|s| {
                    sample_matches_condition(s.value * scale, is_bool, filter_type_str, threshold)
                });
                OverTimeOutcome::Data(all_match.then(|| {
                    format!(
                        "All {check_on_str} checks ({} checks) met the condition over the last {window_minutes} minutes.",
                        samples.len()
                    )
                }))
            } else {
                let any_match = samples.iter().any(|s| {
                    sample_matches_condition(s.value * scale, is_bool, filter_type_str, threshold)
                });
                OverTimeOutcome::Data(any_match.then(|| {
                    format!(
                        "At least one {check_on_str} check met the condition over the last {window_minutes} minutes."
                    )
                }))
            }
        }
        "Count" | "Percentage" | "Status Changes" => {
            evaluate_over_time_counted(
                reader,
                project_id,
                monitor_id,
                &metric_name,
                window_start,
                now,
                step_scope,
                extra_attributes,
                opts,
                effective_type,
                check_on_str,
                filter_type_str,
                threshold,
                is_bool,
                scale,
                no_data_policy,
                window_minutes,
            )
            .await
        }
        "Previous Check" => {
            evaluate_over_time_previous_check(
                reader,
                project_id,
                monitor_id,
                &metric_name,
                window_start,
                now,
                step_scope,
                extra_attributes,
                opts,
                check_on_str,
                filter_type_str,
                threshold,
                is_bool,
                scale,
                no_data_policy,
                window_minutes,
            )
            .await
        }
        _ => OverTimeOutcome::NoData(None),
    }
}

#[allow(clippy::too_many_arguments)]
async fn evaluate_over_time_counted(
    reader: &dyn MonitorSeriesReader,
    project_id: Uuid,
    monitor_id: Uuid,
    metric_name: &str,
    window_start: DateTime<Utc>,
    now: DateTime<Utc>,
    step_scope: Option<&MonitorStepSeriesScope>,
    extra_attributes: &[(String, String)],
    opts: &Map<String, Value>,
    effective_type: &str,
    check_on_str: &str,
    filter_type_str: &str,
    threshold: Option<f64>,
    is_bool: bool,
    scale: f64,
    no_data_policy: &str,
    window_minutes: i64,
) -> OverTimeOutcome {
    let samples = match reader
        .read_window_samples(
            project_id,
            monitor_id,
            metric_name,
            window_start,
            now,
            step_scope,
            extra_attributes,
        )
        .await
    {
        Ok(s) => s,
        Err(err) => {
            tracing::warn!(
                project_id = %project_id,
                monitor_id = %monitor_id,
                metric_name = %metric_name,
                evaluate_over_time_type = %effective_type,
                error = %err,
                "evaluate_over_time counted ClickHouse query failed"
            );
            return OverTimeOutcome::Error(err);
        }
    };
    if samples.is_empty() {
        return OverTimeOutcome::NoData(apply_no_data_policy(
            no_data_policy,
            check_on_str,
            filter_type_str,
            threshold,
            is_bool,
            window_minutes,
            "No samples in window.",
        ));
    }
    let count_ft = opts
        .get("countFilterType")
        .and_then(Value::as_str)
        .unwrap_or(filter_type::GREATER_THAN);
    let count_threshold = convert_to_number(opts.get("countValue")).unwrap_or(0.0);

    let measured: f64 = match effective_type {
        "Count" => samples
            .iter()
            .filter(|s| {
                sample_matches_condition(s.value * scale, is_bool, filter_type_str, threshold)
            })
            .count() as f64,
        "Percentage" => {
            let matching = samples
                .iter()
                .filter(|s| {
                    sample_matches_condition(s.value * scale, is_bool, filter_type_str, threshold)
                })
                .count() as f64;
            (matching / samples.len() as f64) * 100.0
        }
        _ => {
            let mut transitions = 0u64;
            let mut prev: Option<bool> = None;
            for s in &samples {
                let cur =
                    sample_matches_condition(s.value * scale, is_bool, filter_type_str, threshold);
                if let Some(p) = prev {
                    if p != cur {
                        transitions += 1;
                    }
                }
                prev = Some(cur);
            }
            transitions as f64
        }
    };

    OverTimeOutcome::Data(compare_numeric_op(measured, count_threshold, count_ft).then(|| {
        format!(
            "{effective_type} of {check_on_str} over the last {window_minutes} minutes was {} (threshold: {}).",
            format_value(measured),
            format_value(count_threshold)
        )
    }))
}

#[allow(clippy::too_many_arguments)]
async fn evaluate_over_time_previous_check(
    reader: &dyn MonitorSeriesReader,
    project_id: Uuid,
    monitor_id: Uuid,
    metric_name: &str,
    window_start: DateTime<Utc>,
    now: DateTime<Utc>,
    step_scope: Option<&MonitorStepSeriesScope>,
    extra_attributes: &[(String, String)],
    opts: &Map<String, Value>,
    check_on_str: &str,
    filter_type_str: &str,
    threshold: Option<f64>,
    is_bool: bool,
    scale: f64,
    no_data_policy: &str,
    window_minutes: i64,
) -> OverTimeOutcome {
    let samples = match reader
        .read_window_samples(
            project_id,
            monitor_id,
            metric_name,
            window_start,
            now,
            step_scope,
            extra_attributes,
        )
        .await
    {
        Ok(s) => s,
        Err(err) => {
            tracing::warn!(
                project_id = %project_id,
                monitor_id = %monitor_id,
                metric_name = %metric_name,
                evaluate_over_time_type = "Previous Check",
                error = %err,
                "evaluate_over_time previous-check ClickHouse query failed"
            );
            return OverTimeOutcome::Error(err);
        }
    };
    let has_node_change = opts.contains_key("changeType") || opts.contains_key("changeValue");
    let is_percentage = if has_node_change {
        opts.get("changeType")
            .and_then(Value::as_str)
            .is_some_and(|s| s.eq_ignore_ascii_case("Percentage"))
    } else {
        opts.get("compareAsPercent") == Some(&Value::Bool(true))
    };
    let change_value = if has_node_change {
        convert_to_number(opts.get("changeValue"))
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(0.0)
    } else {
        threshold.unwrap_or(0.0).abs()
    };

    let (prev, curr) = if samples.len() >= 2 {
        (
            samples[samples.len() - 2].value * scale,
            samples[samples.len() - 1].value * scale,
        )
    } else if samples.len() == 1 && no_data_policy == "Treat As Zero" {
        (0.0, samples[0].value * scale)
    } else {
        return OverTimeOutcome::NoData(apply_no_data_policy(
            no_data_policy,
            check_on_str,
            filter_type_str,
            threshold,
            is_bool,
            window_minutes,
            "Fewer than two checks in window.",
        ));
    };

    if is_bool {
        let cur_m = sample_matches_condition(curr, true, filter_type_str, None);
        let prev_m = sample_matches_condition(prev, true, filter_type_str, None);
        return OverTimeOutcome::Data((cur_m && !prev_m).then(|| {
            format!("{check_on_str} changed to {filter_type_str} compared to the previous check.")
        }));
    }

    if !has_node_change && threshold.is_some() {
        let delta = curr - prev;
        let cmp_val = if is_percentage && prev != 0.0 {
            (delta / prev.abs()) * 100.0
        } else {
            delta
        };
        let Some(th) = threshold else {
            return OverTimeOutcome::Data(None);
        };
        return OverTimeOutcome::Data(compare_numeric_op(cmp_val, th, filter_type_str).then(
            || {
                format!(
                    "{check_on_str} changed by {} compared to the previous check (threshold: {}).",
                    format_value(cmp_val),
                    format_value(th)
                )
            },
        ));
    }

    let matched = match filter_type_str {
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
                filter_type_str,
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
                match filter_type_str {
                    filter_type::GREATER_THAN_OR_EQUAL_TO => filter_type::GREATER_THAN,
                    filter_type::LESS_THAN_OR_EQUAL_TO => filter_type::LESS_THAN,
                    other => other,
                }
            } else {
                filter_type_str
            };
            compare_numeric_op(curr, eff_threshold, eff_ft)
        }
        _ => false,
    };
    OverTimeOutcome::Data(matched.then(|| {
        let unit = if is_percentage { "%" } else { "" };
        format!(
            "{check_on_str} is {} vs previous check {} ({filter_type_str} by {}{unit}).",
            format_value(curr),
            format_value(prev),
            format_value(change_value)
        )
    }))
}

fn apply_no_data_policy(
    policy: &str,
    check_on_str: &str,
    filter_type_str: &str,
    threshold: Option<f64>,
    is_bool: bool,
    window_minutes: i64,
    reason: &str,
) -> Option<String> {
    match policy {
        "Trigger" => Some(
            format!("{check_on_str} has no data over the last {window_minutes} minutes. {reason}")
                .trim()
                .to_string(),
        ),
        "Treat As Zero" => {
            if is_bool {
                (filter_type_str == filter_type::FALSE).then(|| {
                    format!("{check_on_str} is false (treated as zero/false due to no data).")
                })
            } else {
                let th = threshold?;
                compare_numeric_op(0.0, th, filter_type_str).then(|| {
                    format!(
                        "{check_on_str} was 0 (treated as zero due to no data), meeting the {} threshold.",
                        format_value(th)
                    )
                })
            }
        }
        _ => None,
    }
}

fn sample_matches_condition(
    value: f64,
    is_bool: bool,
    filter_type_str: &str,
    threshold: Option<f64>,
) -> bool {
    if is_bool {
        let b = value != 0.0;
        return match filter_type_str {
            filter_type::TRUE => b,
            filter_type::FALSE => !b,
            _ => false,
        };
    }
    let Some(th) = threshold else {
        return false;
    };
    compare_numeric_op(value, th, filter_type_str)
}

fn compare_numeric_op(value: f64, threshold: f64, ft: &str) -> bool {
    if !value.is_finite() || !threshold.is_finite() {
        return false;
    }
    match ft {
        filter_type::GREATER_THAN => value > threshold,
        filter_type::GREATER_THAN_OR_EQUAL_TO => value >= threshold,
        filter_type::LESS_THAN => value < threshold,
        filter_type::LESS_THAN_OR_EQUAL_TO => value <= threshold,
        filter_type::EQUAL_TO => (value - threshold).abs() < f64::EPSILON,
        filter_type::NOT_EQUAL_TO => (value - threshold).abs() >= f64::EPSILON,
        _ => false,
    }
}

fn compare_over_time_scalar(
    check_on_str: &str,
    value: Option<f64>,
    threshold: Option<f64>,
    ft: &str,
    agg_type: &str,
    window_minutes: i64,
) -> Option<String> {
    let val = value.filter(|v| v.is_finite())?;
    let th = threshold.filter(|t| t.is_finite())?;
    let phrase = match ft {
        filter_type::GREATER_THAN if val > th => "above the",
        filter_type::GREATER_THAN_OR_EQUAL_TO if val >= th => "at or above the",
        filter_type::LESS_THAN if val < th => "below the",
        filter_type::LESS_THAN_OR_EQUAL_TO if val <= th => "at or below the",
        filter_type::EQUAL_TO if (val - th).abs() < f64::EPSILON => "equal to the",
        filter_type::NOT_EQUAL_TO if (val - th).abs() >= f64::EPSILON => "different from the",
        _ => return None,
    };
    Some(format!(
        "{agg_type} of {check_on_str} over the last {window_minutes} minutes was {}, {phrase} {} threshold.",
        format_value(val),
        format_value(th)
    ))
}

fn format_value(value: f64) -> String {
    if value.fract() == 0.0 {
        return js_number(value);
    }
    format!("{value:.2}")
        .parse::<f64>()
        .map(js_number)
        .unwrap_or_default()
}

// ============================================================================
// CriteriaFilterMatchHistory (body/header/JS/timeout over-time windows)
// ============================================================================

/// Computes the deterministic 32-char SHA-256 hex key for a match-history filter
/// (`CriteriaFilterMatchHistory.getFilterKey`).
pub fn match_history_filter_key(monitor_step_id: &str, filter: &Map<String, Value>) -> String {
    let mut cleaned = BTreeMap::new();
    for (k, v) in filter {
        if matches!(
            k.as_str(),
            "evaluateOverTime" | "evaluateOverTimeOptions" | "metricCriteriaContext"
        ) {
            continue;
        }
        if let Some(norm) = normalize_for_key(v) {
            cleaned.insert(k.clone(), norm);
        }
    }
    let payload = json!({
        "filter": cleaned,
        "monitorStepId": monitor_step_id,
    });
    let canonical = canonical_json(&payload);
    let digest = Sha256::digest(canonical.as_bytes());
    let mut hex = String::with_capacity(32);
    for b in &digest[..16] {
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

fn normalize_for_key(value: &Value) -> Option<Value> {
    match value {
        Value::Null => None,
        Value::Array(items) => {
            let list: Vec<Value> = items.iter().filter_map(normalize_for_key).collect();
            (!list.is_empty()).then_some(Value::Array(list))
        }
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                if let Some(nv) = normalize_for_key(v) {
                    out.insert(k.clone(), nv);
                }
            }
            (!out.is_empty()).then_some(Value::Object(out))
        }
        Value::String(s) => (!s.is_empty()).then(|| Value::String(s.clone())),
        Value::Bool(b) => Some(Value::String(b.to_string())),
        Value::Number(n) => Some(Value::String(n.to_string())),
    }
}

fn canonical_json(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|k| {
                    let v = map.get(k).unwrap_or(&Value::Null);
                    format!(
                        "{}:{}",
                        serde_json::to_string(k).unwrap_or_default(),
                        canonical_json(v)
                    )
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", parts.join(","))
        }
        other => other.to_string(),
    }
}

/// Evaluates a match-history filter (`All Values` / `Any Value` over N minutes)
/// using this check's instantaneous `current_matched` plus prior rows read from
/// `MonitorSeriesReader` (`CriteriaFilterMatchHistory.judgeWindow`).
#[allow(clippy::too_many_arguments)]
pub async fn judge_match_history_window(
    reader: &dyn MonitorSeriesReader,
    project_id: Uuid,
    monitor_id: Uuid,
    probe_id: Option<Uuid>,
    filter_key: &str,
    filter: &Map<String, Value>,
    current_matched: bool,
    monitoring_interval: Option<&str>,
    now: DateTime<Utc>,
) -> Option<String> {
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
    let is_any_value = opts
        .get("evaluateOverTimeType")
        .and_then(Value::as_str)
        .is_some_and(|t| t == "Any Value");

    // Fast short-circuit matching Node (`judgeWindow`):
    // Any Value + current matched -> immediate match, zero ClickHouse read!
    if is_any_value && current_matched {
        return Some(format!(
            "{check_on_str} matched on this check (Any Value over the last {window_name})."
        ));
    }
    // All Values + current NOT matched -> immediate non-match, zero ClickHouse read!
    if !is_any_value && !current_matched {
        return None;
    }

    let window_ms = window_minutes * 60_000;
    let interval_ms = expected_interval_ms(monitoring_interval, now, &[]);
    let look_back_ms = ((interval_ms as f64) * GAP_IN_CHECKS_FACTOR * 2.0).round() as i64;
    let read_from =
        DateTime::from_timestamp_millis(now.timestamp_millis() - window_ms - look_back_ms)
            .unwrap_or(now - ChronoDuration::minutes(window_minutes * 2));

    let extra = vec![(
        CRITERIA_FILTER_KEY_ATTRIBUTE.to_string(),
        filter_key.to_string(),
    )];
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
    let mut checks: Vec<(i64, bool)> = history
        .into_iter()
        .filter(|s| match (&probe_str, &s.probe_id) {
            (Some(want), Some(have)) => want.eq_ignore_ascii_case(have),
            (Some(_), None) => false,
            (None, _) => true,
        })
        .map(|s| (s.time.timestamp_millis(), s.value >= 0.5))
        .collect();
    checks.push((now.timestamp_millis(), current_matched));
    checks.sort_by_key(|&(ts, _)| ts);

    let window_start_ms = now.timestamp_millis() - window_ms;
    if is_any_value {
        let matched_in_window = checks.iter().any(|&(ts, m)| ts >= window_start_ms && m);
        return matched_in_window
            .then(|| format!("{check_on_str} matched within the last {window_name} (Any Value)."));
    }

    // All Values: walk backwards from newest check while matched and without gaps > 2.5 * interval.
    let allowed_gap_ms = ((interval_ms as f64) * GAP_IN_CHECKS_FACTOR).round() as i64;
    let mut run_start = now.timestamp_millis();
    let mut run_count = 0usize;
    let mut prev_ts = now.timestamp_millis();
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

    // A single check never lasts a window; matching run must reach back to window start (within allowed gap).
    if run_count >= 2 && run_start <= window_start_ms + allowed_gap_ms {
        Some(format!(
            "{check_on_str} matched on all {run_count} checks over the last {window_name}."
        ))
    } else {
        None
    }
}

// ============================================================================
// CriteriaInEffect & CriteriaRecovery
// ============================================================================

/// Held criteria message matching Node's `CriteriaRecovery.HELD_MESSAGE`.
pub const CRITERIA_HELD_MESSAGE: &str =
    "Still in effect: its filters no longer match, but its recovery condition is not met yet.";
/// Recovered criteria message matching Node's `CriteriaRecovery.RECOVERED_MESSAGE`.
pub const CRITERIA_RECOVERED_MESSAGE: &str =
    "Its filters no longer match, and its recovery condition is met, so it no longer acts.";

/// Tracks which criteria are currently in effect for a monitor (`CriteriaInEffect.ts`):
/// - For a criteria that opens incidents or alerts: whether an unresolved incident or
///   alert with `createdCriteriaId == criteria.id` is currently open.
/// - For a status-only criteria: whether `monitor.currentMonitorStatusId == criteria.monitorStatusId`.
#[derive(Debug, Clone, Default)]
pub struct CriteriaInEffect {
    current_status_id: Option<String>,
    open_criteria_ids: HashSet<String>,
    open_series_criteria: HashSet<(String, String)>,
}

impl CriteriaInEffect {
    /// Creates an in-memory `CriteriaInEffect` state (used in unit tests or preloaded paths).
    pub fn from_open(
        current_status_id: Option<String>,
        open_criteria_ids: impl IntoIterator<Item = String>,
    ) -> Self {
        Self {
            current_status_id,
            open_criteria_ids: open_criteria_ids.into_iter().collect(),
            open_series_criteria: HashSet::new(),
        }
    }

    /// Creates an in-memory `CriteriaInEffect` state including per-series open pairs.
    pub fn from_open_with_series(
        current_status_id: Option<String>,
        open_criteria_ids: impl IntoIterator<Item = String>,
        open_series_criteria: impl IntoIterator<Item = (String, String)>,
    ) -> Self {
        Self {
            current_status_id,
            open_criteria_ids: open_criteria_ids.into_iter().collect(),
            open_series_criteria: open_series_criteria.into_iter().collect(),
        }
    }

    /// Loads open incidents & alerts for `monitor_id` from PostgreSQL (`CriteriaInEffect.forMonitor`).
    pub async fn load_for_monitor(
        pool: &PgPool,
        project_id: Uuid,
        monitor_id: Uuid,
        current_status_id: Option<String>,
    ) -> Result<Self, sqlx::Error> {
        let mut open_ids: HashSet<String> = HashSet::new();
        let mut open_series: HashSet<(String, String)> = HashSet::new();

        // Unresolved alerts created by a criteria on this monitor.
        let alert_rows = sqlx::query(
            r#"SELECT a."createdCriteriaId", a."seriesFingerprint"
               FROM "Alert" a
               LEFT JOIN "AlertState" s ON s."_id" = a."currentAlertStateId"
               WHERE a."projectId" = $1
                 AND a."monitorId" = $2
                 AND a."deletedAt" IS NULL
                 AND a."createdCriteriaId" IS NOT NULL
                 AND COALESCE(s."isResolvedState", false) = false"#,
        )
        .bind(project_id)
        .bind(monitor_id)
        .fetch_all(pool)
        .await?;
        for row in alert_rows {
            if let Some(cid) = row.try_get::<Option<String>, _>("createdCriteriaId")? {
                if !cid.is_empty() {
                    if let Some(fp) = row
                        .try_get::<Option<String>, _>("seriesFingerprint")?
                        .filter(|s| !s.is_empty())
                    {
                        open_series.insert((cid.clone(), fp));
                    }
                    open_ids.insert(cid);
                }
            }
        }

        // Unresolved incidents created by a criteria referencing this monitor.
        let incident_rows = sqlx::query(
            r#"SELECT i."createdCriteriaId", i."seriesFingerprint"
               FROM "Incident" i
               INNER JOIN "IncidentMonitor" im ON im."incidentId" = i."_id"
               LEFT JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
               WHERE i."projectId" = $1
                 AND im."monitorId" = $2
                 AND i."deletedAt" IS NULL
                 AND i."createdCriteriaId" IS NOT NULL
                 AND COALESCE(s."isResolvedState", false) = false"#,
        )
        .bind(project_id)
        .bind(monitor_id)
        .fetch_all(pool)
        .await?;
        for row in incident_rows {
            if let Some(cid) = row.try_get::<Option<String>, _>("createdCriteriaId")? {
                if !cid.is_empty() {
                    if let Some(fp) = row
                        .try_get::<Option<String>, _>("seriesFingerprint")?
                        .filter(|s| !s.is_empty())
                    {
                        open_series.insert((cid.clone(), fp));
                    }
                    open_ids.insert(cid);
                }
            }
        }

        Ok(Self {
            current_status_id,
            open_criteria_ids: open_ids,
            open_series_criteria: open_series,
        })
    }

    /// Returns `true` if `criteria` is currently in effect (`CriteriaInEffect.isInEffect`).
    pub fn is_in_effect(&self, criteria: &Map<String, Value>) -> bool {
        let Some(cid) = stored_id(criteria.get("id")) else {
            return false;
        };
        let opens_records =
            truthy(criteria.get("createIncidents")) || truthy(criteria.get("createAlerts"));
        if opens_records {
            return self.open_criteria_ids.contains(&cid);
        }
        if truthy(criteria.get("changeMonitorStatus")) {
            if let Some(target_status) = stored_id(criteria.get("monitorStatusId")) {
                return self
                    .current_status_id
                    .as_deref()
                    .is_some_and(|cur| cur.eq_ignore_ascii_case(&target_status));
            }
        }
        false
    }

    /// Returns `true` if `criteria` is currently in effect for a specific `series_fingerprint`.
    pub fn is_in_effect_for_series(
        &self,
        criteria: &Map<String, Value>,
        series_fingerprint: Option<&str>,
    ) -> bool {
        let Some(fp) = series_fingerprint
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != crate::grouping::WHOLE_MONITOR_FINGERPRINT)
        else {
            return self.is_in_effect(criteria);
        };
        let Some(cid) = stored_id(criteria.get("id")) else {
            return false;
        };
        let opens_records =
            truthy(criteria.get("createIncidents")) || truthy(criteria.get("createAlerts"));
        if opens_records {
            return self.open_series_criteria.contains(&(cid, fp.to_string()));
        }
        self.is_in_effect(criteria)
    }
}

/// Converts a criteria with `recoveryFilters` into an equivalent criteria object whose
/// `filters` are `recoveryFilters` and `filterCondition` is `recoveryFilterCondition`
/// (`CriteriaRecovery.toRecoveryCriteria`).
pub fn to_recovery_criteria(criteria: &Map<String, Value>) -> Map<String, Value> {
    let mut rec = criteria.clone();
    let rec_filters = criteria
        .get("recoveryFilters")
        .cloned()
        .unwrap_or_else(|| Value::Array(Vec::new()));
    let rec_cond = criteria
        .get("recoveryFilterCondition")
        .and_then(Value::as_str)
        .unwrap_or("All");
    rec.insert("filters".to_string(), rec_filters);
    rec.insert(
        "filterCondition".to_string(),
        Value::String(rec_cond.to_string()),
    );
    rec.remove("recoveryFilters");
    rec.remove("recoveryFilterCondition");
    rec
}

/// Formats the root cause and summary message when a criteria stays held because its
/// recovery condition has not been met yet (`CriteriaRecovery.describeHeld`).
pub fn describe_recovery_held(
    recovery_result: &MonitorEvaluationCriteriaResult,
) -> (String, String) {
    let findings: Vec<&str> = recovery_result
        .filters
        .iter()
        .map(|f| f.message.as_str())
        .filter(|m| !m.is_empty())
        .collect();
    let md_items: Vec<MarkdownText> = findings
        .iter()
        .map(|f| FeedMarkdown::template(&["\n- Recovery condition: ", ""], &[MarkdownArg::Text(f)]))
        .collect();
    let md_args: Vec<MarkdownArg<'_>> = md_items.iter().map(MarkdownArg::Markdown).collect();
    let joined = FeedMarkdown::join(&md_args, "");
    let root_cause = FeedMarkdown::template(
        &[CRITERIA_HELD_MESSAGE, ""],
        &[MarkdownArg::Markdown(&joined)],
    )
    .into_string();

    let mut lines = vec![CRITERIA_HELD_MESSAGE.to_string()];
    for f in findings {
        lines.push(format!("- Recovery condition: {f}"));
    }
    (root_cause, lines.join("\n"))
}

/// Formats the summary message when a held criteria's recovery condition IS met
/// (`CriteriaRecovery.describeRecovered`).
pub fn describe_recovered(recovery_result: &MonitorEvaluationCriteriaResult) -> String {
    let mut lines = vec![CRITERIA_RECOVERED_MESSAGE.to_string()];
    for f in &recovery_result.filters {
        if !f.message.is_empty() {
            lines.push(format!("- Recovery condition: {}", f.message));
        }
    }
    lines.join("\n")
}

type InMemorySeriesEntry = (SeriesSample, HashMap<String, String>);
type InMemorySeriesMap = HashMap<(Uuid, String), Vec<InMemorySeriesEntry>>;

/// In-memory [`MonitorSeriesReader`] useful for unit tests and deterministic simulations.
#[derive(Debug, Default, Clone)]
pub struct InMemoryMonitorSeriesReader {
    samples: std::sync::Arc<parking_lot::Mutex<InMemorySeriesMap>>,
}

impl InMemoryMonitorSeriesReader {
    /// Creates an empty in-memory series store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts a series sample for `(monitor_id, metric_name)` with optional attributes.
    pub fn push(
        &self,
        monitor_id: Uuid,
        metric_name: impl Into<String>,
        sample: SeriesSample,
        attributes: HashMap<String, String>,
    ) {
        self.samples
            .lock()
            .entry((monitor_id, metric_name.into()))
            .or_default()
            .push((sample, attributes));
    }
}

#[async_trait]
impl MonitorSeriesReader for InMemoryMonitorSeriesReader {
    async fn read_window_aggregate(
        &self,
        project_id: Uuid,
        monitor_id: Uuid,
        metric_name: &str,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
        step_scope: Option<&MonitorStepSeriesScope>,
        percentile: Option<f64>,
        extra_attributes: &[(String, String)],
    ) -> Result<WindowAggregate, String> {
        let samples = self
            .read_window_samples(
                project_id,
                monitor_id,
                metric_name,
                window_start,
                window_end,
                step_scope,
                extra_attributes,
            )
            .await?;
        if samples.is_empty() {
            return Ok(WindowAggregate::default());
        }
        let mut vals: Vec<f64> = samples.iter().map(|s| s.value).collect();
        vals.sort_by(|a, b| a.total_cmp(b));
        let sum: f64 = vals.iter().sum();
        let cnt = vals.len() as u64;
        let pct_p = percentile.unwrap_or(DEFAULT_PERCENTILE).clamp(0.1, 99.9);
        let pct_idx = ((pct_p / 100.0) * (vals.len().saturating_sub(1) as f64)).round() as usize;
        Ok(WindowAggregate {
            sample_count: cnt,
            avg: Some(sum / cnt as f64),
            sum: Some(sum),
            min: vals.first().copied(),
            max: vals.last().copied(),
            percentile_value: vals.get(pct_idx.min(vals.len() - 1)).copied(),
            min_time: samples.first().map(|s| s.time),
            max_time: samples.last().map(|s| s.time),
        })
    }

    async fn read_window_samples(
        &self,
        _project_id: Uuid,
        monitor_id: Uuid,
        metric_name: &str,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
        step_scope: Option<&MonitorStepSeriesScope>,
        extra_attributes: &[(String, String)],
    ) -> Result<Vec<SeriesSample>, String> {
        let guard = self.samples.lock();
        let Some(entries) = guard.get(&(monitor_id, metric_name.to_string())) else {
            return Ok(Vec::new());
        };
        let mut out: Vec<SeriesSample> = entries
            .iter()
            .filter(|(sample, attrs)| {
                if sample.time < window_start || sample.time > window_end {
                    return false;
                }
                if let Some(scope) = step_scope {
                    let row_step = attrs
                        .get(MONITOR_STEP_ID_ATTRIBUTE)
                        .map(String::as_str)
                        .unwrap_or("");
                    if !scope.step_values().contains(&row_step) {
                        return false;
                    }
                }
                extra_attributes
                    .iter()
                    .all(|(k, v)| attrs.get(k).map(String::as_str) == Some(v.as_str()))
            })
            .map(|(s, _)| s.clone())
            .collect();
        out.sort_by_key(|s| s.time);
        Ok(out)
    }

    async fn record_match_history(
        &self,
        _project_id: Uuid,
        monitor_id: Uuid,
        probe_id: Option<Uuid>,
        step_id: Option<&str>,
        checks: &[(String, bool, DateTime<Utc>)],
    ) -> Result<(), String> {
        let mut guard = self.samples.lock();
        let bucket = guard
            .entry((monitor_id, CRITERIA_FILTER_MATCH_METRIC_NAME.to_string()))
            .or_default();
        for (filter_key, matched, at) in checks {
            let mut attrs = HashMap::new();
            attrs.insert(
                CRITERIA_FILTER_KEY_ATTRIBUTE.to_string(),
                filter_key.clone(),
            );
            if let Some(pid) = probe_id {
                attrs.insert(PROBE_ID_ATTRIBUTE.to_string(), pid.to_string());
            }
            if let Some(sid) = step_id {
                attrs.insert(MONITOR_STEP_ID_ATTRIBUTE.to_string(), sid.to_string());
            }
            bucket.push((
                SeriesSample {
                    time: *at,
                    value: if *matched { 1.0 } else { 0.0 },
                    probe_id: probe_id.map(|p| p.to_string()),
                },
                attrs,
            ));
        }
        Ok(())
    }

    async fn write_monitor_metrics(&self, points: &[MonitorMetricPoint]) -> Result<(), String> {
        let mut guard = self.samples.lock();
        for pt in points {
            let mut attrs: HashMap<String, String> = pt
                .attributes
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            if let Some(ref sid) = pt.monitor_step_id {
                attrs.insert(MONITOR_STEP_ID_ATTRIBUTE.to_string(), sid.clone());
            }
            let probe_id = pt.attributes.get(PROBE_ID_ATTRIBUTE).cloned();
            guard
                .entry((pt.primary_entity_id, pt.name.clone()))
                .or_default()
                .push((
                    SeriesSample {
                        time: pt.time,
                        value: pt.value,
                        probe_id,
                    },
                    attrs,
                ));
        }
        Ok(())
    }
}

fn json_u64(v: Option<&Value>) -> Option<u64> {
    match v? {
        Value::Number(n) => n.as_u64().or_else(|| n.as_f64().map(|f| f as u64)),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

fn json_i64(v: Option<&Value>) -> Option<i64> {
    match v? {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn json_f64(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::criteria::{judge_step_async, AsyncJudgeContext, JudgedMonitor, NotJudged};

    #[tokio::test]
    async fn evaluates_over_time_average_all_values_and_windowed_expiry() {
        let reader = InMemoryMonitorSeriesReader::new();
        let project_id = Uuid::new_v4();
        let monitor_id = Uuid::new_v4();
        let now = Utc::now();

        for mins_ago in [4, 3, 2, 1, 0] {
            let mut attrs = HashMap::new();
            attrs.insert(MONITOR_STEP_ID_ATTRIBUTE.to_string(), "step-1".to_string());
            reader.push(
                monitor_id,
                "oneuptime.monitor.response.time",
                SeriesSample {
                    time: now - ChronoDuration::minutes(mins_ago),
                    value: 600.0 + (mins_ago as f64) * 10.0,
                    probe_id: None,
                },
                attrs.clone(),
            );
            reader.push(
                monitor_id,
                "oneuptime.monitor.ssl.certificate.expires.in.days",
                SeriesSample {
                    time: now - ChronoDuration::minutes(mins_ago),
                    value: 5.0,
                    probe_id: None,
                },
                attrs,
            );
        }

        let scope = MonitorStepSeriesScope {
            monitor_step_id: "step-1".to_string(),
            reads_rows_without_step: true,
        };
        let filter_avg = json!({
            "checkOn": "Response Time (in ms)",
            "filterType": "Greater Than",
            "value": 500,
            "evaluateOverTime": true,
            "evaluateOverTimeOptions": {
                "timeValueInMinutes": 5,
                "evaluateOverTimeType": "Average"
            }
        });
        let avg_res = evaluate_over_time_filter(
            &reader,
            project_id,
            monitor_id,
            filter_avg.as_object().unwrap_or(&Map::new()),
            Some("* * * * *"),
            Some(&scope),
            now,
        )
        .await;
        assert!(avg_res.is_some_and(|s| s.contains("Average") && s.contains("620")));

        let filter_all = json!({
            "checkOn": "Response Time (in ms)",
            "filterType": "Greater Than",
            "value": 550,
            "evaluateOverTime": true,
            "evaluateOverTimeOptions": {
                "timeValueInMinutes": 5,
                "evaluateOverTimeType": "All Values"
            }
        });
        let all_res = evaluate_over_time_filter(
            &reader,
            project_id,
            monitor_id,
            filter_all.as_object().unwrap_or(&Map::new()),
            Some("* * * * *"),
            Some(&scope),
            now,
        )
        .await;
        assert!(all_res.is_some_and(|s| s.contains("All Response Time")));

        // Windowed Expires In Days
        let filter_exp = json!({
            "checkOn": "Expires In Days",
            "filterType": "Less Than",
            "value": 10,
            "evaluateOverTime": true,
            "evaluateOverTimeOptions": {
                "timeValueInMinutes": 5,
                "evaluateOverTimeType": "Minimum Value"
            }
        });
        let exp_res = evaluate_over_time_filter(
            &reader,
            project_id,
            monitor_id,
            filter_exp.as_object().unwrap_or(&Map::new()),
            Some("* * * * *"),
            Some(&scope),
            now,
        )
        .await;
        assert!(
            exp_res.is_some_and(|s| s.contains("Minimum Value") && s.contains("Expires In Days"))
        );
    }

    #[tokio::test]
    async fn evaluates_match_history_for_body_filter_over_time() {
        let reader = InMemoryMonitorSeriesReader::new();
        let project_id = Uuid::new_v4();
        let monitor_id = Uuid::new_v4();
        let probe_id = Uuid::new_v4();
        let now = Utc::now();

        let filter = json!({
            "checkOn": "Response Body",
            "filterType": "Contains",
            "value": "maintenance",
            "evaluateOverTime": true,
            "evaluateOverTimeOptions": {
                "timeValueInMinutes": 5,
                "evaluateOverTimeType": "All Values"
            }
        });
        let empty = Map::new();
        let fobj = filter.as_object().unwrap_or(&empty);
        let fkey = match_history_filter_key("step-1", fobj);
        assert_eq!(fkey.len(), 32);

        // Record prior matching checks across the 5-minute window.
        let checks = vec![
            (fkey.clone(), true, now - ChronoDuration::minutes(5)),
            (fkey.clone(), true, now - ChronoDuration::minutes(4)),
            (fkey.clone(), true, now - ChronoDuration::minutes(3)),
            (fkey.clone(), true, now - ChronoDuration::minutes(2)),
            (fkey.clone(), true, now - ChronoDuration::minutes(1)),
        ];
        let _ = reader
            .record_match_history(
                project_id,
                monitor_id,
                Some(probe_id),
                Some("step-1"),
                &checks,
            )
            .await;

        let met = judge_match_history_window(
            &reader,
            project_id,
            monitor_id,
            Some(probe_id),
            &fkey,
            fobj,
            true,
            Some("* * * * *"),
            now,
        )
        .await;
        assert!(met.is_some_and(|s| s.contains("all 6 checks")));

        // Current check recovered -> immediate None!
        let recovered = judge_match_history_window(
            &reader,
            project_id,
            monitor_id,
            Some(probe_id),
            &fkey,
            fobj,
            false,
            Some("* * * * *"),
            now,
        )
        .await;
        assert!(recovered.is_none());
    }

    #[test]
    fn metric_names_numeric_compare_and_rounding_cover_remaining_arms() {
        for co in [
            check_on::PORT_DNS_LOOKUP_TIME,
            check_on::PORT_TCP_CONNECT_TIME,
            extra_check_on::LOAD_AVERAGE_1M,
            extra_check_on::LOAD_AVERAGE_5M,
            extra_check_on::LOAD_AVERAGE_15M,
        ] {
            let mut m = Map::new();
            m.insert("checkOn".to_string(), json!(co));
            assert!(metric_name_for_filter(&m).is_some(), "{co}");
        }
        assert!(compare_numeric_op(
            5.0,
            5.0,
            filter_type::LESS_THAN_OR_EQUAL_TO
        ));
        assert!(compare_numeric_op(5.0, 5.0, filter_type::EQUAL_TO));
        assert!(compare_numeric_op(5.0, 6.0, filter_type::NOT_EQUAL_TO));
        assert!(compare_numeric_op(
            5.0,
            5.0,
            filter_type::GREATER_THAN_OR_EQUAL_TO
        ));
        assert!(!compare_numeric_op(5.0, 5.0, "UnknownOp"));
        assert_eq!(format_value(12.3456), "12.35");
        assert_eq!(format_value(12.0), "12");
        assert!(compare_over_time_scalar(
            "M",
            Some(5.0),
            Some(5.0),
            filter_type::LESS_THAN_OR_EQUAL_TO,
            "All Values",
            5
        )
        .is_some());
        assert!(compare_over_time_scalar(
            "M",
            Some(5.0),
            Some(5.0),
            filter_type::GREATER_THAN_OR_EQUAL_TO,
            "Any Value",
            5
        )
        .is_some());
    }

    #[derive(Debug)]
    struct ErrorSeriesReader {
        message: String,
    }

    #[async_trait]
    impl MonitorSeriesReader for ErrorSeriesReader {
        async fn read_window_aggregate(
            &self,
            _project_id: Uuid,
            _monitor_id: Uuid,
            _metric_name: &str,
            _window_start: DateTime<Utc>,
            _window_end: DateTime<Utc>,
            _step_scope: Option<&MonitorStepSeriesScope>,
            _percentile: Option<f64>,
            _extra_attributes: &[(String, String)],
        ) -> Result<WindowAggregate, String> {
            Err(self.message.clone())
        }

        async fn read_window_samples(
            &self,
            _project_id: Uuid,
            _monitor_id: Uuid,
            _metric_name: &str,
            _window_start: DateTime<Utc>,
            _window_end: DateTime<Utc>,
            _step_scope: Option<&MonitorStepSeriesScope>,
            _extra_attributes: &[(String, String)],
        ) -> Result<Vec<SeriesSample>, String> {
            Err(self.message.clone())
        }

        async fn record_match_history(
            &self,
            _project_id: Uuid,
            _monitor_id: Uuid,
            _probe_id: Option<Uuid>,
            _monitor_step_id: Option<&str>,
            _checks: &[(String, bool, DateTime<Utc>)],
        ) -> Result<(), String> {
            Err(self.message.clone())
        }
    }

    #[tokio::test]
    async fn clickhouse_query_errors_surface_as_over_time_error_and_prevent_silent_fallthrough(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let failing = ErrorSeriesReader {
            message: "clickhouse connection timed out".to_string(),
        };
        let healthy_empty = InMemoryMonitorSeriesReader::default();
        let pid = Uuid::new_v4();
        let mid = Uuid::new_v4();
        let now = Utc::now();

        let prev_filter_val = json!({
            "checkOn": "Response Time (in ms)",
            "filterType": "Greater Than",
            "value": 50,
            "evaluateOverTime": true,
            "evaluateOverTimeOptions": {
                "timeValueInMinutes": 10,
                "evaluateOverTimeType": "Previous Check",
                "changeType": "Percentage",
                "changeValue": 25
            }
        });
        let prev_filter = prev_filter_val
            .as_object()
            .ok_or("expected JSON object filter")?;

        // Healthy empty window returns NoData(None), while ClickHouse failure surfaces Error(msg).
        let empty_outcome = evaluate_over_time_filter_detailed(
            &healthy_empty,
            pid,
            mid,
            prev_filter,
            None,
            None,
            &[],
            now,
        )
        .await;
        assert_eq!(empty_outcome, OverTimeOutcome::NoData(None));

        let err_outcome = evaluate_over_time_filter_detailed(
            &failing,
            pid,
            mid,
            prev_filter,
            None,
            None,
            &[],
            now,
        )
        .await;
        assert_eq!(
            err_outcome,
            OverTimeOutcome::Error("clickhouse connection timed out".to_string())
        );

        // In judge_step_async, a ClickHouse failure on an over-time criteria must surface
        // Err(NotJudged) rather than silently falling through to a subsequent "Online" criteria.
        let step = json!({
            "id": "step-1",
            "monitorCriteria": {
                "value": {
                    "monitorCriteriaInstanceArray": [
                        {
                            "value": {
                                "id": "crit-change-over-time",
                                "name": "Latency spike vs previous check",
                                "filterCondition": "All",
                                "changeMonitorStatus": true,
                                "monitorStatusId": "00000000-0000-0000-0000-000000000002",
                                "filters": [prev_filter_val]
                            }
                        },
                        {
                            "value": {
                                "id": "crit-online-fallback",
                                "name": "Online",
                                "filterCondition": "All",
                                "changeMonitorStatus": true,
                                "monitorStatusId": "00000000-0000-0000-0000-000000000001",
                                "filters": [
                                    {
                                        "checkOn": "Is Online",
                                        "filterType": "True"
                                    }
                                ]
                            }
                        }
                    ]
                }
            }
        });
        let monitor_steps =
            json!({ "value": { "monitorStepsInstanceArray": [{ "value": step.clone() }] } });
        let ctx = AsyncJudgeContext {
            monitor: JudgedMonitor {
                monitor_type: "API",
                now,
            },
            project_id: pid,
            monitor_id: mid,
            probe_id: None,
            monitoring_interval: Some("* * * * *"),
            monitor_steps: &monitor_steps,
            keep_response_content: false,
            series_reader: Some(&failing),
            criteria_in_effect: None,
            receiving_coverage: None,
        };
        let response = json!({
            "isOnline": true,
            "responseTimeInMs": 450.0,
            "responseCode": 200
        });
        let step_obj = step.as_object().ok_or("expected JSON object step")?;
        let res = judge_step_async(&ctx, step_obj, &response).await;
        match res {
            Err(NotJudged(msg)) => {
                assert!(
                    msg.contains("clickhouse connection timed out"),
                    "unexpected NotJudged reason: {msg}"
                );
            }
            Ok(other) => {
                return Err(format!(
                    "expected Err(NotJudged) on ClickHouse failure, got Ok({other:?})"
                )
                .into());
            }
        }
        Ok(())
    }
}
