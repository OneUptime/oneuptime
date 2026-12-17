//! Metrics: one aggregated over time, as one number for each bucket or as one series for each
//! value of its attributes (`Common/Server/Utils/AI/Toolbox/{MetricTools,GroupedMetricSeries}.ts`).

use std::cmp::Ordering;
use std::collections::HashMap;

use chrono::{DateTime, Utc};
use ou_sandbox::js::value::number_to_js_string;
use ou_schema_ir::find_ch_table;
use serde_json::{json, Map, Value};

use super::args::{iso, Args, TimeRange};
use super::attributes::{attribute_filter, group_by, plan_read, Interval};
use super::azure_metrics::choose_aggregation;
use super::citation::{window_words, CitationTarget};
use super::error::ToolError;
use super::read::{between, moment, number, rows_of, wire_date, Reader};
use super::serialize::{serialize_rows, Row, HIDE_ALL};
use super::ToolOutput;

/// How a metric may be aggregated (`AggregationType`).
const AGGREGATIONS: [&str; 10] = [
    "Max", "Min", "Sum", "Avg", "Count", "P50", "P75", "P90", "P95", "P99",
];

/// Whether `name` is one of [`AGGREGATIONS`].
pub(super) fn is_aggregation(name: &str) -> bool {
    AGGREGATIONS.contains(&name)
}

/// The most series one grouped read hands back, the highest peak first.
const MAX_SERIES: usize = 10;

/// How a bucket with no data reads in a trend.
const TREND_GAP: &str = "\u{b7}";

/// What a tool that needs a metric's name says without one.
pub(super) const METRIC_NAME_REQUIRED: &str =
    "metricName is required. Use lookup_context with type 'metricNames' to discover metric names.";

/// A read of the metrics' aggregate route (`MetricService.aggregateBy`), as the caller.
pub(super) async fn aggregate(
    read: Reader<'_>,
    aggregation: &str,
    query: &Map<String, Value>,
    window: TimeRange,
    more: Value,
) -> Result<Value, ToolError> {
    let crud_path = find_ch_table("MetricItemV3")
        .and_then(|table| table.crud_api_path)
        .ok_or_else(|| ToolError::bad_data("Metrics cannot be read."))?;
    let mut aggregate_by = json!({
        "aggregateColumnName": "value",
        "aggregationTimestampColumnName": "time",
        "aggregationType": aggregation,
        "startTimestamp": wire_date(window.start),
        "endTimestamp": wire_date(window.end),
        "query": query,
        "limit": 200,
        "skip": 0,
    });
    if let (Some(request), Value::Object(more)) = (aggregate_by.as_object_mut(), more) {
        request.extend(more);
    }
    read.post(
        &format!("/api{crud_path}/aggregate"),
        json!({ "aggregateBy": aggregate_by }),
    )
    .await
}

