//! Metrics: one aggregated over time, as one number for each bucket or as one series for each
//! value of its attributes (`Common/Server/Utils/AI/Toolbox/{MetricTools,GroupedMetricSeries}.ts`).

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use ou_ai::read_widgets::{self, ReadWidget};
use ou_ai::setup_actions::words::{text as said, Sentence};
use ou_sandbox::js::value::number_to_js_string;
use serde_json::{json, Map, Value};

use super::args::{iso, Args, TimeRange};
use super::attributes::{attribute_filter, group_by, plan_read, Interval};
use super::azure_metrics::choose_aggregation;
use super::citation::CitationTarget;
use super::error::ToolError;
use super::read::{between, moment, number, rows_of, wire_date, Reader};
use super::serialize::{serialize_first_rows, serialize_rows, Row, HIDE_ALL};
use super::shown::{window as window_of, window_line};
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

/// The most buckets of a metric read as one number: more than any window is cut in, so that all
/// of it is told.
const MAX_BUCKETS: usize = 200;

/// What a series with no value of its attribute is named.
const NO_VALUE: &str = "(no value)";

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
    let mut aggregate_by = json!({
        "aggregateColumnName": "value",
        "aggregationTimestampColumnName": "time",
        "aggregationType": aggregation,
        "startTimestamp": wire_date(window.start),
        "endTimestamp": wire_date(window.end),
        "query": query,
        "limit": MAX_BUCKETS,
        "skip": 0,
    });
    if let (Some(request), Value::Object(more)) = (aggregate_by.as_object_mut(), more) {
        request.extend(more);
    }
    read.aggregate("MetricItemV3", aggregate_by).await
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
    let mut named = vec![
        ("aggregation", said(&chosen.aggregation)),
        ("metric", said(metric)),
    ];
    let mut values = window_of(window.start, window.end);
    let chart = |title: &'static str, values, lines: &[read_widgets::Series]| {
        (!lines.is_empty()).then(|| {
            ReadWidget::lines_over_time(&Sentence::of(title, values), lines)
                .saying(&window_line(window.start, window.end))
                .with("valueLabel", json!(chosen.aggregation))
                .with("bucketTimezone", json!(interval.calendar_time_zone()))
        })
    };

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
        named.push(("groupBy", said(grouped.by())));
        values.extend(named.clone());
        let shown = chart(
            "{{aggregation}} of {{metric}} by {{groupBy}}",
            named,
            &grouped.lines(),
        );
        return Ok(ToolOutput::of(
            result,
            Sentence::of(
                "{{aggregation}}({{metric}}) by {{groupBy}}, {{start}} – {{end}}",
                values,
            ),
            CitationTarget::page("Metrics"),
        )
        .showing(shown));
    }

    let answer = aggregate(read, &chosen.aggregation, &query, window, Value::Null).await?;
    let points = points_of(&answer);
    let rows: Vec<Row> = points
        .iter()
        .map(|(at, value)| vec![("timestamp", json!(at)), ("value", json!(value))])
        .collect();
    let mut result = serialize_first_rows(&rows, MAX_BUCKETS, HIDE_ALL);
    let notes: Vec<String> = plan_note
        .into_iter()
        .chain(interval.calendar_note())
        .collect();
    if !notes.is_empty() {
        result.text = format!("{}\n{}", result.text, notes.join("\n"));
    }
    let of = match args.string("entityId") {
        Some(entity) => format!("{}({metric}) \u{b7} {entity}", chosen.aggregation),
        None => format!("{}({metric})", chosen.aggregation),
    };
    let line = match points.is_empty() {
        true => Vec::new(),
        false => vec![read_widgets::Series { name: of, points }],
    };
    values.extend(named.clone());
    let shown = chart("{{aggregation}} of {{metric}}", named, &line);
    Ok(ToolOutput::of(
        result,
        Sentence::of("{{aggregation}}({{metric}}), {{start}} – {{end}}", values),
        CitationTarget::page("Metrics"),
    )
    .showing(shown))
}

