//! When the data of a metric monitor's series arrived (`MetricSeriesArrivals.ts`).
//!
//! A metric row says when its source measured (`time`) and when OneUptime wrote it
//! (`createdAt`). "All Values", "Average" and the forecasts must tell a series whose data stopped
//! from one whose data is late - a source late by design, a collector whose clock runs behind -
//! and only `createdAt` can: the rows of a late series keep arriving. It is read only when it can
//! change a verdict: a criteria of the step asks how fresh its data is, and some series of the
//! query ended more than one data point before the window did.

use super::{is_unknown_column_error, json_f64, TelemetryMonitorEvaluator};
use crate::criteria_types::{extra_check_on, judges_freshness};
use crate::grouping::{compute_series_fingerprint, WHOLE_MONITOR_FINGERPRINT};
use crate::infra_scoping::{attribute_of_row, METRIC_ROW_HAS_VALUE_SQL};
use crate::metric_eval::{MetricSeriesArrival, SeriesArrivalRead};
use crate::metric_formula::{formula_variables, MetricPoint};
use crate::metric_zero_fill::{name_of, ZeroFill};
use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// The most series one read says the arrivals of. One past it is judged by its data points'
/// times alone.
const MAX_ARRIVAL_ROWS: usize = 50_000;

/// When each series of one query got its data, by fingerprint: a query that is not grouped has
/// one, the whole monitor's.
#[derive(Debug, Clone, Default)]
pub(super) struct QueryArrivals(HashMap<String, MetricSeriesArrival>);

/// What a query read, and what of it: its arrivals are read with the same filters.
pub(super) struct ArrivalQuery<'a> {
    pub(super) where_clauses: &'a [String],
    /// The attributes the rows are grouped by, and the label each is in a series.
    pub(super) group_by: &'a [String],
    pub(super) labels: &'a [String],
    pub(super) points: &'a [MetricPoint],
    pub(super) window_end: DateTime<Utc>,
    pub(super) data_point_ms: i64,
}

/// Whether any criteria of a step asks how fresh its metric data is.
pub(super) fn step_judges_freshness(step: &Map<String, Value>) -> bool {
    let list = |of: Option<&Value>| of.and_then(Value::as_array).cloned().unwrap_or_default();
    let instances = step
        .get("monitorCriteria")
        .and_then(|criteria| criteria.pointer("/value/monitorCriteriaInstanceArray"));
    list(instances).iter().any(|criteria| {
        list(criteria.pointer("/value/filters"))
            .iter()
            .filter_map(Value::as_object)
            .any(|filter| {
                filter.get("checkOn").and_then(Value::as_str) == Some(extra_check_on::METRIC_VALUE)
                    && judges_freshness(filter)
            })
    })
}

/// Whether some series of a query ended more than one data point before the window did. One
/// within a data point of it is fresh however it is judged, so a monitor whose data keeps up
/// costs no read.
fn is_read_behind(query: &ArrivalQuery<'_>) -> bool {
    let mut newest_by_series: HashMap<_, i64> = HashMap::new();
    for point in query.points {
        if let Ok(time) = DateTime::parse_from_rfc3339(&point.timestamp) {
            let newest = newest_by_series
                .entry(&point.attributes)
                .or_insert(i64::MIN);
            *newest = (*newest).max(time.timestamp_millis());
        }
    }
    let window_end_ms = query.window_end.timestamp_millis();
    newest_by_series
        .into_values()
        .any(|newest| window_end_ms - (newest + query.data_point_ms) > query.data_point_ms)
}

/// The statement that reads when each series' rows arrived, folded to a row per series.
fn arrivals_sql(query: &ArrivalQuery<'_>, has_value_sql: &str) -> String {
    let keys = query.group_by.iter().enumerate();
    let group_columns: String = keys
        .map(|(index, key)| format!(", {} AS g_{index}", attribute_of_row("attributes", key)))
        .collect();
    let grouped = if query.group_by.is_empty() {
        // An empty window would otherwise read one row of zeros.
        "HAVING count() > 0".to_string()
    } else {
        let columns: Vec<String> = (0..query.group_by.len())
            .map(|index| format!("g_{index}"))
            .collect();
        format!("GROUP BY {}", columns.join(", "))
    };
    format!(
        "SELECT toUnixTimestamp(max(createdAt)) AS newestArrival, \
                toUnixTimestamp(min(createdAt)) AS oldestArrival, \
                uniq(toStartOfMinute(createdAt)) AS arrivalMinutes, \
                toUnixTimestamp(argMax(createdAt, time)) AS newestPointArrival, \
                toUnixTimestamp64Milli(toDateTime64(max(time), 3)) AS newestPointTimeMs\
                {group_columns} \
         FROM MetricItemV3 WHERE {} AND {has_value_sql} {grouped} LIMIT {MAX_ARRIVAL_ROWS}",
        query.where_clauses.join(" AND "),
    )
}

