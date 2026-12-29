//! What a chart and a table make of an answer of Prometheus, of the project's own metrics, which
//! answer in its form, and of Grafana Loki (`PrometheusConnector`, `LokiConnector`).

use super::answer::{Cell, Rows};
use super::rows_read::{Points, RowsRead};
use super::sql_cells::NamedCells;
use super::sql_safety_and_net::truncate_chars;
use super::ERROR_TEXT_MAX_CHARS;
use chrono::{DateTime, Utc};
use ou_config::js::{number, parse_float, trim};
use ou_config::js_json::{js_to_string, JsObject, JsValue};
use serde_json::{Map, Value};
use std::collections::HashMap;

/// The label that holds the name of a series' metric.
const NAME_LABEL: &str = "__name__";

const NANOSECONDS_PER_MILLISECOND: i128 = 1_000_000;

/// What a chart may draw.
#[derive(Debug, Clone, Copy)]
pub(super) struct Most {
    pub(super) series: usize,
    pub(super) points: usize,
}

// ============================================================================
// Prometheus
// ============================================================================

/// The data of an answer in the form of Prometheus.
///
/// # Errors
/// With what went wrong, when it is an error or no such answer.
pub(super) fn prometheus_data(answer: &JsValue) -> Result<&JsObject, String> {
    let envelope = answer.as_object().ok_or(
        "Prometheus returned an unexpected response shape (expected a JSON object with a status \
         field).",
    )?;
    match envelope.get("status").and_then(JsValue::as_str) {
        Some("success") => envelope
            .get("data")
            .and_then(JsValue::as_object)
            .ok_or_else(|| "Prometheus response is missing the data field.".to_string()),
        Some("error") => {
            let error = envelope.get("error").and_then(JsValue::as_str);
            let error = error.filter(|error| !error.is_empty());
            Err(format!(
                "Prometheus query failed: {}",
                truncate_chars(error.unwrap_or("unknown error"), ERROR_TEXT_MAX_CHARS)
            ))
        }
        _ => Err(format!(
            "Prometheus returned an unexpected status: {}.",
            name_of(envelope.get("status"))
        )),
    }
}

/// The start of what an answer names instead of what it should.
fn name_of(value: Option<&JsValue>) -> String {
    truncate_chars(&value.map_or("undefined".to_string(), js_to_string), 100)
}

/// A series of an answer: its labels in their order, and its samples.
struct Series<'a> {
    metric: &'a str,
    labels: JsObject,
    samples: &'a [JsValue],
}

/// The points of a chart: those of each series, which its labels tell apart. Of the project's
/// own metrics, `named` asks for the one series that has these labels, the name of its metric
/// among them or not.
///
/// # Errors
/// When Prometheus answered something that is no series.
pub(super) fn prometheus_time_series(
    data: &JsObject,
    named: Option<&Map<String, Value>>,
    most: Most,
) -> Result<JsValue, String> {
    let series = prometheus_series(data, named)?;
    let mut points = Points::up_to(most.points);
    points.are_cut = series.len() > most.series;
    'series: for one in series.iter().take(most.series) {
        for sample in one.samples {
            let Some((time, Some(value))) = prometheus_sample(sample) else {
                continue;
            };
            if !points.keep(time, value, &one.labels) {
                break 'series;
            }
        }
    }
    points.into_time_series()
}

