//! Logs: the lines a search finds, and how many there are over time
//! (`Common/Server/Utils/AI/Toolbox/LogTools.ts`).

use ou_ai::read_widgets::{Column, ReadWidget, Series};
use ou_ai::setup_actions::words::Sentence;
use serde_json::{json, Map, Value};

use super::args::{iso, Args};
use super::attributes::attribute_filter;
use super::citation::CitationTarget;
use super::error::ToolError;
use super::read::{between, moment_text, number, plain, rows_of, text, Page, Reader};
use super::serialize::{serialize_rows, Row, Serialized, HIDE_ALL};
use super::shown::{cells_of, figure, window, window_line};
use super::ToolOutput;

/// The most buckets `log_histogram` cuts a window in: one row each, under the most rows shown, so
/// the newest, where a spike is, are never dropped.
const MAX_HISTOGRAM_BUCKETS: f64 = 48.0;

/// `search_logs`: the newest log lines that match, with what led to them.
pub(super) async fn search_logs(read: Reader<'_>, args: Args<'_>) -> Result<ToolOutput, ToolError> {
    let read_in = args.time_range(1, 30)?;
    let limit = args.number("limit", 25, 1, 50);
    let mut query = Map::from_iter([("time".to_owned(), between(read_in.start, read_in.end))]);
    if let Some(severities) = args.strings("severityTexts") {
        query.insert(
            "severityText".to_owned(),
            json!({ "_type": "Includes", "value": severities }),
        );
    }
    if let Some(search) = args.string("bodySearchText") {
        query.insert(
            "body".to_owned(),
            json!({ "_type": "Search", "value": search }),
        );
    }
    if let Some(trace_id) = args.string("traceId") {
        query.insert("traceId".to_owned(), json!(trace_id));
    }
    if let Some(service_id) = args.string("serviceId") {
        query.insert("primaryEntityId".to_owned(), json!(service_id));
    }
    if let Some(attributes) = attribute_filter(&args)? {
        query.insert("attributes".to_owned(), Value::Object(attributes));
    }
    let logs = read
        .telemetry(
            "LogItemV3",
            Value::Object(query),
            &[
                "time",
                "severityText",
                "body",
                "traceId",
                "spanId",
                "primaryEntityId",
            ],
            json!({ "time": "DESC" }),
            Page::first(u32::try_from(limit).unwrap_or(25)),
        )
        .await?;
    let rows: Vec<Row> = logs
        .iter()
        .map(|log| {
            vec![
                ("time", moment_text(log, "time")),
                ("severity", json!(text(log, "severityText"))),
                ("body", plain(log, "body").cloned().unwrap_or(Value::Null)),
                ("traceId", json!(text(log, "traceId"))),
                ("spanId", json!(text(log, "spanId"))),
            ]
        })
        .collect();
    let count = ("count", figure(rows.len()));
    let mut values = window(read_in.start, read_in.end);
    values.push(count.clone());
    let table = (!rows.is_empty()).then(|| {
        let columns = [
            Column::date("time", "Time"),
            Column::text("severity", "Severity"),
            Column::text("body", "Message"),
            Column::text("traceId", "Trace"),
        ];
        let cells = cells_of(&rows, &columns);
        ReadWidget::table(
            &Sentence::of("Logs ({{count}})", vec![count]),
            &columns,
            cells,
        )
        .saying(&window_line(read_in.start, read_in.end))
    });
    Ok(ToolOutput::of(
        serialize_rows(&rows, HIDE_ALL),
        Sentence::of("Logs {{start}} – {{end}} ({{count}} shown)", values),
        CitationTarget::page("Logs"),
    )
    .showing(table))
}

