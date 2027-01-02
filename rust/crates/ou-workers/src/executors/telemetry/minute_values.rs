//! What a recording rule reads of a metric or of spans: a number for each minute.
//!
//! A data point of a gauge or a counter is one value. One of a histogram, an exponential histogram
//! or a summary holds many measurements, and its `value` is their sum: of those a rule records what
//! a chart and a metrics monitor show of the same metric.

use super::recording_rules::chained;
use chrono::{DateTime, Utc};
use ou_db_ch::{
    attribute_value_in, distribution_aware_aggregation_expression, measured_rows, AggregationType,
    MeasuredFigure, MeasuredPoints, MeasuredSteps, PercentileSamples, Statement,
    DISTRIBUTION_POINT_TYPES,
};

/// How a rule reads its sources: in which database, and for each value of which attribute.
pub(super) struct MinuteValues<'a> {
    pub(super) database: &'a str,
    pub(super) group_by: Option<&'a str>,
}

impl MinuteValues<'_> {
    /// `aggregate` of the rows of `table` that meet all `conditions`, in each minute.
    pub(super) fn of_rows(
        &self,
        table: &str,
        time_column: &str,
        aggregate: &str,
        conditions: &[Statement],
    ) -> Statement {
        let mut rows = self.table(table);
        rows.push_sql(" WHERE ");
        rows.append(&chained(conditions, " AND "));
        self.by_minute(time_column, "attributes", aggregate, &rows)
    }

    /// The aggregation a rule names, of the metric `name` in each minute from `from` until before
    /// `to`. `conditions` take the data points at any time, by their metric's name too; the first
    /// says whose they are.
    pub(super) fn of_metric(
        &self,
        name: impl AsRef<str>,
        aggregation: &str,
        (from, to): (DateTime<Utc>, DateTime<Utc>),
        conditions: &[Statement],
    ) -> Statement {
        let (name, aggregation) = (name.as_ref(), aggregation_of(aggregation));
        let taken_by = |conditions: &[Statement]| {
            let mut taken_by = Statement::new();
            for condition in conditions {
                taken_by.push_sql(" AND ");
                taken_by.append(condition);
            }
            taken_by
        };
        let (whose, others) = conditions.split_at(conditions.len().min(1));
        let (whose, others) = (taken_by(whose), taken_by(others));
        let table = self.table("MetricItemV3");
        let points = MeasuredPoints::between(table, &whose, others, from, to);
        let minute = Statement::from_sql("toStartOfMinute(time)");
        let mut kept = vec!["metricPointType"];
        kept.extend(self.group_by.map(|_| "attributes"));
        // Of a histogram sent as running totals, what was measured in each minute.
        let measured = measured_rows(
            &points,
            MeasuredSteps::From(&minute),
            MeasuredFigure::of(aggregation, name),
            &kept,
        );
        match aggregation.percentile_level() {
            Some(level) => self.percentile_of_metric(name, level, &measured),
            None => {
                let aggregate = of_data_points(aggregation);
                self.by_minute("time", "attributes", &aggregate, &measured)
            }
        }
    }

    /// The percentile `level` (0.95 for P95): of the measurements that a minute's data points hold
    /// between them, or else of their values, as it has always been worked out.
    fn percentile_of_metric(&self, name: &str, level: f64, measured: &Statement) -> Statement {
        let samples = PercentileSamples::of_metric(name, level);
        let holds_many = holds_many();
        let (holds_many, by_scrape) = match samples.scrape {
            // Each bucket of a Prometheus histogram is a counter that names its bound.
            Some(scrape) => (
                format!("max({holds_many} OR mapContains(attributes, 'le'))"),
                format!(" GROUP BY {scrape}, time"),
            ),
            None => (holds_many, String::new()),
        };
        let mut rows = Statement::from_sql(format!(
            "(SELECT time, {holds_many} AS __holds_many, {} FROM ",
            samples.select
        ));
        rows.append(measured);
        rows.push_sql(&format!(
            "{by_scrape}) ARRAY JOIN __samples AS __sample WHERE {}",
            PercentileSamples::COUNTED
        ));
        let of_measurements = PercentileSamples::percentile(level);
        let percentile = format!(
            "toFloat64(if(max(__holds_many), {of_measurements}, quantile({level})(__sample.1)))"
        );
        self.by_minute("time", "__series", &percentile, &rows)
    }

    fn table(&self, name: &str) -> Statement {
        let mut table = Statement::new();
        table.push_identifier(self.database);
        table.push_sql(&format!(".{name}"));
        table
    }

    /// `aggregate` of `rows` in each minute, as `bucket_epoch`, `gval` and `val`.
    fn by_minute(
        &self,
        time_column: &str,
        attributes: &str,
        aggregate: &str,
        rows: &Statement,
    ) -> Statement {
        let mut statement = Statement::from_sql(format!(
            "SELECT toInt64(toUnixTimestamp(toStartOfMinute({time_column}))) AS bucket_epoch, "
        ));
        match self.group_by {
            Some(key) => statement.append(&attribute_value_in(attributes, key)),
            None => statement.push_sql("''"),
        };
        statement.push_sql(&format!(" AS gval, {aggregate} AS val FROM "));
        statement.append(rows);
        statement.push_sql(" GROUP BY bucket_epoch, gval ORDER BY bucket_epoch ASC");
        statement
    }
}

/// The aggregation a rule names; the sum for a name that is none.
fn aggregation_of(name: &str) -> AggregationType {
    match name {
        "Avg" | "avg" => AggregationType::Avg,
        "Count" | "count" => AggregationType::Count,
        "Min" | "min" => AggregationType::Min,
        "Max" | "max" => AggregationType::Max,
        "P50" | "p50" => AggregationType::P50,
        "P75" | "p75" => AggregationType::P75,
        "P90" | "p90" => AggregationType::P90,
        "P95" | "p95" => AggregationType::P95,
        "P99" | "p99" => AggregationType::P99,
        _ => AggregationType::Sum,
    }
}

/// Whether a data point holds many measurements.
fn holds_many() -> String {
    let types = DISTRIBUTION_POINT_TYPES.join("', '");
    format!("ifNull(metricPointType, '') IN ('{types}')")
}

/// A sum, an average, a number, a minimum or a maximum of a minute's data points. Where any of
/// them holds many measurements it is that of the measurements, among which a data point of a gauge
/// or a counter is one. Without any, it is worked out as it has always been.
fn of_data_points(aggregation: AggregationType) -> String {
    let of_values = match aggregation {
        // Also those that only say that their series ended.
        AggregationType::Count => "count()".to_string(),
        other => other.to_sql_expression("value"),
    };
    let holds_many = holds_many();
    let any_holds_many = match aggregation {
        // The value of each data point is the sum of its measurements already.
        AggregationType::Sum => return format!("toFloat64({of_values})"),
        // Measurements whose sum is not said have no average, and it is not 0.
        AggregationType::Avg => format!("countIf({holds_many} AND isNotNull(value)) > 0"),
        _ => format!("countIf({holds_many}) > 0"),
    };
    let of_measurements = distribution_aware_aggregation_expression(aggregation, "value");
    format!("toFloat64(if({any_holds_many}, {of_measurements}, {of_values}))")
}
