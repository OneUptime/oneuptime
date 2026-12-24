//! The statements that read a project's metric points for PromQL (Node's
//! `PromQLMetricSeriesSource.ts`).

use chrono::{TimeZone, Utc};
use ou_db_ch::{
    format_clickhouse_datetime, ChParamType, ClickHouseClient, ParamOptions, Statement,
};
use sqlx::PgPool;

use super::label_matchers::SelectorTest;
use super::label_origins::LabelOrigins;
use super::matcher_sql::{append_label_matchers, keys_of_labels};
use super::prom_http::{MAX_VALID_TIMESTAMP_MS, MIN_VALID_TIMESTAMP_MS};
use super::{AnalyticsApiState, StoredMetricsCache, TelemetryServiceFilter, PROMQL_MAX_FETCH_ROWS};

/// The most rows a list of label sets is made from, each with every label of its series.
const LABEL_SET_ROWS: usize = 20_000;

/// The most rows a list of label names or of one label's values is made from.
const LABEL_ROWS: usize = 100_000;

/// Where metric points and the catalogues of the projects' metrics are kept.
#[derive(Debug, Clone, Copy)]
pub(in crate::promql_loki) struct MetricStore<'a> {
    pub(in crate::promql_loki) client: &'a ClickHouseClient,
    /// None on an install without PostgreSQL.
    pub(in crate::promql_loki) pool: Option<&'a PgPool>,
    pub(in crate::promql_loki) catalogues: &'a StoredMetricsCache,
}

impl<'a> From<&'a AnalyticsApiState> for MetricStore<'a> {
    fn from(state: &'a AnalyticsApiState) -> Self {
        Self {
            client: &state.client,
            pool: state.pg_pool(),
            catalogues: &state.stored_metrics,
        }
    }
}

/// Whose metric points are read: a project's, of the services the caller may read.
#[derive(Debug, Clone, Copy)]
pub(in crate::promql_loki) struct MetricSource<'a> {
    pub(in crate::promql_loki) store: MetricStore<'a>,
    pub(in crate::promql_loki) project_id: &'a str,
    pub(in crate::promql_loki) service_filter: &'a TelemetryServiceFilter,
    /// Told what the labels of the series are made of, when someone asks for that.
    pub(in crate::promql_loki) origins: Option<&'a LabelOrigins>,
}

/// When the points read were taken, in milliseconds since 1970, both ends included.
#[derive(Debug, Clone, Copy)]
pub(in crate::promql_loki) struct ReadWindow {
    pub(in crate::promql_loki) start_ms: i64,
    pub(in crate::promql_loki) end_ms: i64,
}

impl ReadWindow {
    /// Adds the window to a statement's `WHERE`, a second wider at each end: `column` holds whole
    /// seconds, and when exactly a point was taken is told from its nanoseconds.
    fn append_to(self, stmt: &mut Statement, column: &str) {
        for (comparison, ms) in [
            (">=", self.start_ms.saturating_sub(1_000)),
            ("<=", self.end_ms.saturating_add(1_000)),
        ] {
            let at = Utc
                .timestamp_millis_opt(ms.clamp(MIN_VALID_TIMESTAMP_MS, MAX_VALID_TIMESTAMP_MS))
                .single()
                .unwrap_or_default();
            stmt.push_sql(&format!(" AND {column} {comparison} "));
            stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(at));
        }
    }
}

/// What is read of the series a selector picks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::promql_loki) enum Reading<'a> {
    /// Every point.
    Points,
    /// All of their labels, without the points.
    LabelSets,
    /// Which labels they have: the values read are not theirs.
    LabelNames,
    /// The values of one label.
    LabelValues(&'a str),
}

