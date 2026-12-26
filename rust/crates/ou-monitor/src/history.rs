//! What a monitor's earlier checks say: the series they were kept in, the windows of them a
//! criteria filter is judged over, and the criteria that are in effect.
//!
//! - [`checks`]: the checks of a series, counted against a condition, and the one before.
//! - [`window_options`]: what a filter asks of its window.
//! - [`over_time`]: the values of a window: an average, every one of them, any of them.
//! - [`counted_checks`]: how many checks of a window matched.
//! - [`previous_check`]: a check beside the one before it.
//! - [`match_history`]: windows of a filter that has no series, but keeps whether it matched.
//! - [`this_check`]: the series with what the check being judged measured in them.
//! - [`read_together`]: the series of all ports or disks, read at once.
//!
//! Matches Node's `Types/Monitor/MonitorStepSeries.ts`, `Types/Monitor/MonitorMetricType.ts`,
//! `Server/Utils/Monitor/CriteriaInEffect.ts`, `Server/Utils/Monitor/CriteriaRecovery.ts` and
//! the window readers in `Server/Utils/Monitor/Criteria`.

use crate::anomaly::hour_baseline::{BaselineWindow, JudgedHour};
use crate::anomaly::metric_history::{HistoryQuery, KeptBaselines, MetricHistory, MAX_SERIES};
use crate::anomaly::payload::Normal;
use crate::criteria::{check_on, js_number, stored_id};
use crate::criteria_types::{extra_check_on, percentile_of};
use crate::evaluation_summary::MonitorEvaluationCriteriaResult;
use crate::grouping::{compute_series_fingerprint, WHOLE_MONITOR_FINGERPRINT};
use crate::infra_scoping::{ch_in_list, ch_quote, ch_ts};
use crate::json::truthy;
use crate::monitor_metrics::{
    names as metric_names, serialize_metric_points_ndjson, MonitorMetricPoint,
};
use crate::records::{
    read_project_states, series_of_open_record, RecordKind, RecordsError, IS_OF_NETWORK_DEVICE,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::ClickHouseClient;
use ou_markdown::escape::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_network_events::device_text::plain_ascii_or_hex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::{self, Write as _};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

mod checks;
mod counted_checks;
mod match_history;
mod over_time;
mod previous_check;
mod read_together;
mod this_check;
mod window_options;

pub use crate::anomaly::hour_baseline::HourBaseline;
pub use checks::{CheckComparison, CheckCondition, CheckQuery, CheckSummary, PreviousCheck};
pub(crate) use checks::{CheckJudgement, CheckMatch, JudgedCheck};
pub(crate) use counted_checks::judge_counted_checks;
pub(crate) use match_history::judge_match_history;
pub(crate) use over_time::{judge_window, OverTimeOutcome};
pub(crate) use previous_check::PreviousCheckComparison;
pub use read_together::WindowOfPart;
pub(crate) use read_together::{OfEachPart, ReadTogether};
pub(crate) use this_check::WithThisCheck;
pub(crate) use window_options::{
    describe_minutes, is_judged_check_by_check, without_window, FilterWindow, NoDataPolicy,
    OverTimeType,
};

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
/// Attribute key storing the canonical DNS answer string alongside its fingerprint.
pub const DNS_ANSWER_TEXT_ATTRIBUTE: &str = "dnsAnswer";
/// Attribute key naming the disk a check of its usage is of.
pub(crate) const DISK_PATH_ATTRIBUTE: &str = "diskPath";
/// Attribute key naming the interface a check of its traffic is of.
const INTERFACE_NAME_ATTRIBUTE: &str = "interfaceName";
/// The share an interface carries is measured once a minute at most.
const INTERFACE_DATA_POINT_SECS: i64 = 60;
/// Default match-history retention in days.
const MATCH_HISTORY_RETENTION_DAYS: i64 = 30;
/// The most checks read one by one, the newest of them. No window has as many: a probe checks a
/// monitor once a minute at most, and what its filters matched is kept for 30 days.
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
    if co == extra_check_on::DNS_RECORD_VALUE {
        let is_prev_check = filter
            .get("evaluateOverTimeOptions")
            .and_then(|o| o.get("evaluateOverTimeType"))
            .and_then(Value::as_str)
            .is_some_and(|t| t == "Previous Check");
        return is_prev_check.then(|| metric_names::DNS_ANSWER_FINGERPRINT.to_string());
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
        _ => false,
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
}

/// The interfaces of a network device whose history is asked for, and the hour they are judged in.
#[derive(Debug, Clone, Copy)]
pub struct InterfaceHistoryQuery<'a> {
    pub project_id: Uuid,
    pub monitor_id: Uuid,
    pub step_scope: &'a MonitorStepSeriesScope,
    /// By the names the walk gave them: "" is one it gave none.
    pub interfaces: &'a BTreeSet<&'a str>,
    /// When they were measured. The same hour of the week is read of the weeks before.
    pub measured_at: DateTime<Utc>,
    /// How many days back it reads.
    pub window_days: u32,
    /// How many samples it takes to say what is normal.
    pub min_samples: f64,
}

