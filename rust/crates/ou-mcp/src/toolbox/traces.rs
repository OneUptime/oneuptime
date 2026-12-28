//! Traces: one trace's spans, and the latency profile of a project's spans
//! (`Common/Server/Utils/AI/Toolbox/TraceTools.ts`).

use std::collections::HashMap;

use ou_ai::read_widgets::{Column, ReadWidget};
use ou_ai::setup_actions::words::{number_json, text as said, Sentence, SentenceValue};
use serde_json::{json, Map, Value};

use super::args::Args;
use super::citation::CitationTarget;
use super::error::ToolError;
use super::read::{number, plain, round2, rows_of, text, Page, Reader};
use super::serialize::{serialize_rows, serialize_text, Row, HIDE_ALL};
use super::shown::{cells_of, figure, window};
use super::ToolOutput;
use crate::toolbox::args::iso;

/// The most spans read of one trace: more than almost every trace has. A trace with more says so,
/// rather than drop spans unseen.
const MAX_TRACE_SPANS: u32 = 500;

/// What `query_traces` ranks its groups by, and the column of the route's table it is.
const METRICS: [(&str, &str); 9] = [
    ("count", "count"),
    ("errorCount", "errorCount"),
    ("avgDuration", "avg"),
    ("minDuration", "min"),
    ("maxDuration", "max"),
    ("p50Duration", "p50"),
    ("p90Duration", "p90"),
    ("p95Duration", "p95"),
    ("p99Duration", "p99"),
];

/// What `query_traces` groups spans by.
const GROUPS: [&str; 5] = [
    "name",
    "primaryEntityId",
    "kind",
    "statusCode",
    "isRootSpan",
];

/// `query_traces`: the latency profile of the spans in a window, grouped by one dimension.
pub(super) async fn query_traces(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let read_in = args.time_range(24, 30)?;
    let metric = args.string("metric").unwrap_or("p95Duration");
    let Some((_, column)) = METRICS.into_iter().find(|(name, _)| *name == metric) else {
        return Err(ToolError::bad_data(format!("Invalid metric: {metric}")));
    };
    let group_by = args.string("groupBy").unwrap_or("name");
    let Some(group_key) = GROUPS.into_iter().find(|group| *group == group_by) else {
        return Err(ToolError::bad_data(format!("Invalid groupBy: {group_by}")));
    };
    let limit = args.number("limit", 10, 1, 25);

    let mut body = Map::from_iter([
        ("startTime".to_owned(), json!(iso(read_in.start))),
        ("endTime".to_owned(), json!(iso(read_in.end))),
        ("chartType".to_owned(), json!("table")),
        ("metric".to_owned(), json!(metric)),
        // The slowest first when the latency is asked, however seldom they run: without an order
        // the table has the busiest.
        (
            "tableSort".to_owned(),
            json!({ "column": column, "direction": "desc" }),
        ),
        ("groupBy".to_owned(), json!([group_by])),
        ("limit".to_owned(), json!(limit)),
        (
            "bucketSizeInMinutes".to_owned(),
            json!(((read_in.minutes() / 60.0).round() as i64).max(1)),
        ),
    ]);
    if let Some(search) = args.string("nameSearchText") {
        body.insert("nameSearchText".to_owned(), json!(search));
    }
    if let Some(service_id) = args.string("serviceId") {
        body.insert("serviceIds".to_owned(), json!([service_id]));
    }
    for flag in ["hasException", "rootOnly"] {
        if let Some(value) = args.boolean(flag) {
            body.insert(flag.to_owned(), json!(value));
        }
    }
    let answer = read
        .post("/api/telemetry/traces/analytics", Value::Object(body))
        .await?;

    let rows: Vec<Row> = rows_of(&answer, "data")
        .iter()
        .map(|group| {
            let ms = |key: &str| json!(round2(number(group, key).unwrap_or(0.0)));
            let count = |key: &str| json!(number(group, key).unwrap_or(0.0));
            let name = group
                .get("groupValues")
                .and_then(|values| values.get(group_key))
                .cloned()
                .unwrap_or(Value::Null);
            vec![
                (group_key, name),
                ("count", count("count")),
                ("errorCount", count("errorCount")),
                ("avgMs", ms("avgDurationMs")),
                ("p50Ms", ms("p50DurationMs")),
                ("p90Ms", ms("p90DurationMs")),
                ("p95Ms", ms("p95DurationMs")),
                ("p99Ms", ms("p99DurationMs")),
                ("minMs", ms("minDurationMs")),
                ("maxMs", ms("maxDurationMs")),
            ]
        })
        .collect();
    let grouped = ("groupBy", said(group_by));
    let mut ranked = window(read_in.start, read_in.end);
    ranked.push(("metric", said(metric)));
    let table = (!rows.is_empty()).then(|| {
        let columns = [
            // Its dimension, as it was asked for.
            Column::text(group_key, group_by),
            Column::number("count", "Count"),
            Column::number("errorCount", "Errors"),
            Column::number("avgMs", "Avg (ms)"),
            Column::number("p90Ms", "p90 (ms)"),
            Column::number("p95Ms", "p95 (ms)"),
            Column::number("p99Ms", "p99 (ms)"),
        ];
        ReadWidget::table(
            &Sentence::of("Trace analytics by {{groupBy}}", vec![grouped.clone()]),
            &columns,
            cells_of(&rows, &columns),
        )
        .saying(&Sentence::of(
            "Ranked by {{metric}} · {{start}} – {{end}}",
            ranked.clone(),
        ))
    });
    let mut values = ranked;
    values.push(grouped);
    Ok(ToolOutput::of(
        serialize_rows(&rows, HIDE_ALL),
        Sentence::of(
            "Trace analytics by {{groupBy}} ({{metric}}), {{start}} – {{end}}",
            values,
        ),
        CitationTarget::page("Traces"),
    )
    .showing(table))
}

