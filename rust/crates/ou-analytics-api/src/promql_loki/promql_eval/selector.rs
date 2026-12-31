//! Which series a selector picks, and their reading from ClickHouse (Node's
//! `PromQLMetricSeriesSource.ts`).
//!
//! Every read is the project's own and holds to the services its caller may read, so a query
//! reaches exactly the points the Metrics explorer would show the same caller.

use std::collections::{BTreeMap, BTreeSet};

use futures::future::try_join_all;
use ou_db_ch::{
    is_mutable_metric_name, ClickHouseError, QuerySettings, Statement, TimeoutOverflowMode,
};

use super::limits::SampleCount;
use super::PromEvalError;
use crate::promql_loki::label_matchers::SelectorTest;
use crate::promql_loki::metric_catalog::{
    found_in_time, held_metrics, stored_metrics, unlisted_metrics,
};
use crate::promql_loki::metric_names::{
    canonical_names, dotted_requests, is_name_of, resolve_metric_name, resolve_unlisted_name,
    LabelMap, MetricRequest, StoredMetric,
};
use crate::promql_loki::metric_rows::SeriesGatherer;
use crate::promql_loki::metric_sql::{
    MetricSource, ReadWindow, Reading, MAX_READING_SECONDS, READING_TOOK_TOO_LONG,
};
use crate::promql_loki::{VectorSelector, PROMQL_MAX_FETCH_ROWS};

pub(in crate::promql_loki) type LogStreamMap = BTreeMap<String, (LabelMap, Vec<[String; 2]>)>;

/// A single evaluated time-series sample point.
#[derive(Debug, Clone, Copy)]
pub struct SamplePoint {
    /// Timestamp in Unix epoch milliseconds.
    pub ts_ms: i64,
    /// Numeric sample value.
    pub value: f64,
}

/// An evaluated time series with its label set and ordered samples.
#[derive(Debug, Clone)]
pub struct EvalSeries {
    /// Metric/stream labels.
    pub labels: LabelMap,
    /// Ordered sample points.
    pub samples: Vec<SamplePoint>,
}

/// A series as it was read, oldest sample first.
#[derive(Debug, Clone)]
pub(in crate::promql_loki) struct RawSeries {
    pub(in crate::promql_loki) labels: LabelMap,
    pub(in crate::promql_loki) samples: Vec<SamplePoint>,
    /// When it ended, as its sender said (OTLP's `FLAG_NO_RECORDED_VALUE`, #11647): it has no
    /// value from then to its next sample.
    pub(in crate::promql_loki) stale_timestamps_ms: Vec<i64>,
}

pub(in crate::promql_loki) fn labels_signature(labels: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    for (k, v) in labels {
        out.push_str(k);
        out.push('=');
        out.push_str(v);
        out.push('\x1f');
    }
    out
}

/// The series a selector picks, sorted by their labels.
#[derive(Debug, Default)]
pub(in crate::promql_loki) struct Selected {
    pub(in crate::promql_loki) series: Vec<RawSeries>,
    /// Whether every row was read that they are made from. Points are never read in part.
    pub(in crate::promql_loki) is_complete: bool,
}

/// The series a selector with no written name picks of `metrics`: each under the one name
/// Prometheus gives it, so a pattern reads none twice.
pub(in crate::promql_loki) fn requests_by_pattern<'a>(
    test: &SelectorTest,
    metrics: impl Iterator<Item = &'a StoredMetric>,
) -> Vec<MetricRequest> {
    let mut requests = Vec::new();
    for metric in metrics {
        for (series_name, kind) in canonical_names(metric) {
            if test.accepts_name(&series_name) {
                requests.push(MetricRequest {
                    stored_name: metric.name.clone(),
                    kind,
                    series_name,
                });
            }
        }
    }
    requests
}

/// The series that `name`, written out, may mean, whether the catalogue `stored` lists a metric of
/// that name or not, and whether it does.
pub(in crate::promql_loki) fn requests_by_name(
    name: &str,
    stored: &[StoredMetric],
) -> (Vec<MetricRequest>, bool) {
    let mut requests = resolve_metric_name(name, stored);
    let is_listed = stored.iter().any(|metric| is_name_of(name, metric));
    if !is_listed {
        let guessed = new_requests(&requests, dotted_requests(name));
        requests.extend(guessed);
    }
    (requests, is_listed)
}

/// The requests of `more` that are not in `requests` already.
fn new_requests(requests: &[MetricRequest], more: Vec<MetricRequest>) -> Vec<MetricRequest> {
    more.into_iter()
        .filter(|request| !requests.contains(request))
        .collect()
}

