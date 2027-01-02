//! When a formula reads a query without a point in a step as 0 (`MetricZeroFill.ts`).
//!
//! A query that counts what happened - the sum or the count of a counter or a histogram - has no
//! point where nothing happened: while every request fails, nothing sends a point of the good
//! ones. Their share is 0% then and not "no data", or a monitor of it would be silent while
//! everything fails. Anything else without a point stays unknown: a gauge that was not read is
//! not 0, nothing has no average, and what kind of metric it is, is never guessed.

use chrono::DateTime;
use std::collections::{HashMap, HashSet};

/// How long after a step ends its last points may still wait to be stored
/// (`INGEST_BACKLOG_ALLOWANCE_MS`). A 0 read before that would close an alert which its own data
/// keeps open, and open it again a minute later.
const SETTLE_MS: i64 = 60_000;

/// What the catalogue of metrics (`MetricType`) says of one.
#[derive(Debug, Clone, Default)]
pub struct MetricCatalogEntry {
    pub unit: Option<String>,
    pub is_monotonic: Option<bool>,
    pub aggregation_temporality: Option<String>,
}

impl MetricCatalogEntry {
    /// Whether the metric's points say how often something happened, since the point before or
    /// since its process started, and are missing where nothing did. An up-down counter holds a
    /// level, and a gauge has no temporality.
    fn counts_what_happened(&self) -> bool {
        match self.aggregation_temporality.as_deref() {
            Some("Delta") => true,
            Some("Cumulative") => self.is_monotonic != Some(false),
            _ => false,
        }
    }
}

/// The entries of the metrics that a step reads, whatever the case of their names.
#[derive(Debug, Clone, Default)]
pub struct MetricCatalog(HashMap<String, MetricCatalogEntry>);

impl MetricCatalog {
    fn entry(&self, metric_name: &str) -> Option<&MetricCatalogEntry> {
        self.0.get(&metric_name.trim().to_lowercase())
    }

    /// The unit the metric's source says its values are in.
    pub(crate) fn declared_unit(&self, metric_name: &str) -> Option<&str> {
        self.entry(metric_name)?.unit.as_deref()
    }

    /// Whether a query has no point in a step where nothing happened: it is read as a sum or a
    /// count, of a metric that counts what happened.
    pub(crate) fn is_counting(&self, metric_name: &str, aggregation: Option<&str>) -> bool {
        is_total(aggregation)
            && self
                .entry(metric_name)
                .is_some_and(MetricCatalogEntry::counts_what_happened)
    }
}

impl FromIterator<(String, MetricCatalogEntry)> for MetricCatalog {
    fn from_iter<T: IntoIterator<Item = (String, MetricCatalogEntry)>>(entries: T) -> Self {
        let entries = entries.into_iter();
        Self(
            entries
                .map(|(name, entry)| (name.trim().to_lowercase(), entry))
                .collect(),
        )
    }
}

/// Whether a query adds up or counts what it reads, so that nothing is 0 of it.
pub(crate) fn is_total(aggregation: Option<&str>) -> bool {
    matches!(aggregation, Some("Sum" | "Count"))
}

/// Which queries of a step count what happened, and up to when their points are known to be in.
/// The default fills nothing.
#[derive(Debug, Clone, Default)]
pub struct ZeroFill {
    /// The queries, by the name a formula calls them.
    counting: HashSet<String>,
    /// The start of the last step that is over and whose points are in.
    settled_until_ms: Option<i64>,
}

impl ZeroFill {
    /// For steps of `step_ms` read up to `read_until_ms`: a step is over for a while before a
    /// missing point of it means anything. A read of the whole window as one value (`None`) has
    /// no such step.
    pub fn new(
        step_ms: Option<i64>,
        read_until_ms: i64,
        counting: impl IntoIterator<Item = String>,
    ) -> Self {
        Self {
            counting: counting.into_iter().map(|name| name_of(&name)).collect(),
            settled_until_ms: step_ms.map(|step_ms| read_until_ms - SETTLE_MS - step_ms),
        }
    }

    pub(crate) fn is_counting(&self, name: &str) -> bool {
        self.counting.contains(name)
    }

    /// Whether all points of the step that starts at `timestamp` are in.
    pub(crate) fn is_settled(&self, timestamp: &str) -> bool {
        let start = DateTime::parse_from_rfc3339(timestamp).ok();
        start
            .zip(self.settled_until_ms)
            .is_some_and(|(start, until)| start.timestamp_millis() <= until)
    }
}