fn prometheus_series<'a>(
    data: &'a JsObject,
    named: Option<&Map<String, Value>>,
) -> Result<Vec<Series<'a>>, String> {
    let result = data.get("result");
    let result_type = data.get("resultType").and_then(JsValue::as_str);
    let samples: fn(&JsObject) -> &[JsValue] = match result_type {
        Some("matrix") => |entry| {
            let samples = entry.get("values").and_then(JsValue::as_array);
            samples.unwrap_or_default()
        },
        Some("vector") => |entry| entry.get("value").map_or(&[], std::slice::from_ref),
        Some("scalar") => {
            return Ok(vec![Series {
                metric: "",
                labels: JsObject::new(),
                samples: result.map_or(&[], std::slice::from_ref),
            }])
        }
        _ => {
            return Err(format!(
                "Prometheus returned an unsupported resultType \"{}\" for a time-series query. \
                 Expected matrix, vector or scalar.",
                name_of(data.get("resultType"))
            ))
        }
    };
    let entries = result.and_then(JsValue::as_array).unwrap_or_default();
    let entries = entries.iter().filter_map(JsValue::as_object);
    let is_asked_for = |entry: &&JsObject| match named {
        Some(named) if result_type == Some("matrix") => {
            has_just_the_labels(entry.get("metric").and_then(JsValue::as_object), named)
        }
        _ => true,
    };
    let mut series: Vec<Series<'a>> = entries
        .filter(is_asked_for)
        .map(|entry| {
            let metric = entry.get("metric").and_then(JsValue::as_object);
            let name = metric.and_then(|metric| metric.get(NAME_LABEL)?.as_str());
            Series {
                metric: name.unwrap_or_default(),
                labels: labels_of(metric, &[NAME_LABEL]),
                samples: samples(entry),
            }
        })
        .collect();
    name_where_it_tells_apart(&mut series);
    Ok(series)
}

/// Whether a series has these labels and no others, the name of its metric aside or among them.
fn has_just_the_labels(metric: Option<&JsObject>, named: &Map<String, Value>) -> bool {
    let has = |(name, value): &(String, &JsValue)| {
        let wanted = named.get(name).and_then(Value::as_str);
        wanted == Some(js_to_string(value).as_str())
    };
    let labels: Vec<_> = metric.map_or_else(Vec::new, |metric| metric.iter().collect());
    let (names, others): (Vec<_>, Vec<_>) =
        (labels.into_iter()).partition(|(name, _)| name == NAME_LABEL);
    let named_too = named.len().checked_sub(others.len());
    others.iter().all(has)
        && (named_too == Some(0) || (named_too == Some(names.len()) && names.iter().all(has)))
}

/// Gives a series the name of its metric as a label where it has no other one, and where another
/// series of the answer has the same.
fn name_where_it_tells_apart(series: &mut [Series<'_>]) {
    let key_of = |series: &Series<'_>| {
        let mut labels: Vec<(String, String)> = (series.labels.iter())
            .map(|(name, value)| (name, js_to_string(value)))
            .collect();
        labels.sort();
        labels
    };
    let mut times: HashMap<Vec<(String, String)>, usize> = HashMap::new();
    for one in series.iter() {
        *times.entry(key_of(one)).or_default() += 1;
    }
    for one in series.iter_mut().filter(|one| !one.metric.is_empty()) {
        let is_alone = times.get(&key_of(one)) == Some(&1);
        if one.labels.is_empty() || !is_alone {
            let name = JsValue::from(one.metric);
            one.labels.insert(NAME_LABEL.to_string(), name);
        }
    }
}