impl Reading<'_> {
    /// The most rows that are read.
    pub(in crate::promql_loki) const fn max_rows(self) -> usize {
        match self {
            Self::Points => PROMQL_MAX_FETCH_ROWS,
            Self::LabelSets => LABEL_SET_ROWS,
            Self::LabelNames | Self::LabelValues(_) => LABEL_ROWS,
        }
    }

    /// One row more than are read, which tells that there are more.
    fn append_limit(self, stmt: &mut Statement) {
        stmt.push_sql(&format!(" LIMIT {}", self.max_rows() + 1));
    }

    /// Adds the attributes that are read of a point, no more than its labels and `test` need: the
    /// fewer there are, the fewer rows its series is.
    fn append_attributes(self, stmt: &mut Statement, attributes: &str, test: &SelectorTest) {
        let tested = test.of_labels().map(|matcher| matcher.label.as_str());
        let (before, keys, after) = match self {
            Self::Points | Self::LabelSets => {
                stmt.push_sql(attributes);
                return;
            }
            Self::LabelNames => (
                "mapApply((k, v) -> (k, if(v = '' OR match(k, ",
                keys_of_labels(tested),
                "), v, '1')), ",
            ),
            Self::LabelValues(label) => (
                "mapFilter((k, v) -> match(k, ",
                keys_of_labels(tested.chain([label])),
                "), ",
            ),
        };
        stmt.push_sql(before);
        stmt.push_text_param(&keys, ParamOptions::plain());
        stmt.push_sql(&format!("{after}{attributes})"));
    }
}