/// Pluggable reader/writer for monitor metric series and filter match history
/// (ClickHouse `MetricItemV3` in production; in-memory mocks in unit tests).
#[async_trait]
pub trait MonitorSeriesReader: Send + Sync + fmt::Debug {
    /// Reads pushdown window aggregates (`count`, `avg`, `sum`, `min`, `max`, and the
    /// `percentile` asked for) for `(project_id, monitor_id, metric_name)` in `[start, end]`.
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

    /// Reads the time-stamped samples in `[start, end]`, oldest first: the newest of them when
    /// there are too many to read.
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

    /// The checks `query` asks for, one by one.
    async fn read_checks(&self, query: &CheckQuery<'_>) -> Result<Vec<SeriesSample>, String> {
        self.read_window_samples(
            query.project_id,
            query.monitor_id,
            query.metric_name,
            query.from,
            query.to,
            query.step_scope,
            query.attributes,
        )
        .await
    }

    /// What the checks `query` asks for say of `condition`.
    async fn summarize_checks(
        &self,
        query: &CheckQuery<'_>,
        condition: &CheckCondition,
    ) -> Result<CheckSummary, String> {
        let checks = self.read_checks(query).await?;
        let mut summary = CheckSummary::of_checks(
            checks
                .iter()
                .map(|check| (check.time, condition.is_met(check.value))),
        );
        summary.read(checks.iter().map(|check| check.value), condition);
        Ok(summary)
    }

    /// The newest check `query` asks for that was made before its end.
    async fn read_previous_check(
        &self,
        query: &CheckQuery<'_>,
    ) -> Result<Option<PreviousCheck>, String> {
        let checks = self.read_checks(query).await?;
        Ok(PreviousCheck::newest_before(checks, query.to))
    }

    /// [`Self::read_window_aggregate`] for every value that the checks have for the attribute
    /// `apart_by`, read together, each by its `part_key`. `None` from a store that reads one at a
    /// time.
    async fn read_window_of_each(
        &self,
        query: &CheckQuery<'_>,
        apart_by: &str,
        percentile: Option<f64>,
    ) -> OfEachPart<WindowOfPart> {
        let _ = (query, apart_by, percentile);
        Ok(None)
    }

    /// [`Self::summarize_checks`] for every value of the attribute `apart_by`.
    async fn summarize_checks_of_each(
        &self,
        query: &CheckQuery<'_>,
        apart_by: &str,
        condition: &CheckCondition,
    ) -> OfEachPart<CheckSummary> {
        let _ = (query, apart_by, condition);
        Ok(None)
    }

    /// [`Self::read_previous_check`] for every value of the attribute `apart_by`.
    async fn read_previous_check_of_each(
        &self,
        query: &CheckQuery<'_>,
        apart_by: &str,
    ) -> OfEachPart<PreviousCheck> {
        let _ = (query, apart_by);
        Ok(None)
    }