/// `query_metrics`: one metric over time, aggregated.
pub(super) async fn query_metrics(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let metric = args
        .string("metricName")
        .ok_or_else(|| ToolError::bad_data(METRIC_NAME_REQUIRED))?;
    let window = args.time_range(24, 30)?;
    let requested = args.string("aggregationType");
    if let Some(requested) = requested.filter(|requested| !is_aggregation(requested)) {
        return Err(ToolError::bad_data(format!(
            "Invalid aggregationType: {requested}"
        )));
    }
    let filter = attribute_filter(&args)?;
    let plan = plan_read(metric, filter.as_ref(), group_by(&args)?);
    let interval = match plan.group_by.is_empty() {
        true => Interval::for_window(window),
        false => Interval::for_trend(window),
    };
    let chosen = choose_aggregation(requested, metric, filter.as_ref(), interval);

    let mut query = Map::from_iter([
        ("name".to_owned(), json!(metric)),
        ("time".to_owned(), between(window.start, window.end)),
    ]);
    if let Some(filter) = filter {
        query.insert("attributes".to_owned(), Value::Object(filter));
    }
    if let Some(entity) = args.string("entityId") {
        query.insert("primaryEntityId".to_owned(), json!(entity));
    }
    let plan_note: Vec<String> = [plan.note, chosen.explanation]
        .into_iter()
        .filter(|note| !note.is_empty())
        .collect();

    if !plan.group_by.is_empty() {
        let grouped = read_grouped(
            read,
            &chosen.aggregation,
            &query,
            plan.group_by,
            interval,
            window,
        )
        .await?;
        let mut result = serialize_rows(&grouped.rows(), HIDE_ALL);
        let notes: Vec<String> = plan_note
            .into_iter()
            .chain([grouped.description()])
            .chain(interval.calendar_note())
            .collect();
        result.text = format!("{}\n{}", result.text, notes.join("\n"));
        result.is_truncated |= grouped.is_cut;
        return Ok(ToolOutput::of(
            result,
            format!(
                "{}({metric}) by {}, {}",
                chosen.aggregation,
                grouped.by(),
                window_words(window.start, window.end)
            ),
            CitationTarget::page("Metrics"),
        ));
    }

    let answer = aggregate(read, &chosen.aggregation, &query, window, Value::Null).await?;
    let rows: Vec<Row> = rows_of(&answer, "data")
        .iter()
        .map(|bucket| {
            vec![
                (
                    "timestamp",
                    json!(bucket.get("timestamp").and_then(moment).map(iso)),
                ),
                ("value", json!(number(bucket, "value"))),
            ]
        })
        .collect();
    let mut result = serialize_rows(&rows, HIDE_ALL);
    let notes: Vec<String> = plan_note
        .into_iter()
        .chain(interval.calendar_note())
        .collect();
    if !notes.is_empty() {
        result.text = format!("{}\n{}", result.text, notes.join("\n"));
    }
    Ok(ToolOutput::of(
        result,
        format!(
            "{}({metric}), {}",
            chosen.aggregation,
            window_words(window.start, window.end)
        ),
        CitationTarget::page("Metrics"),
    ))
}

/// One series of a grouped read: the attributes it is of, and its value in each bucket; none in a
/// bucket without data.
#[derive(Debug, Clone, PartialEq)]
struct Series {
    attributes: Vec<String>,
    label: String,
    points: Vec<(DateTime<Utc>, Option<f64>)>,
}

impl Series {
    fn values(&self) -> impl Iterator<Item = f64> + '_ {
        self.points.iter().filter_map(|(_, value)| *value)
    }

    fn peak(&self) -> Option<f64> {
        self.values().reduce(f64::max)
    }

    /// A line of the answer (`toLlmRow`): its summary and its trend, or its one value.
    fn row(&self) -> Row {
        let latest = self.values().last();
        if self.points.len() <= 1 {
            return vec![
                ("series", json!(self.label)),
                ("value", json!(short_number(latest))),
            ];
        }
        let count = self.values().count();
        let average = (count > 0).then(|| self.values().sum::<f64>() / count as f64);
        let trend: Vec<String> = self
            .points
            .iter()
            .map(|(_, value)| match value {
                Some(_) => short_number(*value),
                None => TREND_GAP.to_owned(),
            })
            .collect();
        vec![
            ("series", json!(self.label)),
            ("min", json!(short_number(self.values().reduce(f64::min)))),
            ("avg", json!(short_number(average))),
            ("max", json!(short_number(self.peak()))),
            ("latest", json!(short_number(latest))),
            ("trend", json!(trend.join(" "))),
        ]
    }
}

/// A number with four significant digits (`Number(value.toPrecision(4))`): enough to read a trend.
fn short_number(value: Option<f64>) -> String {
    let Some(value) = value.filter(|value| value.is_finite()) else {
        return "no data".to_owned();
    };
    // `{:.3e}` is four significant digits, and parses back to the double closest to them.
    let rounded = format!("{value:.3e}").parse().unwrap_or(value);
    number_to_js_string(rounded)
}