/// The rows of a table: one for each series, with its labels, its number and when it was that.
///
/// # Errors
/// When the query asks for a range of each series, or answers what has no series.
pub(super) fn prometheus_table(data: &JsObject, max_rows: usize) -> Result<JsValue, String> {
    let result = data.get("result");
    let scalar;
    let entries: &[JsValue] = match data.get("resultType").and_then(JsValue::as_str) {
        Some("vector") => result.and_then(JsValue::as_array).unwrap_or_default(),
        Some("scalar") => {
            let sample = result.cloned().unwrap_or_default();
            scalar = [JsObject::from([("value", sample)]).into()];
            &scalar
        }
        Some("matrix") => {
            return Err(
                "Prometheus returned a matrix (range vector) for a table query. Use an \
                 instant-vector query (no [range] selector) for the Table widget."
                    .to_string(),
            )
        }
        _ => {
            return Err(format!(
                "Prometheus returned an unsupported resultType \"{}\" for a table query. Expected \
                 vector or scalar.",
                name_of(data.get("resultType"))
            ))
        }
    };
    let series: Vec<(JsObject, DateTime<Utc>, Option<f64>)> = entries
        .iter()
        .filter_map(|entry| {
            let (time, value) = prometheus_sample(entry.get("value")?)?;
            let metric = entry.get("metric").and_then(JsValue::as_object);
            Some((labels_of(metric, &[]), time, value))
        })
        .take(max_rows + 1)
        .collect();
    // The number and its time stand behind the labels, also behind those that only some have.
    let mut columns = Rows::default();
    let labels = series.iter().take(max_rows);
    let labels = labels.flat_map(|(labels, _, _)| labels.keys());
    for name in labels.chain(["value".to_string(), "timestamp".to_string()]) {
        columns.place_of(&name);
    }
    // An instant query reads every series at one time, unless each was last heard of at its own.
    let are_of_one_time = series.windows(2).all(|two| two[0].1 == two[1].1);
    columns.query_time_column = are_of_one_time.then_some("timestamp");
    let mut rows = RowsRead::under(columns, max_rows);
    for (labels, time, value) in series {
        let labels = labels.into_iter();
        let mut row: NamedCells = labels
            .map(|(name, text)| (name, Cell::Json(text)))
            .collect();
        // What is no number is an empty cell in a column of numbers.
        let value = Cell::number(value.unwrap_or(f64::NAN));
        row.push(("value".to_string(), value));
        row.push(("timestamp".to_string(), Cell::Time(time)));
        if !rows.keep(row) {
            break;
        }
    }
    Ok(rows.into_rows()?.into_table())
}

/// When a sample was taken, and its number when it is one: `NaN` and `+Inf` are none.
fn prometheus_sample(sample: &JsValue) -> Option<(DateTime<Utc>, Option<f64>)> {
    let [seconds, value, ..] = sample.as_array()? else {
        return None;
    };
    let milliseconds = seconds_of(seconds)? * 1000.0;
    let value = match value {
        JsValue::String(text) => parse_float(text),
        JsValue::Number(value) => *value,
        _ => f64::NAN,
    };
    let time = DateTime::from_timestamp_millis(milliseconds as i64)?;
    Some((time, value.is_finite().then_some(value)))
}

fn seconds_of(value: &JsValue) -> Option<f64> {
    let seconds = match value {
        JsValue::Number(seconds) => *seconds,
        JsValue::String(text) if !trim(text).is_empty() => number(text),
        _ => return None,
    };
    seconds.is_finite().then_some(seconds)
}

/// Its labels as texts, but for those named `without`.
fn labels_of(labels: Option<&JsObject>, without: &[&str]) -> JsObject {
    let labels = labels.map(JsObject::iter).into_iter().flatten();
    labels
        .filter(|(name, value)| !without.contains(&name.as_str()) && !value.is_null())
        .map(|(name, value)| (name, JsValue::String(js_to_string(value))))
        .collect()
}

// ============================================================================
// Grafana Loki
// ============================================================================

/// What an answer of Loki holds, and of which kind it is.
///
/// # Errors
/// With what went wrong, when it is an error or no answer of Loki.
fn loki_result(answer: &JsValue) -> Result<(&str, &[JsValue]), String> {
    let envelope = answer.as_object().ok_or(
        "Loki did not return a JSON object. Check that the data source URL points at a Grafana \
         Loki endpoint.",
    )?;
    if envelope.get("status").and_then(JsValue::as_str) != Some("success") {
        let error = envelope.get("error").and_then(JsValue::as_str);
        let error = error.map_or(".".to_string(), |error| {
            format!(": {}", truncate_chars(error, ERROR_TEXT_MAX_CHARS))
        });
        let status = name_of(envelope.get("status"));
        return Err(format!("Loki query failed with status \"{status}\"{error}"));
    }
    let data = envelope.get("data").and_then(JsValue::as_object).ok_or(
        "Loki response is missing the data object. Check that the data source URL points at a \
         Grafana Loki endpoint.",
    )?;
    let result_type = data.get("resultType").and_then(JsValue::as_str);
    let result = data.get("result").and_then(JsValue::as_array);
    result_type
        .zip(result)
        .ok_or_else(|| "Loki response is missing data.resultType or data.result.".to_string())
}