/// Which measurements of incidents, alerts and scheduled maintenance are read.
#[derive(Debug, Clone, Copy)]
pub(in crate::promql_loki) enum Measurements<'a> {
    /// Those of these metrics.
    Of(&'a [String]),
    /// Those of every metric but these, to tell which there are. Only what was written of the
    /// window is read of them, not all that a project ever measured: one that was moved out of
    /// the window since is still told of.
    AllBut(&'a [String]),
}

/// The columns of a series' own row, read without its points: a value, a count and a sum if any of
/// its points has one, and each of its buckets and quantiles once, counting nothing.
const SERIES_COLUMNS: &str = "name, metricPointType, labelAttributes AS attributes, \
     any(pointValue) AS value, any(pointCount) AS histCount, any(pointSum) AS histSum, \
     groupUniqArrayArray(pointBounds) AS explicitBounds, \
     if(max(hasBuckets), arrayWithConstant(length(explicitBounds) + 1, 0), []) AS bucketCounts, \
     groupUniqArrayArray(pointQuantiles) AS summaryQuantiles, \
     arrayWithConstant(length(summaryQuantiles), 0) AS summaryValues";

impl MetricSource<'_> {
    /// Adds the table of metric points, and which are read: those of `window` the caller may read.
    pub(in crate::promql_loki) fn append_points(&self, stmt: &mut Statement, window: ReadWindow) {
        stmt.push_identifier(self.store.client.database());
        stmt.push_sql(".MetricItemV3 WHERE projectId = ");
        stmt.push_param(ChParamType::String, self.project_id);
        window.append_to(stmt, "time");
        // Points past their retention stay on disk until they are merged away.
        stmt.push_sql(" AND retentionDate >= now()");
        self.service_filter
            .append_to_statement(stmt, "primaryEntityId");
    }

    /// Adds the points of incidents, alerts and scheduled maintenance, which are written again
    /// while what they measure goes on: each as it was last written, in columns called `name` and
    /// `latest...`. Under a column's own name, ClickHouse would read what is worked out of every
    /// row where a row is filtered by that column.
    pub(in crate::promql_loki) fn append_latest_points(
        &self,
        stmt: &mut Statement,
        window: ReadWindow,
        measurements: Measurements<'_>,
    ) {
        stmt.push_sql(
            "(SELECT name, argMax(metricPointType, version) AS latestPointType, \
             argMax(time, version) AS latestTime, \
             argMax(timeUnixNano, version) AS latestTimeUnixNano, \
             argMax(attributes, version) AS latestAttributes, \
             argMax(value, version) AS latestValue, \
             argMax(retentionDate, version) AS latestRetentionDate, \
             argMax(isDeleted, version) AS latestDeleted FROM ",
        );
        stmt.push_identifier(self.store.client.database());
        stmt.push_sql(".MutableMetricItem WHERE projectId = ");
        stmt.push_param(ChParamType::String, self.project_id);
        self.service_filter
            .append_to_statement(stmt, "primaryEntityId");
        match measurements {
            Measurements::Of(names) => append_names(stmt, " AND name IN ", names),
            Measurements::AllBut(names) => {
                append_names(stmt, " AND name NOT IN ", names);
                window.append_to(stmt, "time");
            }
        }
        stmt.push_sql(
            " GROUP BY name, primaryEntityType, primaryEntityId, metricPointId) \
             WHERE latestDeleted = false AND latestRetentionDate >= now()",
        );
        // Asked of the last writing alone: a point may have been moved out of the window.
        window.append_to(stmt, "latestTime");
    }

    /// The statement that reads what `reading` takes of the metrics `names`.
    pub(in crate::promql_loki) fn points_statement(
        &self,
        names: &[String],
        test: &SelectorTest,
        window: ReadWindow,
        reading: Reading<'_>,
    ) -> Statement {
        let is_of_points = reading == Reading::Points;
        let mut stmt = Statement::new();
        if is_of_points {
            stmt.push_sql(
                "SELECT name, time, timeUnixNano, metricPointType, aggregationTemporality, value, \
                 count AS histCount, sum AS histSum, bucketCounts, explicitBounds, \
                 summaryQuantiles, summaryValues, attributes FROM ",
            );
        } else {
            stmt.push_sql(&format!(
                "SELECT {SERIES_COLUMNS} FROM (SELECT name, metricPointType, "
            ));
            reading.append_attributes(&mut stmt, "attributes", test);
            stmt.push_sql(
                " AS labelAttributes, value AS pointValue, count AS pointCount, sum AS pointSum, \
                 notEmpty(bucketCounts) AS hasBuckets, \
                 arraySlice(explicitBounds, 1, length(bucketCounts)) AS pointBounds, \
                 arraySlice(summaryQuantiles, 1, length(summaryValues)) AS pointQuantiles FROM ",
            );
        }
        self.append_points(&mut stmt, window);
        append_names(&mut stmt, " AND name IN ", names);
        append_label_matchers(&mut stmt, test, "attributes");
        if !is_of_points {
            stmt.push_sql(") GROUP BY name, metricPointType, labelAttributes");
        }
        reading.append_limit(&mut stmt);
        stmt
    }

    /// [`points_statement`](Self::points_statement) for the metrics of incidents, alerts and
    /// scheduled maintenance.
    pub(in crate::promql_loki) fn latest_points_statement(
        &self,
        names: &[String],
        test: &SelectorTest,
        window: ReadWindow,
        reading: Reading<'_>,
    ) -> Statement {
        let is_of_points = reading == Reading::Points;
        let mut stmt = Statement::new();
        if is_of_points {
            stmt.push_sql(
                "SELECT name, latestTime AS time, latestTimeUnixNano AS timeUnixNano, \
                 latestPointType AS metricPointType, latestValue AS value, \
                 latestAttributes AS attributes FROM ",
            );
        } else {
            stmt.push_sql("SELECT DISTINCT name, latestPointType AS metricPointType, ");
            reading.append_attributes(&mut stmt, "latestAttributes", test);
            stmt.push_sql(" AS attributes, toFloat64(0) AS value FROM ");
        }
        self.append_latest_points(&mut stmt, window, Measurements::Of(names));
        append_label_matchers(&mut stmt, test, "latestAttributes");
        if !is_of_points {
            stmt.push_sql(" AND isNotNull(latestValue)");
        }
        reading.append_limit(&mut stmt);
        stmt
    }
}

/// Adds `prefix` and a list of metric names, unless there are none.
pub(in crate::promql_loki) fn append_names(stmt: &mut Statement, prefix: &str, names: &[String]) {
    if !names.is_empty() {
        stmt.push_sql(prefix);
        stmt.push_text_array_param(names, ParamOptions::plain());
    }
}