/// A span, as the tree of its trace shows it.
struct Span {
    id: String,
    parent_id: String,
    name: String,
    /// When it started, in nanoseconds.
    started: f64,
    duration_ms: f64,
    is_error: bool,
}

/// `get_trace`: one trace's spans as a tree, each with its duration and whether it failed.
pub(super) async fn get_trace(read: Reader<'_>, args: Args<'_>) -> Result<ToolOutput, ToolError> {
    let trace_id = args
        .string("traceId")
        .ok_or_else(|| ToolError::bad_data("traceId is required."))?;
    let rows = read
        .telemetry(
            "SpanItemV3",
            json!({ "traceId": trace_id }),
            &[
                "spanId",
                "parentSpanId",
                "name",
                "startTimeUnixNano",
                "durationUnixNano",
                "statusCode",
                "kind",
            ],
            json!({ "startTimeUnixNano": "ASC" }),
            Page::first(MAX_TRACE_SPANS),
        )
        .await?;
    let spans: Vec<Span> = rows
        .iter()
        .map(|row| Span {
            id: text(row, "spanId").unwrap_or_default(),
            parent_id: text(row, "parentSpanId").unwrap_or_default(),
            name: plain(row, "name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            started: number(row, "startTimeUnixNano").unwrap_or(0.0),
            duration_ms: round2(number(row, "durationUnixNano").unwrap_or(0.0) / 1_000_000.0),
            is_error: number(row, "statusCode") == Some(2.0),
        })
        .collect();

    let is_cut_off = spans.len() >= MAX_TRACE_SPANS as usize;
    let mut lines = span_tree(&spans);
    if is_cut_off {
        lines.push(format!(
            "\u{2026} trace truncated at {MAX_TRACE_SPANS} spans; deeper spans are omitted and some shown here may appear as roots because their parent was cut off."
        ));
    }
    let mut output = ToolOutput::of(
        serialize_text(&lines.join("\n"), spans.len()),
        Sentence::of(
            match is_cut_off {
                true => "Trace {{traceId}} ({{count}}+ spans)",
                false => "Trace {{traceId}} ({{count}} spans)",
            },
            vec![("traceId", said(trace_id)), ("count", figure(spans.len()))],
        ),
        CitationTarget::page("TraceView").with("traceId", trace_id),
    )
    .showing(waterfall(&spans, is_cut_off));
    output.result.is_truncated |= is_cut_off;
    Ok(output)
}

/// The spans as the Dashboard draws a trace: each from the trace's own start on, in milliseconds.
fn waterfall(spans: &[Span], is_cut_off: bool) -> Option<ReadWidget> {
    let start = spans.iter().map(|span| span.started).reduce(f64::min)?;
    let from_start = |span: &Span| round2((span.started - start) / 1_000_000.0);
    let total = spans
        .iter()
        .map(|span| from_start(span) + span.duration_ms)
        .fold(0.0, f64::max);
    let total = round2(total);
    let drawn = spans
        .iter()
        .map(|span| {
            let name = match span.name.as_str() {
                "" => "(unnamed span)",
                name => name,
            };
            let mut drawn = json!({
                "spanId": span.id,
                "name": name,
                "startOffsetMs": number_json(from_start(span)),
                "durationMs": number_json(span.duration_ms),
                "isError": span.is_error,
            });
            if !span.parent_id.is_empty() {
                drawn["parentSpanId"] = json!(span.parent_id);
            }
            drawn
        })
        .collect();
    let title = match is_cut_off {
        true => "Trace waterfall ({{count}}+ spans)",
        false => "Trace waterfall ({{count}} spans)",
    };
    let title = Sentence::of(title, vec![("count", figure(spans.len()))]);
    let lasted = Sentence::of(
        "{{duration}} ms total",
        vec![("duration", SentenceValue::Decimal(total))],
    );
    Some(ReadWidget::trace(&title, drawn, total).saying(&lasted))
}

/// The spans as an indented tree, a line each (`renderSpanTree`): a span whose parent is not
/// among them is a root. A span id met twice is the later span, in the earlier one's place.
fn span_tree(spans: &[Span]) -> Vec<String> {
    let mut by_id: HashMap<&str, usize> = HashMap::new();
    let mut nodes: Vec<&Span> = Vec::new();
    for span in spans {
        match by_id.get(span.id.as_str()) {
            Some(&at) => nodes[at] = span,
            None => {
                by_id.insert(&span.id, nodes.len());
                nodes.push(span);
            }
        }
    }
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    let mut roots: Vec<usize> = Vec::new();
    for (at, node) in nodes.iter().enumerate() {
        match by_id.get(node.parent_id.as_str()) {
            Some(&parent) if parent != at => children[parent].push(at),
            _ => roots.push(at),
        }
    }
    let mut lines = Vec::with_capacity(nodes.len());
    // Depth first, each node's children in the order they were read.
    let mut next: Vec<(usize, usize)> = roots.into_iter().rev().map(|at| (at, 0)).collect();
    while let Some((at, depth)) = next.pop() {
        let span = nodes[at];
        lines.push(format!(
            "{}- {} ({}ms){}",
            "  ".repeat(depth),
            span.name,
            ou_sandbox::js::value::number_to_js_string(span.duration_ms),
            if span.is_error { " [ERROR]" } else { "" }
        ));
        next.extend(children[at].iter().rev().map(|child| (*child, depth + 1)));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(id: &str, parent: &str, name: &str, ms: f64, is_error: bool) -> Span {
        Span {
            id: id.to_owned(),
            parent_id: parent.to_owned(),
            name: name.to_owned(),
            started: 0.0,
            duration_ms: ms,
            is_error,
        }
    }

    #[test]
    fn spans_are_a_tree_with_a_lost_parents_children_as_roots() {
        let lines = span_tree(&[
            span("a", "", "GET /checkout", 120.5, false),
            span("b", "a", "charge", 80.0, true),
            span("c", "a", "render", 3.25, false),
            span("d", "b", "POST /pay", 70.0, true),
            span("e", "gone", "worker", 1.0, false),
        ]);
        assert_eq!(
            lines,
            [
                "- GET /checkout (120.5ms)",
                "  - charge (80ms) [ERROR]",
                "    - POST /pay (70ms) [ERROR]",
                "  - render (3.25ms)",
                "- worker (1ms)",
            ]
        );
    }

    #[test]
    fn a_span_that_names_itself_its_parent_is_a_root() {
        assert_eq!(
            span_tree(&[span("a", "a", "loop", 1.0, false)]),
            ["- loop (1ms)"]
        );
        assert!(span_tree(&[]).is_empty());
    }
}