/// The points of a chart: those of each series.
///
/// # Errors
/// When Loki answered with log lines, which are no numbers, or with an error.
pub(super) fn loki_time_series(answer: &JsValue, most: Most) -> Result<JsValue, String> {
    let series =
        match loki_result(answer)? {
            ("matrix", series) => series,
            ("streams", _) => return Err(
                "This LogQL query returns raw log streams, which cannot be charted. Wrap it in a \
                 LogQL metric function such as rate() or count_over_time(), for example \
                 sum(rate({app=\"api\"} [5m])), or use the Table widget to view the log lines."
                    .to_string(),
            ),
            (other, _) => {
                return Err(format!(
                "Loki returned an unexpected result type \"{other}\" for a range query. Charts \
                 require a LogQL metric query that produces a matrix result."
            ))
            }
        };
    let series: Vec<&JsObject> = series.iter().filter_map(JsValue::as_object).collect();
    let mut points = Points::up_to(most.points);
    points.are_cut = series.len() > most.series;
    'series: for one in series.into_iter().take(most.series) {
        let labels = labels_of(
            one.get("metric").and_then(JsValue::as_object),
            &[NAME_LABEL],
        );
        for (time, value) in loki_points(one) {
            if !points.keep(time, value, &labels) {
                break 'series;
            }
        }
    }
    points.into_time_series()
}

/// The rows of a table: the log lines, the newest first, or the points of a metric query.
///
/// # Errors
/// When Loki answered with something else, or with an error.
pub(super) fn loki_table(answer: &JsValue, max_rows: usize) -> Result<JsValue, String> {
    let mut rows = RowsRead::up_to(max_rows);
    match loki_result(answer)? {
        ("streams", streams) => {
            let mut lines: Vec<LogLine<'_>> = (streams.iter())
                .filter_map(JsValue::as_object)
                .flat_map(log_lines)
                .collect();
            // Lines of the same moment keep the order that Loki gave them.
            lines.sort_by_key(|line| std::cmp::Reverse(line.nanoseconds));
            for line in lines {
                let cells = [
                    ("timestamp".to_string(), Cell::Time(line.time)),
                    ("line".to_string(), Cell::Json(line.text)),
                ];
                if !rows.keep(with_labels(cells, line.labels, &["timestamp", "line"])) {
                    break;
                }
            }
        }
        ("matrix", series) => {
            let series = series.iter().filter_map(JsValue::as_object);
            let points = series.flat_map(|one| loki_points(one).map(move |point| (one, point)));
            for (one, (time, value)) in points {
                let cells = [
                    ("timestamp".to_string(), Cell::Time(time)),
                    ("value".to_string(), Cell::number(value)),
                ];
                let labels = one.get("metric").and_then(JsValue::as_object);
                let without = [NAME_LABEL, "timestamp", "value"];
                if !rows.keep(with_labels(cells, labels, &without)) {
                    break;
                }
            }
        }
        (other, _) => {
            return Err(format!(
                "Loki returned an unexpected result type \"{other}\" for a range query. Expected \
                 \"streams\" (raw logs) or \"matrix\" (metric query)."
            ))
        }
    }
    Ok(rows.into_rows()?.into_table())
}

/// A line of a log, and the labels of its stream.
struct LogLine<'a> {
    nanoseconds: i128,
    time: DateTime<Utc>,
    text: JsValue,
    labels: Option<&'a JsObject>,
}

fn log_lines(stream: &JsObject) -> impl Iterator<Item = LogLine<'_>> {
    let labels = stream.get("stream").and_then(JsValue::as_object);
    let lines = stream.get("values").and_then(JsValue::as_array);
    let lines = lines.unwrap_or_default().iter();
    lines.filter_map(move |line| {
        let [time, text, ..] = line.as_array()? else {
            return None;
        };
        let nanoseconds = match time {
            JsValue::String(text) => trim(text).parse().ok()?,
            JsValue::Number(number) => *number as i128,
            _ => return None,
        };
        let milliseconds = i64::try_from(nanoseconds / NANOSECONDS_PER_MILLISECOND).ok()?;
        Some(LogLine {
            nanoseconds,
            time: DateTime::from_timestamp_millis(milliseconds)?,
            text: match text {
                JsValue::Null => "".into(),
                text => js_to_string(text).into(),
            },
            labels,
        })
    })
}