impl MetricSource<'_> {
    /// Reads the series `selector` picks in `window`: refused if one of its patterns is none, or
    /// if they have more points than one query may read.
    pub(in crate::promql_loki) async fn select(
        &self,
        selector: &VectorSelector,
        window: ReadWindow,
        reading: Reading<'_>,
    ) -> Result<Selected, PromEvalError> {
        let test = SelectorTest::of(selector).map_err(PromEvalError::BadData)?;
        let stored = stored_metrics(self.store, self.project_id).await?;
        let Some(name) = test.written_name() else {
            let held = held_metrics(self, window, &stored).await;
            let unlisted = unlisted_metrics(&found_in_time(held, !stored.is_empty())?.entries);
            let requests = requests_by_pattern(&test, stored.iter().chain(&unlisted));
            return self.read(&test, &requests, window, reading).await;
        };
        if !test.accepts_name(name) {
            // Another matcher refuses the name.
            return self.read(&test, &[], window, reading).await;
        }

        let (requests, is_listed) = requests_by_name(name, &stored);
        let selected = self.read(&test, &requests, window, reading).await?;
        if is_listed || !selected.series.is_empty() {
            return Ok(selected);
        }
        // The catalogue does not list every metric, and not each as OpenTelemetry writes names.
        let held = found_in_time(held_metrics(self, window, &stored).await, true)?;
        let found = resolve_unlisted_name(name, &unlisted_metrics(&held.entries));
        let found = new_requests(&requests, found);
        if found.is_empty() {
            return Ok(selected);
        }
        self.read(&test, &found, window, reading).await
    }

    /// Reads the series of `requests` that `test` keeps.
    async fn read(
        &self,
        test: &SelectorTest,
        requests: &[MetricRequest],
        window: ReadWindow,
        reading: Reading<'_>,
    ) -> Result<Selected, PromEvalError> {
        let names: BTreeSet<&String> = requests
            .iter()
            .map(|request| &request.stored_name)
            .collect();
        let (rewritten, kept): (Vec<String>, Vec<String>) = names
            .into_iter()
            .cloned()
            .partition(|name| is_mutable_metric_name(name));
        let mut statements = Vec::with_capacity(2);
        if !kept.is_empty() {
            statements.push(self.points_statement(&kept, test, window, reading));
        }
        if !rewritten.is_empty() {
            statements.push(self.latest_points_statement(&rewritten, test, window, reading));
        }
        if let Reading::Points(samples) = reading {
            let gatherer = SeriesGatherer::new(test, requests, window, self.origins);
            return self.read_points(&statements, gatherer, samples).await;
        }
        // The rows of a list say no times.
        let any_time = ReadWindow {
            start_ms: i64::MIN,
            ..window
        };
        let gatherer = SeriesGatherer::new(test, requests, any_time, None);
        self.read_labels(&statements, gatherer, reading.max_rows())
            .await
    }

    /// The series of the points that `statements` read, refused if there are more points than one
    /// selector may read. They are worked into their series as they come: their rows would take
    /// many times the room.
    async fn read_points(
        &self,
        statements: &[Statement],
        mut gatherer: SeriesGatherer<'_>,
        samples: &SampleCount,
    ) -> Result<Selected, PromEvalError> {
        let settings = QuerySettings {
            max_execution_time_secs: Some(MAX_READING_SECONDS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            bound_scan_memory: true,
            optimize_move_to_prewhere: Some(true),
            ..QuerySettings::default()
        };
        let failed = |error| match error {
            ClickHouseError::Timeout(_) => {
                PromEvalError::Timeout(READING_TOOK_TOO_LONG.to_string())
            }
            error => error.into(),
        };
        let client = self.store.client;
        let mut points = 0;
        for statement in statements {
            let rows = client.stream_statement_json_rows(statement, &settings);
            let mut rows = rows.await.map_err(failed)?;
            while let Some(row) = rows.next_row().await.map_err(failed)? {
                points += gatherer.add(&row, samples)?;
                if points > PROMQL_MAX_FETCH_ROWS {
                    return Err(PromEvalError::Execution(
                        "The query reads more than 1,000,000 metric points. Add label matchers, \
                         shorten the time range, or use a larger step."
                            .to_string(),
                    ));
                }
            }
        }
        Ok(Selected {
            series: gatherer.finish(),
            is_complete: true,
        })
    }

    /// The series whose label sets `statements` read, as far as `max_rows` of each tell.
    async fn read_labels(
        &self,
        statements: &[Statement],
        mut gatherer: SeriesGatherer<'_>,
        max_rows: usize,
    ) -> Result<Selected, PromEvalError> {
        let settings = QuerySettings::interactive();
        let client = self.store.client;
        let reads = statements
            .iter()
            .map(|statement| client.query_statement_json_values(statement, &settings));
        let mut is_complete = true;
        for rows in try_join_all(reads).await? {
            is_complete &= rows.len() <= max_rows;
            for row in &rows {
                // A list holds no samples.
                gatherer.add(row, &SampleCount::default())?;
            }
        }
        Ok(Selected {
            series: gatherer.finish(),
            is_complete,
        })
    }
}