impl TelemetryMonitorEvaluator {
    /// When each series of a query got its data, or `None` when that cannot change a verdict or
    /// cannot be read: its series are then judged by their data points' times alone.
    pub(super) async fn read_query_arrivals(
        &self,
        query: &ArrivalQuery<'_>,
    ) -> Option<QueryArrivals> {
        if !is_read_behind(query) {
            return None;
        }
        let rows = match self
            .query_rows(&arrivals_sql(query, METRIC_ROW_HAS_VALUE_SQL))
            .await
        {
            Err(err) if is_unknown_column_error(&err) => {
                self.query_rows(&arrivals_sql(query, "value IS NOT NULL"))
                    .await
            }
            rows => rows,
        };
        let rows = match rows {
            Ok(rows) => rows,
            Err(err) => {
                tracing::error!(
                    error = %err,
                    "Could not read when the metric monitor's data arrived; its series are judged by their data points' times alone."
                );
                return None;
            }
        };
        // Up to the end of the window, as the data points' own freshness is: rows that still wait
        // in OneUptime's own queue never make a series look stopped.
        let as_of_ms = Utc::now().min(query.window_end).timestamp_millis();
        let arrivals = rows.iter().filter_map(|row| {
            let arrival = MetricSeriesArrival::from_read(as_of_ms, arrival_read_of(row)?)?;
            Some((fingerprint_of(row, query.labels), arrival))
        });
        Some(QueryArrivals(arrivals.collect()))
    }
}

fn arrival_read_of(row: &Value) -> Option<SeriesArrivalRead> {
    let number = |column: &str| json_f64(row.get(column));
    let seconds = |column: &str| number(column).map(|seconds| seconds * 1_000.0);
    Some(SeriesArrivalRead {
        newest_arrival_ms: seconds("newestArrival")?,
        oldest_arrival_ms: seconds("oldestArrival")?,
        arrival_minutes: number("arrivalMinutes")?,
        newest_point_arrival_ms: seconds("newestPointArrival")?,
        newest_point_time_ms: number("newestPointTimeMs")?,
    })
}

/// The fingerprint the series breakdown knows a row's series by.
fn fingerprint_of(row: &Value, labels: &[String]) -> String {
    let labels: Map<String, Value> = labels
        .iter()
        .enumerate()
        .filter_map(|(index, label)| {
            let value = row.get(format!("g_{index}"))?.as_str()?;
            Some((label.clone(), Value::String(value.to_string())))
        })
        .collect();
    compute_series_fingerprint(&labels)
}

/// When one series got the data of each query and formula of a step, in their order, as a
/// response carries it (`metricResultArrivals`). A query that is not grouped has the same data
/// for every series. `None` when nothing was read for the series.
pub(super) fn slot_arrivals(
    queries: &[(String, Option<QueryArrivals>)],
    formulas: &[(String, String)],
    zero_fill: &ZeroFill,
    fingerprint: &str,
) -> Option<Value> {
    let mut by_name: HashMap<String, Option<MetricSeriesArrival>> = HashMap::new();
    let mut slots: Vec<Option<MetricSeriesArrival>> = Vec::new();
    for (alias, arrivals) in queries {
        let arrival = arrivals.as_ref().and_then(|QueryArrivals(by_series)| {
            let own = by_series.get(fingerprint);
            own.or_else(|| by_series.get(WHOLE_MONITOR_FINGERPRINT))
                .copied()
        });
        slots.push(arrival);
        by_name.insert(name_of(alias), arrival);
    }
    for (alias, formula) in formulas {
        // While nothing happens, a query that counts what happened gets no data, and the formula
        // is no less fresh for it: its points are timed by the other queries.
        let (counts, others): (Vec<String>, Vec<String>) = formula_variables(formula)
            .into_iter()
            .partition(|name| zero_fill.is_counting(name));
        let arrival_of = |name: &String| by_name.get(name).copied().flatten();
        let arrival = if others.is_empty() {
            MetricSeriesArrival::freshest(counts.iter().map(arrival_of))
        } else {
            MetricSeriesArrival::combined(others.iter().map(arrival_of))
        };
        slots.push(arrival);
        by_name.insert(name_of(alias), arrival);
    }
    slots.iter().any(Option::is_some).then(|| json!(slots))
}