/// The points of a series that have a time and a number.
fn loki_points(series: &JsObject) -> impl Iterator<Item = (DateTime<Utc>, f64)> + '_ {
    let points = series.get("values").and_then(JsValue::as_array);
    points.unwrap_or_default().iter().filter_map(|point| {
        let [time, value, ..] = point.as_array()? else {
            return None;
        };
        let seconds = seconds_of(time).filter(|seconds| *seconds > 0.0)?;
        let time = DateTime::from_timestamp_millis((seconds * 1000.0).round() as i64)?;
        Some((time, Cell::Json(value.clone()).value()?))
    })
}

fn with_labels(
    cells: impl IntoIterator<Item = (String, Cell)>,
    labels: Option<&JsObject>,
    without: &[&str],
) -> NamedCells {
    let labels = labels_of(labels, without).into_iter();
    let labels = labels.map(|(name, text)| (name, Cell::Json(text)));
    cells.into_iter().chain(labels).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const MOST: Most = Most {
        series: 3,
        points: 4,
    };

    /// The points of a chart as `time value labels`, and whether there are more.
    fn drawn(answer: Result<JsValue, String>) -> Result<(Vec<String>, bool), String> {
        let answer = answer?;
        let points = answer["data"].as_array().unwrap_or_default();
        let points = points.iter().map(|point| {
            let time = point["timestamp"].as_str().unwrap_or_default();
            let time = time.trim_start_matches("2026-12-25T").trim_end_matches('Z');
            let labels = point.get("attributes").map(ou_config::js_json::stringify);
            let labels = labels.unwrap_or_default();
            format!("{time} {} {labels}", js_to_string(&point["value"]))
        });
        Ok((points.collect(), answer["truncated"] == json!(true)))
    }

    /// A chart of the matrix that `series` are.
    fn chart(series: Value, named: Option<Value>) -> Result<(Vec<String>, bool), String> {
        let data: JsValue = json!({ "resultType": "matrix", "result": series }).into();
        let named = named.as_ref().and_then(Value::as_object);
        let data = data.as_object().ok_or("an object")?;
        drawn(prometheus_time_series(data, named, MOST))
    }

    #[test]
    fn what_prometheus_answers_instead_of_data_is_told() {
        for (answer, said) in [
            (
                json!("up"),
                "Prometheus returned an unexpected response shape (expected a JSON object with a \
                 status field).",
            ),
            (
                json!({ "status": "error", "error": "parse error at char 5" }),
                "Prometheus query failed: parse error at char 5",
            ),
            (
                json!({ "status": "error", "error": "" }),
                "Prometheus query failed: unknown error",
            ),
            (
                json!({ "status": "partial" }),
                "Prometheus returned an unexpected status: partial.",
            ),
            (
                json!({}),
                "Prometheus returned an unexpected status: undefined.",
            ),
            (
                json!({ "status": "success", "data": null }),
                "Prometheus response is missing the data field.",
            ),
        ] {
            let answer = JsValue::from(answer);
            assert_eq!(prometheus_data(&answer).err().as_deref(), Some(said));
        }
        let data = |kind: &str| JsObject::from([("resultType", kind.into())]);
        for (kind, chart, table) in [
            (
                "string",
                "Prometheus returned an unsupported resultType \"string\" for a time-series \
                 query. Expected matrix, vector or scalar.",
                "Prometheus returned an unsupported resultType \"string\" for a table query. \
                 Expected vector or scalar.",
            ),
            (
                "matrix",
                "",
                "Prometheus returned a matrix (range vector) for a table query. Use an \
                 instant-vector query (no [range] selector) for the Table widget.",
            ),
        ] {
            let refused = prometheus_time_series(&data(kind), None, MOST).err();
            assert_eq!(refused.unwrap_or_default(), chart);
            let refused = prometheus_table(&data(kind), 9).err();
            assert_eq!(refused.unwrap_or_default(), table);
        }
    }

    #[test]
    fn a_series_is_named_by_its_labels_and_by_its_metric_where_those_do_not_tell_it_apart(
    ) -> Result<(), String> {
        // As text, in which the labels of a series keep their order.
        let data = ou_config::js_json::parse(
            r#"{"resultType":"matrix","result":[
                {"metric":{"__name__":"up","job":"api","host":"a"},"values":[[1798189200,"1"]]},
                {"metric":{"__name__":"down","host":"a","job":"api"},"values":[[1798189200,"2"]]},
                {"metric":{"__name__":"up","job":"web"},"values":[[1798189200,"3"]]}
            ]}"#,
        );
        let data = data.as_ref().and_then(JsValue::as_object);
        let data = data.ok_or("an object")?;
        let (points, _) = drawn(prometheus_time_series(data, None, MOST))?;
        assert_eq!(
            points,
            [
                r#"09:00:00.000 1 {"job":"api","host":"a","__name__":"up"}"#,
                r#"09:00:00.000 2 {"host":"a","job":"api","__name__":"down"}"#,
                r#"09:00:00.000 3 {"job":"web"}"#,
            ]
        );
        let (points, _) = chart(
            json!([
                { "metric": { "__name__": "up" }, "values": [[1798189200, "1"]] },
                { "metric": {}, "values": [[1798189200, "2"]] },
            ]),
            None,
        )?;
        assert_eq!(
            points,
            [r#"09:00:00.000 1 {"__name__":"up"}"#, "09:00:00.000 2 "]
        );
        Ok(())
    }

    #[test]
    fn a_chart_has_the_samples_that_are_numbers_up_to_what_it_draws() -> Result<(), String> {
        let values = json!([
            [1798189200, "NaN"],
            [1798189200.5, "1.5"],
            ["1798189201", 2],
            ["", "3"],
            [null, "4"],
            [1798189202, "+Inf"],
            [1798189203],
            "5",
            [1798189204, "6"],
        ]);
        let one = |values: &Value| json!({ "metric": { "job": "api" }, "values": values });
        let read = [
            r#"09:00:00.500 1.5 {"job":"api"}"#,
            r#"09:00:01.000 2 {"job":"api"}"#,
            r#"09:00:04.000 6 {"job":"api"}"#,
        ];
        assert_eq!(
            chart(json!([one(&values)]), None)?,
            (read.map(str::to_string).to_vec(), false)
        );

        // Four points are what it draws, and a fifth is told.
        let few = |n: i64| {
            let samples = (0..n).map(|n| json!([1798189200 + n, "1"]));
            one(&samples.collect())
        };
        for (series, drawn, are_cut) in [
            (json!([few(4)]), 4, false),
            (
                json!([few(4), { "metric": {}, "values": [[1, "NaN"]] }]),
                4,
                false,
            ),
            (json!([few(5)]), 4, true),
            (json!([few(1), few(1), few(1)]), 3, false),
            (json!([few(1), few(1), few(1), few(0)]), 3, true),
        ] {
            let (points, is_told) = chart(series.clone(), None)?;
            assert_eq!((points.len(), is_told), (drawn, are_cut), "{series}");
        }
        Ok(())
    }

    #[test]
    fn one_series_is_asked_for_by_all_its_labels() -> Result<(), String> {
        let series = json!([
            { "metric": { "__name__": "up", "env": "prod" }, "values": [[1798189200, "1"]] },
            { "metric": { "__name__": "up", "env": "prod", "job": "api" }, "values": [[1798189200, "2"]] },
            { "metric": { "__name__": "up", "env": "test" }, "values": [[1798189200, "3"]] },
            { "metric": { "__name__": "up" }, "values": [[1798189200, "4"]] },
        ]);
        for (named, value) in [
            (json!({ "env": "prod" }), "1"),
            (json!({ "env": "prod", "__name__": "up" }), "1"),
            (json!({ "job": "api", "env": "prod" }), "2"),
            (json!({ "__name__": "up" }), "4"),
            (json!({}), "4"),
        ] {
            let (points, _) = chart(series.clone(), Some(named.clone()))?;
            let [point] = points.as_slice() else {
                return Err(format!("{named}: {points:?}"));
            };
            assert_eq!(point.split(' ').nth(1), Some(value), "{named}");
        }
        for named in [
            json!({ "env": "prod", "__name__": "down" }),
            json!({ "job": "api" }),
            json!({ "env": "prod", "job": "web" }),
        ] {
            let (points, _) = chart(series.clone(), Some(named.clone()))?;
            assert_eq!(points, Vec::<String>::new(), "{named}");
        }
        Ok(())
    }

    #[test]
    fn a_table_of_prometheus_has_the_labels_first_and_empty_cells_for_no_number(
    ) -> Result<(), String> {
        let table = |data: Value, most: usize| {
            let data = JsValue::from(data);
            prometheus_table(data.as_object().ok_or("an object")?, most)
        };
        let vector = json!({ "resultType": "vector", "result": [
            { "metric": { "__name__": "up", "job": "api" }, "value": [1798189200, "NaN"] },
            { "metric": { "job": "web", "host": "a" }, "value": [1798189200, "2"] },
            { "metric": { "job": "without a sample" } },
            { "metric": { "job": "cron" }, "value": [1798189200, "3"] },
        ] });
        let column = |name: &str, kind: &str| json!({ "key": name, "title": name, "type": kind });
        // The one time that every row of an answer has is when the query was read.
        let mut read_at = column("timestamp", "Date");
        read_at["isQueryTime"] = json!(true);
        let at = "2026-12-25T09:00:00.000Z";
        let rows = [
            json!({ "__name__": "up", "job": "api", "host": null, "value": null, "timestamp": at }),
            json!({ "__name__": null, "job": "web", "host": "a", "value": 2, "timestamp": at }),
            json!({ "__name__": null, "job": "cron", "host": null, "value": 3, "timestamp": at }),
        ];
        let columns = json!([
            column("__name__", "Text"),
            column("job", "Text"),
            column("host", "Text"),
            column("value", "Number"),
            read_at,
        ]);
        for (most, are_cut) in [(3, false), (2, true)] {
            assert_eq!(
                table(vector.clone(), most)?,
                json!({ "columns": columns, "rows": rows[..most], "truncated": are_cut })
            );
        }
        let scalar = json!({ "resultType": "scalar", "result": [1798189200, "42"] });
        assert_eq!(
            table(scalar, 9)?,
            json!({
                "columns": [column("value", "Number"), read_at],
                "rows": [{ "value": 42, "timestamp": at }],
                "truncated": false,
            })
        );
        // Of series that were last heard of at times of their own, the times are news.
        let of_their_own = json!({ "resultType": "vector", "result": [
            { "metric": {}, "value": [1798189200, "1"] },
            { "metric": {}, "value": [1798189260, "2"] },
        ] });
        assert_eq!(
            table(of_their_own, 9)?["columns"],
            json!([column("value", "Number"), column("timestamp", "Date")])
        );
        let empty = json!({ "resultType": "vector", "result": [] });
        assert_eq!(
            table(empty, 9)?,
            json!({ "columns": [], "rows": [], "truncated": false })
        );
        Ok(())
    }

    fn of_loki(kind: &str, result: Value) -> JsValue {
        json!({ "status": "success", "data": { "resultType": kind, "result": result } }).into()
    }

    #[test]
    fn what_loki_answers_instead_of_rows_is_told_as_loki_s() {
        for (answer, said) in [
            (
                JsValue::Null,
                "Loki did not return a JSON object. Check that the data source URL points at a \
                 Grafana Loki endpoint.",
            ),
            (
                json!({ "status": "error", "error": "too many series" }).into(),
                "Loki query failed with status \"error\": too many series",
            ),
            (
                json!({ "status": "error" }).into(),
                "Loki query failed with status \"error\".",
            ),
            (
                json!({ "status": "success" }).into(),
                "Loki response is missing the data object. Check that the data source URL points \
                 at a Grafana Loki endpoint.",
            ),
            (
                json!({ "status": "success", "data": { "resultType": "streams" } }).into(),
                "Loki response is missing data.resultType or data.result.",
            ),
        ] {
            assert_eq!(loki_table(&answer, 9).err().as_deref(), Some(said));
            assert_eq!(loki_time_series(&answer, MOST).err().as_deref(), Some(said));
        }
        let vector = of_loki("vector", json!([]));
        assert_eq!(
            loki_table(&vector, 9).err().as_deref(),
            Some(
                "Loki returned an unexpected result type \"vector\" for a range query. Expected \
                 \"streams\" (raw logs) or \"matrix\" (metric query)."
            )
        );
        assert_eq!(
            loki_time_series(&vector, MOST).err().as_deref(),
            Some(
                "Loki returned an unexpected result type \"vector\" for a range query. Charts \
                 require a LogQL metric query that produces a matrix result."
            )
        );
        let lines = loki_time_series(&of_loki("streams", json!([])), MOST).err();
        assert!(lines.is_some_and(|said| said.contains("raw log streams, which cannot be charted")));
    }

    #[test]
    fn a_table_of_logs_has_the_lines_of_all_streams_the_newest_first() -> Result<(), String> {
        let streams = of_loki(
            "streams",
            json!([
                { "stream": { "app": "api", "line": "a label" }, "values": [
                    ["1798189200000000001", "first"], ["1798189200000000003", "third"],
                    ["soon", "never"], ["1798189200000000001"],
                ] },
                { "stream": { "app": "web", "pod": "a" }, "values": [
                    ["1798189200000000002", "second"], ["1798189200000000001", "as old"],
                ] },
            ]),
        );
        let read = |most: usize| {
            let table = Value::from(loki_table(&streams, most)?);
            let rows = table["rows"].as_array().cloned().unwrap_or_default();
            let lines = rows.iter().map(|row| {
                assert_eq!(row["timestamp"], "2026-12-25T09:00:00.000Z");
                format!("{} {} {}", row["app"], row["line"], row["pod"]).replace('"', "")
            });
            let columns = table["columns"].as_array().cloned().unwrap_or_default();
            let columns = columns
                .iter()
                .map(|column| column["key"].as_str().map(str::to_string));
            let columns: Option<Vec<String>> = columns.collect();
            Ok::<_, String>((
                lines.collect::<Vec<_>>(),
                columns.unwrap_or_default().join(","),
                table["truncated"] == json!(true),
            ))
        };
        let lines = [
            "api third null",
            "web second a",
            "api first null",
            "web as old a",
        ];
        let columns = "timestamp,line,app,pod".to_string();
        for (most, are_cut) in [(4, false), (3, true)] {
            let lines = lines[..most].iter().map(ToString::to_string).collect();
            assert_eq!(read(most)?, (lines, columns.clone(), are_cut));
        }
        Ok(())
    }

    #[test]
    fn a_metric_query_of_loki_is_a_chart_or_a_table() -> Result<(), String> {
        let matrix = of_loki(
            "matrix",
            json!([
                { "metric": { "__name__": "m", "app": "api", "none": null }, "values": [
                    [1798189200.0006, "1"], [0, "2"], [1798189201, " "], [1798189202, "3.5"],
                ] },
                { "metric": { "__name__": "m" }, "values": [[1798189200, "4"]] },
            ]),
        );
        let (points, are_cut) = drawn(loki_time_series(&matrix, MOST))?;
        assert_eq!(
            points,
            [
                r#"09:00:00.001 1 {"app":"api"}"#,
                r#"09:00:02.000 3.5 {"app":"api"}"#,
                "09:00:00.000 4 ",
            ]
        );
        assert!(!are_cut);
        let table = loki_table(&matrix, 9)?;
        assert_eq!(
            table["rows"][1],
            json!({ "timestamp": "2026-12-25T09:00:02.000Z", "value": 3.5, "app": "api" })
        );
        assert_eq!(table["columns"][1]["type"], "Number");
        assert_eq!(table["columns"][2]["key"], "app");
        Ok(())
    }
}