/// The buckets of an aggregate as a chart's points: when each starts, and its value.
pub(super) fn points_of(answer: &Value) -> Vec<(String, Option<f64>)> {
    rows_of(answer, "data")
        .iter()
        .filter_map(|bucket| {
            let at = bucket.get("timestamp").and_then(moment)?;
            Some((iso(at), number(bucket, "value")))
        })
        .collect()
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

    /// Puts a gap in each of `buckets` the series has no point in, so that a place in its trend is
    /// a moment: one that ended an hour ago ends in an hour of gaps.
    fn fill(&mut self, buckets: &[DateTime<Utc>]) {
        for at in buckets {
            if self.points.iter().all(|(time, _)| time != at) {
                self.points.push((*at, None));
            }
        }
        self.points.sort_by_key(|(time, _)| *time);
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
/// counted in is one without data, whatever it was filled with. A series the counts do not name,
/// as they can be of other series where not all are kept, is taken at its word.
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

    let is_counted: HashSet<Vec<String>> = counts.iter().map(attributes).collect();

    let mut all: Vec<Series> = Vec::new();
    for row in values {
        let Some(time) = at(row) else { continue };
        let of = attributes(row);
        let has_data = !is_counted.contains(&of)
            || counted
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
                        true => NO_VALUE.to_owned(),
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
    let buckets = interval.starts_in(window);
    for series in &mut series {
        series.fill(&buckets);
    }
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

    /// The attributes the series differ in, by their place among those it was grouped by.
    fn differs_in(&self) -> Vec<usize> {
        (0..self.group_by.len())
            .filter(|at| {
                self.series
                    .iter()
                    .any(|series| !series.attributes[*at].is_empty())
            })
            .collect()
    }

    /// The attributes the series differ in (`getShownGroupBy`): "state", not "state, cpu.mode".
    pub(super) fn by(&self) -> String {
        let differs: Vec<&str> = self
            .differs_in()
            .into_iter()
            .map(|at| self.group_by[at].as_str())
            .collect();
        match differs.is_empty() {
            true => self.group_by.join(", "),
            false => differs.join(", "),
        }
    }

    /// The chart's lines (`toWidgetSeries`). One that differs from the others in one attribute
    /// is named by its value alone: the chart's title names the attribute.
    pub(super) fn lines(&self) -> Vec<read_widgets::Series> {
        let only = match self.differs_in().as_slice() {
            [only] => Some(*only),
            _ => None,
        };
        self.series
            .iter()
            .map(|series| read_widgets::Series {
                name: match only.map(|at| series.attributes[at].as_str()) {
                    None => series.label.clone(),
                    Some("") => NO_VALUE.to_owned(),
                    Some(value) => value.to_owned(),
                },
                points: series
                    .points
                    .iter()
                    .map(|(at, value)| (iso(*at), *value))
                    .collect(),
            })
            .collect()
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
    use chrono::Duration;

    fn minute(minute: i64) -> DateTime<Utc> {
        DateTime::<Utc>::from_timestamp(1_767_225_600, 0).unwrap_or_default()
            + Duration::minutes(minute)
    }

    fn row(minutes: i64, attributes: Value, value: Value) -> Map<String, Value> {
        let row = json!({
            "timestamp": iso(minute(minutes)),
            "attributes": attributes,
            "value": value,
        });
        row.as_object().cloned().unwrap_or_default()
    }

    fn bucket(minutes: i64, state: &str, value: Value) -> Map<String, Value> {
        row(minutes, json!({ "state": state }), value)
    }

    fn keys(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|key| (*key).to_owned()).collect()
    }

    /// What a grouped read of these rows is, in `interval`s from the first minute to the tenth.
    fn read_of(rows: &[Map<String, Value>], by: &[&str], interval: Interval) -> GroupedRead {
        let series = series_of(rows, &[], &keys(by));
        GroupedRead {
            total: series.len(),
            series,
            is_cut: false,
            group_by: keys(by),
            interval,
            window: TimeRange {
                start: minute(0),
                end: minute(10),
            },
        }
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
        let series = series_of(&values, &counts, &keys(&["state"]));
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
    fn rows_come_in_any_order_and_a_series_is_in_order_of_time() {
        let of = |name: &str| json!({ "resource.container.name": name });
        let mut series = series_of(
            &[
                row(2, of("worker"), json!(5)),
                row(1, of("api"), json!(90)),
                row(0, of("worker"), json!(7)),
                row(0, of("db"), json!(7)),
                row(0, of("api"), json!(80)),
            ],
            &[],
            &keys(&["resource.container.name"]),
        );
        let labels: Vec<&str> = series.iter().map(|series| series.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "resource.container.name=api",
                "resource.container.name=db",
                "resource.container.name=worker"
            ]
        );
        let worker = &mut series[2];
        assert_eq!(
            worker.points,
            [(minute(0), Some(7.0)), (minute(2), Some(5.0))]
        );
        assert_eq!(worker.values().last(), Some(5.0));
        // Each place in the trend is a minute, one without data too.
        worker.fill(&[minute(0), minute(1), minute(2), minute(3)]);
        assert_eq!(
            worker.points,
            [
                (minute(0), Some(7.0)),
                (minute(1), None),
                (minute(2), Some(5.0)),
                (minute(3), None)
            ]
        );
    }

    /// Zero is a value, and what is no number is none. The counts may name other series, where
    /// there are more than are kept: that says nothing of this one.
    #[test]
    fn a_zero_is_kept_and_only_a_counted_series_has_empty_buckets() {
        let values = [bucket(0, "idle", json!(0)), bucket(1, "idle", Value::Null)];
        for counts in [vec![], vec![bucket(0, "user", json!(4))]] {
            let series = series_of(&values, &counts, &keys(&["state"]));
            assert_eq!(
                series[0].points,
                [(minute(0), Some(0.0)), (minute(1), None)],
                "{counts:?}"
            );
        }
        let counts = [bucket(1, "idle", json!(4))];
        let series = series_of(&values, &counts, &keys(&["state"]));
        assert_eq!(series[0].points, [(minute(0), None), (minute(1), None)]);
    }

    /// A metric that is split is grouped by an attribute's old name and its new one: a collector
    /// sends one of them, and it is the one that is named.
    #[test]
    fn a_series_is_named_by_the_attributes_its_rows_carry() {
        let label = |attributes: Value, by: &[&str]| {
            series_of(&[row(0, attributes, json!(1))], &[], &keys(by))
                .first()
                .map(|series| series.label.clone())
        };
        for (attributes, by, wanted) in [
            (
                json!({ "state": "user", "cpu.mode": "" }),
                vec!["state", "cpu.mode"],
                "state=user",
            ),
            (
                json!({ "state": "", "cpu.mode": "user" }),
                vec!["state", "cpu.mode"],
                "cpu.mode=user",
            ),
            (
                json!({ "resource.host.name": "web-1", "state": "used" }),
                vec!["resource.host.name", "state"],
                "resource.host.name=web-1, state=used",
            ),
            (json!({ "state": "" }), vec!["state"], "(no value)"),
            (Value::Null, vec!["state"], "(no value)"),
        ] {
            assert_eq!(label(attributes, &by).as_deref(), Some(wanted));
        }

        let by =
            |rows: &[Map<String, Value>], by: &[&str]| read_of(rows, by, Interval::Minute).by();
        let both = ["state", "cpu.mode"];
        assert_eq!(by(&[bucket(0, "user", json!(0.9))], &both), "state");
        let mode = row(0, json!({ "cpu.mode": "user" }), json!(0.9));
        assert_eq!(by(&[mode], &both), "cpu.mode");
        assert_eq!(by(&[row(0, json!({}), json!(1))], &both), "state, cpu.mode");
        let services = [
            row(0, json!({ "service.name": "api" }), json!(1)),
            row(
                0,
                json!({ "service.name": "web", "region": "eu" }),
                json!(2),
            ),
        ];
        assert_eq!(
            by(&services, &["region", "service.name"]),
            "region, service.name"
        );
    }

    #[test]
    fn a_read_says_which_series_it_holds_and_what_is_missing() {
        let rows = [bucket(0, "user", json!(0.5))];
        let by = ["state", "cpu.mode"];
        let whole = read_of(&rows, &by, Interval::FiveMinutes);
        assert_eq!(
            whole.description(),
            "1 series by state, cpu.mode, the highest peak first. Each trend lists one value per 5-minute bucket from 2026-01-01T00:00:00.000Z, oldest first (\u{b7} = no data in that bucket)."
        );
        assert_eq!(
            read_of(&rows, &["state"], Interval::Total).description(),
            "1 series by state, the highest peak first. Each value covers the whole window."
        );
        let some = GroupedRead {
            total: 37,
            is_cut: true,
            ..read_of(&rows, &["state"], Interval::Total)
        };
        assert!(some.description().contains(
            " 37 matched; these are the 1 with the highest peak - filter attributes to see the others."
        ));
        assert!(!some.description().contains("row limit"));
        let cut = GroupedRead {
            is_cut: true,
            ..read_of(&rows, &["state"], Interval::Total)
        };
        assert!(cut.description().ends_with(
            "The read reached its row limit, so some buckets may be missing: use a shorter window."
        ));
        assert_eq!(
            read_of(&[], &["state"], Interval::Minute).description(),
            "No data points matched, so there is no series by state. Missing data is not evidence of health."
        );
    }

    #[test]
    fn a_number_keeps_four_significant_digits() {
        for (value, wanted) in [
            (1234567.0, "1235000"),
            (1234567890.0, "1235000000"),
            (0.000123456, "0.0001235"),
            (0.123456, "0.1235"),
            (97.0, "97"),
            (0.0, "0"),
            (-1.23456, "-1.235"),
        ] {
            assert_eq!(short_number(Some(value)), wanted);
        }
        for none in [None, Some(f64::NAN), Some(f64::INFINITY)] {
            assert_eq!(short_number(none), "no data");
        }
    }
}