/// `log_histogram`: how many logs of each severity there were, over time.
pub(super) async fn log_histogram(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let read_in = args.time_range(24, 30)?;
    let bucket_minutes = (read_in.minutes() / MAX_HISTOGRAM_BUCKETS).ceil().max(1.0) as i64;
    let mut body = Map::from_iter([
        ("startTime".to_owned(), json!(iso(read_in.start))),
        ("endTime".to_owned(), json!(iso(read_in.end))),
        ("bucketSizeInMinutes".to_owned(), json!(bucket_minutes)),
    ]);
    if let Some(severities) = args.strings("severityTexts") {
        body.insert("severityTexts".to_owned(), json!(severities));
    }
    if let Some(search) = args.string("bodySearchText") {
        body.insert("bodySearchText".to_owned(), json!(search));
    }
    if let Some(service_id) = args.string("serviceId") {
        body.insert("serviceIds".to_owned(), json!([service_id]));
    }
    let answer = read
        .post("/api/telemetry/logs/histogram", Value::Object(body))
        .await?;
    let moments = by_moment(&rows_of(&answer, "buckets"));
    let bars = (!moments.is_empty()).then(|| {
        ReadWidget::bars_over_time(
            &Sentence::plain("Log volume by severity"),
            &volume_of_each(&moments),
        )
        .saying(&window_line(read_in.start, read_in.end))
        .with("unit", json!("logs"))
    });
    Ok(ToolOutput::of(
        serialize_moments(moments),
        Sentence::of(
            "Log volume by severity, {{start}} – {{end}}",
            window(read_in.start, read_in.end),
        ),
        CitationTarget::page("Logs"),
    )
    .showing(bars))
}

/// How many logs of each severity there were at one moment.
type Moment = (String, Vec<(String, f64)>);

/// The severities of each moment, oldest first. The store answers a moment's severities in no
/// order of its own, so they are put in one.
fn by_moment(buckets: &[Map<String, Value>]) -> Vec<Moment> {
    let mut moments: Vec<Moment> = Vec::new();
    for bucket in buckets {
        let time = text(bucket, "time").unwrap_or_default();
        let severity = text(bucket, "severity").unwrap_or_else(|| "Unspecified".to_owned());
        let count = number(bucket, "count").unwrap_or(0.0);
        let at = match moments.iter().position(|(known, _)| *known == time) {
            Some(at) => at,
            None => {
                moments.push((time, Vec::new()));
                moments.len() - 1
            }
        };
        moments[at].1.push((severity, count));
    }
    for (_, counts) in &mut moments {
        counts.sort_by(|a, b| a.0.cmp(&b.0));
    }
    moments.sort_by(|a, b| a.0.cmp(&b.0));
    moments
}

/// One row per moment, with a column for each severity (`Error=12 | Warn=3`): fewer rows than
/// one for each severity of each moment.
fn serialize_moments(moments: Vec<Moment>) -> Serialized {
    serialize_rows(
        &moments
            .into_iter()
            .map(|(time, counts)| {
                let mut fields = vec![("time".to_owned(), json!(time))];
                fields.extend(
                    counts
                        .into_iter()
                        .map(|(severity, count)| (severity, json!(count))),
                );
                fields
            })
            .collect::<Vec<_>>(),
        HIDE_ALL,
    )
}

/// The bars' parts, one for each severity: none of it at a moment is a bar of no height.
fn volume_of_each(moments: &[Moment]) -> Vec<Series> {
    let mut severities: Vec<&String> = Vec::new();
    for (severity, _) in moments.iter().flat_map(|(_, counts)| counts) {
        if !severities.contains(&severity) {
            severities.push(severity);
        }
    }
    severities
        .into_iter()
        .map(|severity| Series {
            name: severity.clone(),
            points: moments
                .iter()
                .map(|(time, counts)| {
                    let count = counts.iter().find(|(name, _)| name == severity);
                    (time.clone(), Some(count.map_or(0.0, |(_, count)| *count)))
                })
                .collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_moments_severities_are_one_row() {
        let bucket = |time: &str, severity: &str, count: i64| {
            json!({"time": time, "severity": severity, "count": count})
                .as_object()
                .cloned()
                .unwrap_or_default()
        };
        let moments = by_moment(&[
            bucket("2026-01-01T01:00:00.000Z", "INFO", 7),
            bucket("2026-01-01T00:00:00.000Z", "INFO", 40),
            bucket("2026-01-01T01:00:00.000Z", "ERROR", 12),
        ]);
        let bars = volume_of_each(&moments);
        let of_each: Vec<(&str, Vec<Option<f64>>)> = bars
            .iter()
            .map(|bar| {
                (
                    bar.name.as_str(),
                    bar.points.iter().map(|(_, y)| *y).collect(),
                )
            })
            .collect();
        assert_eq!(
            of_each,
            [
                ("INFO", vec![Some(40.0), Some(7.0)]),
                ("ERROR", vec![Some(0.0), Some(12.0)]),
            ]
        );
        let written = serialize_moments(moments);
        assert_eq!(
            written.text,
            "- time=2026-01-01T00:00:00.000Z | INFO=40\n- time=2026-01-01T01:00:00.000Z | ERROR=12 | INFO=7"
        );
        assert_eq!(written.row_count, 2);
    }
}