    /// What share of its speed each interface normally carries in the hour it is judged in, by
    /// its name. One that is missing has no history to compare with.
    async fn read_interface_baselines(
        &self,
        query: &InterfaceHistoryQuery<'_>,
    ) -> Result<BTreeMap<String, HourBaseline>, String> {
        let _ = query;
        Ok(BTreeMap::new())
    }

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
    kept_baselines: Arc<KeptBaselines>,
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
        Self {
            client,
            kept_baselines: Arc::default(),
        }
    }

    /// What `columns` come to for every value of the attribute `apart_by`, each as `read` makes
    /// of its row, which has only those of them that are `shown`. `end` is how the time of a
    /// check compares with the end of `query`.
    async fn read_each<T>(
        &self,
        query: &CheckQuery<'_>,
        end: &str,
        apart_by: &str,
        (shown, columns): (&str, &str),
        read: impl Fn(&Value) -> Option<T>,
    ) -> OfEachPart<T> {
        let sql = format!(
            "SELECT part, {shown} \
             FROM (SELECT {} AS part, {columns} FROM {MONITOR_METRIC_TABLE} \
                   WHERE {} GROUP BY part)",
            part_key_of_row(apart_by),
            series_where(query, end),
        );
        let rows = self
            .client
            .query_json_rows::<Value>(&sql)
            .await
            .map_err(|e| e.to_string())?;
        let of_each = rows.iter().filter_map(|row| {
            let part = row.get("part").and_then(Value::as_str)?;
            Some((part.to_string(), read(row)?))
        });
        Ok(Some(of_each.collect()))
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
        let where_clause = series_where(
            &CheckQuery {
                project_id,
                monitor_id,
                metric_name,
                from: window_start,
                to: window_end,
                step_scope,
                attributes: extra_attributes,
            },
            "<=",
        );
        let columns = window_columns(percentile);
        let sql = format!("SELECT {columns} FROM {MONITOR_METRIC_TABLE} WHERE {where_clause}");
        let rows = self
            .client
            .query_json_rows::<Value>(&sql)
            .await
            .map_err(|e| e.to_string())?;
        Ok(rows.first().and_then(window_of).unwrap_or_default())
    }

    async fn read_window_of_each(
        &self,
        query: &CheckQuery<'_>,
        apart_by: &str,
        percentile: Option<f64>,
    ) -> OfEachPart<WindowOfPart> {
        let near = percentile.map_or_else(
            || "[]".to_string(),
            |percentile| {
                format!(
                    "arraySlice(arraySort(groupArray(assumeNotNull(value))), \
                                greatest(toInt64(floor({:?} * count())), 1), \
                                if(floor({:?} * count()) = 0, 2, 3))",
                    percentile / 100.0,
                    percentile / 100.0,
                )
            },
        );
        let shown = format!("{WINDOW_COLUMNS}, atPercentile");
        let columns = format!("{}, {near} AS atPercentile", window_columns(percentile));
        self.read_each(query, "<=", apart_by, (&shown, &columns), |row| {
            let near = row.get("atPercentile").and_then(Value::as_array);
            let near = near.into_iter().flatten();
            Some(WindowOfPart {
                values: window_of(row)?,
                at_percentile: near.filter_map(|value| json_f64(Some(value))).collect(),
            })
        })
        .await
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
        let where_clause = series_where(
            &CheckQuery {
                project_id,
                monitor_id,
                metric_name,
                from: window_start,
                to: window_end,
                step_scope,
                attributes: extra_attributes,
            },
            "<=",
        );
        let sql = format!(
            "SELECT toUnixTimestamp64Milli(time) AS tsMs, \
                    value, \
                    attributes['{PROBE_ID_ATTRIBUTE}'] AS probeId \
             FROM {MONITOR_METRIC_TABLE} \
             WHERE {where_clause} \
             ORDER BY time DESC \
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
        samples.reverse();
        Ok(samples)
    }

    async fn summarize_checks(
        &self,
        query: &CheckQuery<'_>,
        condition: &CheckCondition,
    ) -> Result<CheckSummary, String> {
        let where_clause = series_where(query, "<=");
        let columns = summary_columns(condition);
        // The checks themselves stay in the database.
        let sql = format!(
            "SELECT {SUMMARY_COLUMNS} \
             FROM (SELECT {columns} FROM {MONITOR_METRIC_TABLE} WHERE {where_clause})"
        );
        let rows = self
            .client
            .query_json_rows::<Value>(&sql)
            .await
            .map_err(|e| e.to_string())?;
        Ok(rows.first().and_then(summary_of).unwrap_or_default())
    }

    async fn summarize_checks_of_each(
        &self,
        query: &CheckQuery<'_>,
        apart_by: &str,
        condition: &CheckCondition,
    ) -> OfEachPart<CheckSummary> {
        let columns = summary_columns(condition);
        let columns = (SUMMARY_COLUMNS, columns.as_str());
        self.read_each(query, "<=", apart_by, columns, summary_of)
            .await
    }

    async fn read_previous_check(
        &self,
        query: &CheckQuery<'_>,
    ) -> Result<Option<PreviousCheck>, String> {
        let where_clause = series_where(query, "<");
        let columns = previous_columns();
        let sql = format!("SELECT {columns} FROM {MONITOR_METRIC_TABLE} WHERE {where_clause}");
        let rows = self
            .client
            .query_json_rows::<Value>(&sql)
            .await
            .map_err(|e| e.to_string())?;
        Ok(rows.first().and_then(previous_of))
    }

    async fn read_previous_check_of_each(
        &self,
        query: &CheckQuery<'_>,
        apart_by: &str,
    ) -> OfEachPart<PreviousCheck> {
        let columns = previous_columns();
        let columns = (PREVIOUS_COLUMNS, columns.as_str());
        self.read_each(query, "<", apart_by, columns, previous_of)
            .await
    }

    /// Each interface by its own rows on the step that measured it
    /// (`SnmpMonitorCriteria.getUtilizationBaselineQuery`). One whose name a probe used to write
    /// in hex (#17787) has its earlier weeks under that, until the rows of its name are enough.
    async fn read_interface_baselines(
        &self,
        query: &InterfaceHistoryQuery<'_>,
    ) -> Result<BTreeMap<String, HourBaseline>, String> {
        let entity_clauses = [of_monitor(query.monitor_id)];
        let series_label = [INTERFACE_NAME_ATTRIBUTE.to_string()];
        let window = BaselineWindow {
            days: query.window_days,
            min_samples: query.min_samples,
        };
        let reader = MetricHistory {
            clickhouse: &self.client,
            kept: &self.kept_baselines,
        };
        let former: BTreeMap<String, &str> = query
            .interfaces
            .iter()
            .map(|name| (part_key(INTERFACE_NAME_ATTRIBUTE, name), *name))
            .filter(|(former, _)| !query.interfaces.contains(former.as_str()))
            .collect();
        let all: BTreeSet<&str> = former.keys().map(String::as_str).collect();
        let all: Vec<&str> = all.union(query.interfaces).copied().collect();
        let mut named = BTreeMap::new();
        // A device can have more interfaces than one read takes.
        for names in all.chunks(MAX_SERIES) {
            let mut scope_clauses = vec![of_steps(query.step_scope)];
            if names.len() < all.len() {
                let ends = [names.first(), names.last()];
                let [first, last] = ends.map(|name| ch_quote(name.copied().unwrap_or_default()));
                let name = ch_quote(INTERFACE_NAME_ATTRIBUTE);
                scope_clauses.push(format!("attributes[{name}] BETWEEN {first} AND {last}"));
            }
            let history = HistoryQuery {
                project_id: query.project_id,
                metric_name: metric_names::SNMP_INTERFACE_UTILIZATION,
                entity_clauses: &entity_clauses,
                scope_clauses: &scope_clauses,
                finished_pods: None,
                aggregation: Some("Max"),
                group_by: &series_label,
                labels: &series_label,
                data_point_secs: INTERFACE_DATA_POINT_SECS,
                series: names.len(),
                // The rows of all interfaces together are this step's own on a monitor with one
                // step.
                reads_only_own_rows: !query.step_scope.reads_rows_without_step,
                window: Duration::ZERO,
            };
            let baselines = reader
                .read(&history, JudgedHour::of(query.measured_at), window)
                .await
                .map_err(|error| error.to_string())?;
            for name in names {
                let labels = Map::from_iter([(INTERFACE_NAME_ATTRIBUTE.to_string(), json!(name))]);
                match baselines.of_series(&compute_series_fingerprint(&labels)) {
                    Some(Normal::Known(normal)) => {
                        named.insert((*name).to_string(), normal);
                    }
                    Some(Normal::Unread) => {
                        return Err("the rows of its checks could not be read".to_string());
                    }
                    Some(Normal::StillLearned) | None => {}
                }
            }
        }
        for (former, name) in &former {
            if let Some(normal) = named.remove(former) {
                named.entry((*name).to_string()).or_insert(normal);
            }
        }
        Ok(named)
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
        // Behind the check, as what it measured.
        self.client
            .insert_behind(MONITOR_METRIC_TABLE, ndjson.into_bytes())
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

/// Those of [`window_columns`].
const WINDOW_COLUMNS: &str = "cnt, avgVal, sumVal, minVal, maxVal, pctVal";

/// The columns that say what a window's values come to.
fn window_columns(percentile: Option<f64>) -> String {
    let percentile = percentile.map_or_else(
        || "NULL".to_string(),
        |percentile| format!("quantileExactInclusive({:?})(value)", percentile / 100.0),
    );
    format!(
        "count() AS cnt, avg(value) AS avgVal, sum(value) AS sumVal, min(value) AS minVal, \
         max(value) AS maxVal, {percentile} AS pctVal"
    )
}

/// What a row of [`window_columns`] says; `None` of a window without a check.
fn window_of(row: &Value) -> Option<WindowAggregate> {
    let sample_count = json_u64(row.get("cnt")).filter(|count| *count > 0)?;
    Some(WindowAggregate {
        sample_count,
        avg: json_f64(row.get("avgVal")),
        sum: json_f64(row.get("sumVal")),
        min: json_f64(row.get("minVal")),
        max: json_f64(row.get("maxVal")),
        percentile_value: json_f64(row.get("pctVal")),
    })
}

/// Those of [`summary_columns`] that are read.
const SUMMARY_COLUMNS: &str =
    "checkCount, matchCount, lowest, highest, changeCount, firstMs, lastMs, lastState, widestGapMs";

/// The columns that say how many checks met a condition, and when they were made.
fn summary_columns(condition: &CheckCondition) -> String {
    let is_met = condition.sql();
    format!(
        "count() AS checkCount, \
         countIf({is_met}) AS matchCount, \
         minIf(assumeNotNull(value), {is_met}) AS lowest, \
         maxIf(assumeNotNull(value), {is_met}) AS highest, \
         toUnixTimestamp64Milli(min(time)) AS firstMs, \
         toUnixTimestamp64Milli(max(time)) AS lastMs, \
         arraySort(groupArray((toUnixTimestamp64Nano(time), toUInt8({is_met})))) AS checks, \
         arrayMap(check -> check.2, checks) AS states, \
         arraySum(arrayMap((a, b) -> a != b, arrayPopBack(states), arrayPopFront(states))) \
             AS changeCount, \
         if(checkCount = 0, 0, states[-1]) AS lastState, \
         if(checkCount < 2, 0, \
            arrayMax(arrayDifference(arrayMap(check -> intDiv(check.1, 1000000), checks)))) \
             AS widestGapMs"
    )
}

/// What a row of [`SUMMARY_COLUMNS`] says; `None` of a window without a check.
fn summary_of(row: &Value) -> Option<CheckSummary> {
    let count = |name: &str| json_u64(row.get(name)).unwrap_or_default();
    let time = |name: &str| json_i64(row.get(name)).and_then(DateTime::from_timestamp_millis);
    let check_count = Some(count("checkCount")).filter(|count| *count > 0)?;
    let match_count = count("matchCount");
    let matched = |name: &str| json_f64(row.get(name)).filter(|_| match_count > 0);
    Some(CheckSummary {
        check_count,
        match_count,
        change_count: count("changeCount"),
        first_at: time("firstMs"),
        last_at: time("lastMs"),
        last_matched: count("lastState") == 1,
        widest_gap_ms: json_i64(row.get("widestGapMs")).unwrap_or_default(),
        lowest: matched("lowest"),
        highest: matched("highest"),
    })
}

/// Those of [`previous_columns`].
const PREVIOUS_COLUMNS: &str = "checkCount, previousValue, previousText, previousMs";

/// The columns that say what the newest check was.
fn previous_columns() -> String {
    format!(
        "count() AS checkCount, \
         argMax(assumeNotNull(value), time) AS previousValue, \
         argMax(attributes['{DNS_ANSWER_TEXT_ATTRIBUTE}'], time) AS previousText, \
         toUnixTimestamp64Milli(max(time)) AS previousMs"
    )
}

/// What a row of [`previous_columns`] says; `None` where there is no check.
fn previous_of(row: &Value) -> Option<PreviousCheck> {
    json_u64(row.get("checkCount")).filter(|count| *count > 0)?;
    let text = row.get("previousText").and_then(Value::as_str);
    Some(PreviousCheck {
        at: DateTime::from_timestamp_millis(json_i64(row.get("previousMs"))?)?,
        value: json_f64(row.get("previousValue"))?,
        text: text.filter(|text| !text.is_empty()).map(str::to_string),
    })
}

/// The rows a monitor's checks wrote.
fn of_monitor(monitor_id: Uuid) -> String {
    format!("primaryEntityId = {}", ch_quote(&monitor_id.to_string()))
}

/// The rows the checks of a step wrote.
fn of_steps(scope: &MonitorStepSeriesScope) -> String {
    let steps: Vec<String> = scope.step_values().into_iter().map(ch_quote).collect();
    format!("monitorStepId IN ({})", steps.join(", "))
}

/// The rows of the checks `query` asks for, up to its end as `end` compares with it.
fn series_where(query: &CheckQuery<'_>, end: &str) -> String {
    let mut clauses = vec![
        format!("projectId = {}", ch_quote(&query.project_id.to_string())),
        of_monitor(query.monitor_id),
        format!("name = {}", ch_quote(query.metric_name)),
        format!("time >= {}", ch_ts(query.from)),
        format!("time {end} {}", ch_ts(query.to)),
        "value IS NOT NULL".to_string(),
    ];
    clauses.extend(query.step_scope.map(of_steps));
    for (k, v) in query.attributes {
        let mut values = vec![v.clone(), part_key(k, v)];
        values.dedup();
        clauses.push(format!(
            "attributes[{}] IN ({})",
            ch_quote(k),
            ch_in_list(&values)
        ));
    }
    clauses.join(" AND ")
}

/// What the rows of one part have in common that other parts do not: the value `name` of the
/// attribute `apart_by`. The name of a port counts the way probes wrote it before they told text
/// from binary (#17787), so that its rows from before and after are together.
fn part_key(apart_by: &str, name: &str) -> String {
    if apart_by == INTERFACE_NAME_ATTRIBUTE {
        plain_ascii_or_hex(name.as_bytes())
    } else {
        name.to_string()
    }
}

/// The [`part_key`] of a row, in SQL.
fn part_key_of_row(apart_by: &str) -> String {
    let name = format!("attributes[{}]", ch_quote(apart_by));
    if apart_by == INTERFACE_NAME_ATTRIBUTE {
        format!(
            "if(length({name}) = lengthUTF8({name}), {name}, \
                arrayStringConcat(extractAll(lower(hex({name})), '..'), ':'))"
        )
    } else {
        name
    }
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
        Value::Number(n) => Some(Value::String(n.as_f64().map(js_number).unwrap_or_default())),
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

// ============================================================================
// CriteriaInEffect & CriteriaRecovery
// ============================================================================

/// Held criteria message matching Node's `CriteriaRecovery.HELD_MESSAGE`.
pub const CRITERIA_HELD_MESSAGE: &str =
    "Still in effect: its filters no longer match, but its recovery condition is not met yet.";
/// Recovered criteria message matching Node's `CriteriaRecovery.RECOVERED_MESSAGE`.
pub const CRITERIA_RECOVERED_MESSAGE: &str =
    "Its filters no longer match, and its recovery condition is met, so it no longer acts.";

/// The series a record for the whole monitor is kept under in [`CriteriaInEffect`]: none.
const WHOLE_MONITOR: &str = "";

/// Which criteria are already in effect for a monitor, and for which of its series
/// (`CriteriaInEffect.ts`):
/// - A criteria that opens incidents or alerts is in effect for a series while one it opened for
///   that series is still open, and for the whole monitor while one without a series is.
/// - A criteria that only sets the monitor's status is while the monitor has that status: a
///   status is the only trace such a criteria leaves.
#[derive(Debug, Clone, Default)]
pub struct CriteriaInEffect {
    current_status_id: Option<String>,
    /// The series each criteria has a record open for.
    open_series: HashMap<String, HashSet<String>>,
    /// The series the monitor has its status from, when it is off its default one.
    behind_status: HashSet<String>,
    /// The series it acts on that have gone silent.
    silent: Vec<crate::silent_series::SilentSeries>,
}

impl CriteriaInEffect {
    /// A monitor whose criteria have a record open for the whole of it.
    pub fn from_open(
        current_status_id: Option<String>,
        open_criteria_ids: impl IntoIterator<Item = String>,
    ) -> Self {
        Self::from_open_with_series(current_status_id, open_criteria_ids, [])
    }

    /// A monitor whose criteria have a record open for the whole of it, or for one of its series:
    /// pairs of a criteria's id and the series' fingerprint.
    pub fn from_open_with_series(
        current_status_id: Option<String>,
        open_criteria_ids: impl IntoIterator<Item = String>,
        open_series_criteria: impl IntoIterator<Item = (String, String)>,
    ) -> Self {
        let mut in_effect = Self {
            current_status_id,
            open_series: HashMap::new(),
            behind_status: HashSet::new(),
            silent: Vec::new(),
        };
        for criteria_id in open_criteria_ids {
            in_effect.add(criteria_id, WHOLE_MONITOR.to_string());
        }
        for (criteria_id, fingerprint) in open_series_criteria {
            in_effect.add(criteria_id, fingerprint);
        }
        in_effect
    }

    fn add(&mut self, criteria_id: String, fingerprint: String) {
        self.open_series
            .entry(criteria_id)
            .or_default()
            .insert(fingerprint);
    }

    /// Loads the monitor's open incidents and alerts (`CriteriaInEffect.forMonitor`). Open: in a
    /// state the project does not take as resolved, as the records are resolved by
    /// ([`ProjectStates`]) - a state after the resolved one is resolved without its flag.
    pub async fn load_for_monitor(
        pool: &PgPool,
        project_id: Uuid,
        monitor_id: Uuid,
        current_status_id: Option<String>,
    ) -> Result<Self, RecordsError> {
        let mut in_effect = Self::from_open(current_status_id, []);
        for kind in [RecordKind::Alert, RecordKind::Incident] {
            let states = read_project_states(pool, kind, project_id).await?;
            let unresolved: Vec<Uuid> = states
                .unresolved
                .iter()
                .filter_map(|id| Uuid::parse_str(id).ok())
                .collect();
            let of_monitor = match kind {
                RecordKind::Alert => r#"r."monitorId" = $1"#,
                RecordKind::Incident => {
                    r#"EXISTS (SELECT 1 FROM "IncidentMonitor" m WHERE m."incidentId" = r."_id" AND m."monitorId" = $1)"#
                }
            };
            let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"SELECT r."createdCriteriaId", r."seriesFingerprint", r."seriesLabels",
                          r."rolledUpSeriesFingerprints", {IS_OF_NETWORK_DEVICE}
                   FROM "{table}" r
                   WHERE r."projectId" = $2 AND {of_monitor} AND r."{state}" = ANY($3)
                     AND r."deletedAt" IS NULL AND r."createdCriteriaId" IS NOT NULL"#,
                table = kind.table(),
                state = kind.current_state_column(),
            )))
            .bind(monitor_id)
            .bind(project_id)
            .bind(unresolved)
            .fetch_all(pool)
            .await?;
            for row in rows {
                let criteria_id: String = row.try_get("createdCriteriaId")?;
                let own = series_of_open_record(&row)?;
                // A record that stands for the series an evaluation held back is open for each.
                let rolled_up: Option<Value> = row.try_get("rolledUpSeriesFingerprints")?;
                let rolled_up = rolled_up.as_ref().and_then(Value::as_array);
                let rolled_up = rolled_up.into_iter().flatten().filter_map(Value::as_str);
                for fingerprint in rolled_up.filter(|fingerprint| !fingerprint.is_empty()) {
                    in_effect.add(criteria_id.clone(), fingerprint.to_string());
                }
                in_effect.add(criteria_id, own.unwrap_or_default());
            }
        }
        Ok(in_effect)
    }

    /// The same, with the series the monitor has its status from (`SeriesBehindStatus.ts`).
    pub(crate) fn with_series_behind_status(mut self, series: HashSet<String>) -> Self {
        self.behind_status = series;
        self
    }

    pub(crate) fn series_behind_status(&self) -> &HashSet<String> {
        &self.behind_status
    }

    /// The same, with the series that nothing is heard of any more.
    pub(crate) fn with_silent_series(
        mut self,
        series: Vec<crate::silent_series::SilentSeries>,
    ) -> Self {
        self.silent = series;
        self
    }

    pub(crate) fn silent_series(&self) -> &[crate::silent_series::SilentSeries] {
        &self.silent
    }

    /// Whether the monitor has another status than its default one.
    pub(crate) fn is_off(&self, default_status: Option<&str>) -> bool {
        let current = self.current_status_id.as_deref();
        current
            .zip(default_status)
            .is_some_and(|(current, default)| !current.eq_ignore_ascii_case(default))
    }

    /// Whether `criteria` acts on a series until that meets its recovery condition: it has a
    /// record open for the series, or the monitor has its status from it. Any other series the
    /// criteria never acted on, whatever status the monitor has.
    pub(crate) fn holds_series(&self, criteria: &Map<String, Value>, fingerprint: &str) -> bool {
        if fingerprint == WHOLE_MONITOR_FINGERPRINT {
            return self.is_in_effect(criteria);
        }
        let has_record =
            opens_records(criteria) && self.is_in_effect_for_series(criteria, Some(fingerprint));
        has_record || (self.is_status_of(criteria) && self.behind_status.contains(fingerprint))
    }

    /// Whether the monitor has the status that `criteria` sets.
    pub(crate) fn is_status_of(&self, criteria: &Map<String, Value>) -> bool {
        if !truthy(criteria.get("changeMonitorStatus")) {
            return false;
        }
        let sets = stored_id(criteria.get("monitorStatusId"));
        let current = self.current_status_id.as_deref();
        sets.zip(current)
            .is_some_and(|(sets, current)| current.eq_ignore_ascii_case(&sets))
    }

    /// Whether `criteria` is in effect for the whole monitor.
    pub fn is_in_effect(&self, criteria: &Map<String, Value>) -> bool {
        self.is_in_effect_for_series(criteria, None)
    }

    /// Whether `criteria` is in effect for one series of the monitor, or for the whole of it when
    /// none is given (`CriteriaInEffect.isInEffect`).
    pub fn is_in_effect_for_series(
        &self,
        criteria: &Map<String, Value>,
        series_fingerprint: Option<&str>,
    ) -> bool {
        let Some(criteria_id) = stored_id(criteria.get("id")) else {
            return false;
        };
        if opens_records(criteria) {
            let fingerprint = series_fingerprint
                .filter(|fingerprint| *fingerprint != WHOLE_MONITOR_FINGERPRINT)
                .unwrap_or(WHOLE_MONITOR);
            return self
                .open_series
                .get(&criteria_id)
                .is_some_and(|series| series.contains(fingerprint));
        }
        self.is_status_of(criteria)
    }
}