/// The name a formula calls a query by, from the query's alias.
pub(crate) fn name_of(alias: &str) -> String {
    alias.trim().trim_start_matches('$').to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metric_formula::{evaluate_metric_formula, MetricPoint, NamedMetricSeries};
    use serde::Deserialize;
    use std::collections::BTreeMap;

    /// The start of a step, by its place in the window, with a value and the series it is of.
    type Point = (i64, f64, BTreeMap<String, String>);

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Answers {
        end_ms: i64,
        catalog: Vec<CatalogRow>,
        cases: Vec<Case>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct CatalogRow {
        name: String,
        is_monotonic: Option<bool>,
        aggregation_temporality: Option<String>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Case {
        case: String,
        formulas: Vec<String>,
        #[serde(default)]
        reads_whole_window: bool,
        queries: Vec<Query>,
        /// The points Node's evaluator gives for each formula.
        answers: Vec<Vec<PointRow>>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Query {
        alias: String,
        metric: String,
        aggregation: String,
        #[serde(default)]
        group_by: Vec<String>,
        #[serde(default)]
        is_cut: bool,
        points: Vec<PointRow>,
    }

    /// A point as the fixture writes it: without labels when it is of no series.
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum PointRow {
        OfSeries(i64, f64, BTreeMap<String, String>),
        Alone(i64, f64),
    }

    impl PointRow {
        fn read(&self) -> Point {
            match self {
                Self::OfSeries(step, value, labels) => (*step, *value, labels.clone()),
                Self::Alone(step, value) => (*step, *value, BTreeMap::new()),
            }
        }
    }

    const STEP_MS: i64 = 60_000;

    /// Ten steps of a minute, of which the last one ends when the read does.
    #[test]
    fn a_formula_reads_a_missing_point_as_node_does() -> Result<(), Box<dyn std::error::Error>> {
        let answers: Answers =
            serde_json::from_str(include_str!("../tests/fixtures/node_formulas.json"))?;
        let start_ms = answers.end_ms - 10 * STEP_MS;
        let catalog: MetricCatalog = answers
            .catalog
            .iter()
            .map(|row| {
                let entry = MetricCatalogEntry {
                    unit: None,
                    is_monotonic: row.is_monotonic,
                    aggregation_temporality: row.aggregation_temporality.clone(),
                };
                (row.name.clone(), entry)
            })
            .collect();
        for case in &answers.cases {
            let counting = case.queries.iter().filter(|query| {
                !query.is_cut && catalog.is_counting(&query.metric, Some(&query.aggregation))
            });
            let zero_fill = ZeroFill::new(
                (!case.reads_whole_window).then_some(STEP_MS),
                answers.end_ms,
                counting.map(|query| query.alias.clone()),
            );
            let mut series = Vec::new();
            for query in &case.queries {
                let mut points = Vec::new();
                for (step, value, attributes) in query.points.iter().map(PointRow::read) {
                    let time = DateTime::from_timestamp_millis(start_ms + step * STEP_MS);
                    points.push(MetricPoint {
                        timestamp: time.ok_or("no time")?.to_rfc3339(),
                        value,
                        attributes: attributes.into(),
                    });
                }
                series.push(NamedMetricSeries {
                    alias: query.alias.clone(),
                    points,
                    is_grouped: !query.group_by.is_empty(),
                });
            }
            for (place, (formula, expected)) in case.formulas.iter().zip(&case.answers).enumerate()
            {
                let points =
                    evaluate_metric_formula(formula, &series, &zero_fill).unwrap_or_default();
                let mut given: Vec<Point> = Vec::new();
                for point in &points {
                    let time = DateTime::parse_from_rfc3339(&point.timestamp)?;
                    let step = (time.timestamp_millis() - start_ms) / STEP_MS;
                    given.push((step, point.value, (*point.attributes).clone()));
                }
                let expected: Vec<Point> = expected.iter().map(PointRow::read).collect();
                assert_eq!(given, expected, "{}: {formula}", case.case);
                series.push(NamedMetricSeries {
                    alias: format!("f{place}"),
                    points,
                    is_grouped: false,
                });
            }
        }
        Ok(())
    }
}