/// The series of a read's rows (`toSeries`), the highest peak first: a bucket no data point was
/// counted in is one without data, whatever it was filled with.
fn series_of(
    values: &[Map<String, Value>],
    counts: &[Map<String, Value>],
    group_by: &[String],
) -> Vec<Series> {
    let attributes = |row: &Map<String, Value>| -> Vec<String> {
        group_by
            .iter()
            .map(|key| {
                match row
                    .get("attributes")
                    .and_then(|attributes| attributes.get(key))
                {
                    None | Some(Value::Null) => String::new(),
                    Some(Value::String(text)) => text.clone(),
                    Some(other) => other.to_string(),
                }
            })
            .collect()
    };
    let at = |row: &Map<String, Value>| row.get("timestamp").and_then(moment);
    let counted: HashMap<(Vec<String>, DateTime<Utc>), f64> = counts
        .iter()
        .filter_map(|row| {
            Some((
                (attributes(row), at(row)?),
                number(row, "value").unwrap_or(0.0),
            ))
        })
        .collect();

    let mut all: Vec<Series> = Vec::new();
    for row in values {
        let Some(time) = at(row) else { continue };
        let of = attributes(row);
        let has_data = counted
            .get(&(of.clone(), time))
            .is_some_and(|count| *count > 0.0);
        let point = (time, number(row, "value").filter(|_| has_data));
        match all.iter_mut().find(|series| series.attributes == of) {
            Some(series) => series.points.push(point),
            None => {
                let named: Vec<String> = group_by
                    .iter()
                    .zip(&of)
                    .filter(|(_, value)| !value.is_empty())
                    .map(|(key, value)| format!("{key}={value}"))
                    .collect();
                all.push(Series {
                    label: match named.is_empty() {
                        true => "(no value)".to_owned(),
                        false => named.join(", "),
                    },
                    attributes: of,
                    points: vec![point],
                });
            }
        }
    }
    for series in &mut all {
        series.points.sort_by_key(|(time, _)| *time);
    }
    all.sort_by(|a, b| {
        let peak = |series: &Series| series.peak().unwrap_or(f64::NEG_INFINITY);
        peak(b)
            .partial_cmp(&peak(a))
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.label.cmp(&b.label))
    });
    all
}

/// A metric read as one series for each value of some attributes (`GroupedMetricRead`).
#[derive(Debug)]
pub(super) struct GroupedRead {
    /// The series with the highest peaks, the highest first.
    series: Vec<Series>,
    /// How many series there are.
    total: usize,
    /// Whether some of them, or some of their buckets, are left out.
    pub(super) is_cut: bool,
    group_by: Vec<String>,
    interval: Interval,
    window: TimeRange,
}

/// Reads what `query` matches as one series for each value of `group_by`
/// (`GroupedMetricSeries.read`).
pub(super) async fn read_grouped(
    read: Reader<'_>,
    aggregation: &str,
    query: &Map<String, Value>,
    group_by: Vec<String>,
    interval: Interval,
    window: TimeRange,
) -> Result<GroupedRead, ToolError> {
    let limit = MAX_SERIES as i64 * (interval.buckets_in(window) + 1);
    let request = json!({
        "aggregationInterval": interval.name(),
        "groupByAttributeKeys": group_by,
        "topK": { "count": MAX_SERIES, "rankBy": "max" },
        "sort": { "time": "ASC" },
        "limit": limit,
    });
    let values = aggregate(read, aggregation, query, window, request.clone()).await?;
    let counts = match aggregation {
        "Count" => values.clone(),
        _ => aggregate(read, "Count", query, window, request).await?,
    };
    let mut series = series_of(
        &rows_of(&values, "data"),
        &rows_of(&counts, "data"),
        &group_by,
    );
    series.truncate(MAX_SERIES);
    let total = values
        .get("totalGroups")
        .and_then(Value::as_u64)
        .map_or(series.len(), |total| {
            usize::try_from(total).unwrap_or(usize::MAX)
        })
        .max(series.len());
    let hit_limit = [&values, &counts]
        .iter()
        .any(|answer| answer.get("truncated").and_then(Value::as_bool) == Some(true));
    Ok(GroupedRead {
        is_cut: total > series.len() || hit_limit,
        series,
        total,
        group_by,
        interval,
        window,
    })
}