/// Whether a criteria opens incidents or alerts: it is switched on to, and says which
/// (`MonitorCriteriaInstance.opensRecords`).
fn opens_records(criteria: &Map<String, Value>) -> bool {
    let has_any = |key: &str| {
        let templates = criteria.get(key).and_then(Value::as_array);
        templates.is_some_and(|templates| !templates.is_empty())
    };
    (truthy(criteria.get("createIncidents")) && has_any("incidents"))
        || (truthy(criteria.get("createAlerts")) && has_any("alerts"))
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

    /// The samples `query` asks for with their attributes, oldest first.
    fn entries(&self, query: &CheckQuery<'_>) -> Vec<InMemorySeriesEntry> {
        let guard = self.samples.lock();
        let of_series = guard.get(&(query.monitor_id, query.metric_name.to_string()));
        let mut found: Vec<InMemorySeriesEntry> = of_series
            .into_iter()
            .flatten()
            .filter(|(sample, attributes)| {
                let attribute = |name: &str| {
                    let own = match name {
                        PROBE_ID_ATTRIBUTE => sample.probe_id.as_deref(),
                        _ => None,
                    };
                    let kept = attributes.get(name).map(String::as_str);
                    kept.or(own).unwrap_or_default().to_string()
                };
                sample.time >= query.from
                    && sample.time <= query.to
                    && query.step_scope.is_none_or(|scope| {
                        let step = attribute(MONITOR_STEP_ID_ATTRIBUTE);
                        scope.step_values().contains(&step.as_str())
                    })
                    && query
                        .attributes
                        .iter()
                        .all(|(name, value)| attribute(name) == *value)
            })
            .cloned()
            .collect();
        found.sort_by_key(|(sample, _)| sample.time);
        found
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
        let vals: Vec<f64> = samples.iter().map(|s| s.value).collect();
        let sum: f64 = vals.iter().sum();
        let cnt = vals.len() as u64;
        Ok(WindowAggregate {
            sample_count: cnt,
            avg: Some(sum / cnt as f64),
            sum: Some(sum),
            min: vals.iter().copied().reduce(f64::min),
            max: vals.iter().copied().reduce(f64::max),
            percentile_value: percentile_of(&vals, percentile),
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
        let query = CheckQuery {
            project_id,
            monitor_id,
            metric_name,
            from: window_start,
            to: window_end,
            step_scope,
            attributes: extra_attributes,
        };
        let entries = self.entries(&query);
        Ok(entries.into_iter().map(|(sample, _)| sample).collect())
    }

    async fn read_previous_check(
        &self,
        query: &CheckQuery<'_>,
    ) -> Result<Option<PreviousCheck>, String> {
        let mut entries = self.entries(query);
        entries.retain(|(sample, _)| sample.time < query.to);
        Ok(entries.pop().map(|(sample, attributes)| PreviousCheck {
            at: sample.time,
            value: sample.value,
            text: attributes.get(DNS_ANSWER_TEXT_ATTRIBUTE).cloned(),
        }))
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

    #[test]
    fn every_check_with_a_series_names_it() {
        for check_on in [
            check_on::PORT_DNS_LOOKUP_TIME,
            check_on::PORT_TCP_CONNECT_TIME,
            extra_check_on::LOAD_AVERAGE_1M,
            extra_check_on::LOAD_AVERAGE_5M,
            extra_check_on::LOAD_AVERAGE_15M,
        ] {
            let filter = Map::from_iter([("checkOn".to_string(), json!(check_on))]);
            assert!(metric_name_for_filter(&filter).is_some(), "{check_on}");
        }
    }

    /// A row written before a monitor's steps were kept apart is of its only step, and one
    /// written without a probe is of none.
    #[tokio::test]
    async fn rows_are_read_by_the_step_the_probe_and_the_disk_they_are_of() -> Result<(), String> {
        let reader = InMemoryMonitorSeriesReader::new();
        let monitor_id = Uuid::from_u128(1);
        let now = Utc::now();
        let rows = [
            (1.0, vec![]),
            (2.0, vec![(MONITOR_STEP_ID_ATTRIBUTE, "one")]),
            (3.0, vec![(MONITOR_STEP_ID_ATTRIBUTE, "two")]),
            (
                4.0,
                vec![
                    (MONITOR_STEP_ID_ATTRIBUTE, "one"),
                    (PROBE_ID_ATTRIBUTE, "a"),
                    (DISK_PATH_ATTRIBUTE, "/data"),
                ],
            ),
        ];
        for (value, attributes) in rows {
            let sample = SeriesSample {
                time: now,
                value,
                probe_id: None,
            };
            let attributes = attributes
                .into_iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect();
            reader.push(monitor_id, "series", sample, attributes);
        }
        let scope = |reads_rows_without_step| MonitorStepSeriesScope {
            monitor_step_id: "one".to_string(),
            reads_rows_without_step,
        };
        for (step_scope, attributes, values) in [
            (None, vec![], vec![1.0, 2.0, 3.0, 4.0]),
            (Some(scope(true)), vec![], vec![1.0, 2.0, 4.0]),
            (Some(scope(false)), vec![], vec![2.0, 4.0]),
            (None, vec![(PROBE_ID_ATTRIBUTE, "a")], vec![4.0]),
            (None, vec![(PROBE_ID_ATTRIBUTE, "")], vec![1.0, 2.0, 3.0]),
            (None, vec![(DISK_PATH_ATTRIBUTE, "/")], vec![]),
        ] {
            let attributes: Vec<(String, String)> = attributes
                .into_iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect();
            let found = reader
                .read_window_samples(
                    Uuid::nil(),
                    monitor_id,
                    "series",
                    now - ChronoDuration::minutes(1),
                    now,
                    step_scope.as_ref(),
                    &attributes,
                )
                .await?;
            let found: Vec<f64> = found.iter().map(|sample| sample.value).collect();
            assert_eq!(found, values, "{step_scope:?} {attributes:?}");
        }
        Ok(())
    }
}