impl GroupedRead {
    /// A line for each series.
    pub(super) fn rows(&self) -> Vec<Row> {
        self.series.iter().map(Series::row).collect()
    }

    /// The attributes the series differ in (`getShownGroupBy`): "state", not "state, cpu.mode".
    pub(super) fn by(&self) -> String {
        let differs: Vec<&str> = self
            .group_by
            .iter()
            .enumerate()
            .filter(|(at, _)| {
                self.series
                    .iter()
                    .any(|series| !series.attributes[*at].is_empty())
            })
            .map(|(_, key)| key.as_str())
            .collect();
        match differs.is_empty() {
            true => self.group_by.join(", "),
            false => differs.join(", "),
        }
    }

    /// What an agent is told of them (`describeRead`): which series these are, and what each
    /// value of one is.
    pub(super) fn description(&self) -> String {
        let by = self.group_by.join(", ");
        let shown = self.series.len();
        if shown == 0 {
            return format!("No data points matched, so there is no series by {by}. Missing data is not evidence of health.");
        }
        let mut said = format!("{shown} series by {by}, the highest peak first.");
        if self.total > shown {
            said.push_str(&format!(" {} matched; these are the {shown} with the highest peak - filter attributes to see the others.", self.total));
        }
        said.push_str(&match self.interval {
            Interval::Total => " Each value covers the whole window.".to_owned(),
            interval => format!(
                " Each trend lists one value per {} bucket from {}, oldest first ({TREND_GAP} = no data in that bucket).",
                interval.words(),
                iso(self.window.start)
            ),
        });
        if self.is_cut && self.total <= shown {
            said.push_str(" The read reached its row limit, so some buckets may be missing: use a shorter window.");
        }
        said
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bucket(minute: u32, state: &str, value: Value) -> Map<String, Value> {
        json!({
            "timestamp": format!("2026-01-01T00:{minute:02}:00.000Z"),
            "attributes": { "state": state },
            "value": value,
        })
        .as_object()
        .cloned()
        .unwrap_or_default()
    }

    #[test]
    fn series_are_a_line_each_the_highest_peak_first() {
        let values = [
            bucket(0, "idle", json!(0.123456)),
            bucket(5, "idle", json!(0.5)),
            bucket(0, "user", json!(0.9)),
            bucket(5, "user", json!(0)),
            bucket(5, "", json!(0.2)),
        ];
        let counts = [
            bucket(0, "idle", json!(3)),
            bucket(5, "idle", json!("2")),
            bucket(0, "user", json!(1)),
            bucket(5, "user", json!(0)),
            bucket(5, "", json!(1)),
        ];
        let series = series_of(&values, &counts, &["state".to_owned()]);
        let rows: Vec<Row> = series.iter().map(Series::row).collect();
        let written = serialize_rows(&rows, HIDE_ALL);
        assert_eq!(
            written.text,
            "- series=state=user | min=0.9 | avg=0.9 | max=0.9 | latest=0.9 | trend=0.9 \u{b7}\n\
             - series=state=idle | min=0.1235 | avg=0.3117 | max=0.5 | latest=0.5 | trend=0.1235 0.5\n\
             - series=(no value) | value=0.2"
        );
    }

    #[test]
    fn a_number_keeps_four_significant_digits() {
        for (value, wanted) in [
            (1234567.0, "1235000"),
            (0.000123456, "0.0001235"),
            (42.0, "42"),
            (0.0, "0"),
            (-1.23456, "-1.235"),
        ] {
            assert_eq!(short_number(Some(value)), wanted);
        }
        assert_eq!(short_number(None), "no data");
        assert_eq!(short_number(Some(f64::NAN)), "no data");
    }
}
