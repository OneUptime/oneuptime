//! What a project has, so that the other tools are called with exact names and ids: its services,
//! its metrics, and the attributes its telemetry carries
//! (`Common/Server/Utils/AI/Toolbox/ContextTools.ts`).

use ou_ai::setup_actions::words::{text as said, Sentence};
use serde_json::{json, Map, Value};

use super::args::Args;
use super::error::ToolError;
use super::read::{plain, Page, Reader};
use super::serialize::{serialize_rows, serialize_text, Row, Serialized, HIDE_ALL};
use super::shown::figure;
use super::ToolOutput;

/// The most attribute keys shown.
const MAX_ATTRIBUTE_KEYS: usize = 200;

/// The telemetry whose attributes are looked up: its name here, the route that lists them, and
/// what the answer is called.
const ATTRIBUTE_ROUTES: [(&str, &str, &str); 6] = [
    (
        "Metric",
        "/api/telemetry/metrics/get-attributes",
        "Metric attribute keys ({{count}} found)",
    ),
    (
        "Trace",
        "/api/telemetry/traces/get-attributes",
        "Trace attribute keys ({{count}} found)",
    ),
    (
        "Log",
        "/api/telemetry/logs/get-attributes",
        "Log attribute keys ({{count}} found)",
    ),
    (
        "Exception",
        "/api/telemetry/exceptions/get-attributes",
        "Exception attribute keys ({{count}} found)",
    ),
    (
        "Profile",
        "/api/telemetry/profiles/get-attributes",
        "Profile attribute keys ({{count}} found)",
    ),
    (
        "SecurityEvent",
        "/api/telemetry/security-events/get-attributes",
        "SecurityEvent attribute keys ({{count}} found)",
    ),
];

/// What was found, and how much: `label` counts it.
fn found(result: Serialized, label: &'static str) -> ToolOutput {
    let count = figure(result.row_count);
    ToolOutput::of(result, Sentence::of(label, vec![("count", count)]), None)
}

/// A search for `text` in a record's name, or every record without one.
fn name_query(search: Option<&str>) -> Value {
    search.map_or_else(
        || json!({}),
        |text| json!({ "name": { "_type": "Search", "value": text } }),
    )
}

/// `lookup_context`: the project's services, its metrics' names, or the keys of its telemetry's
/// attributes.
pub(super) async fn lookup_context(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let search = args.string("nameSearch");
    match args.string("type") {
        Some("services") => {
            let services = read
                .records(
                    "Service",
                    name_query(search),
                    json!({ "_id": true, "name": true }),
                    json!({ "name": "ASC" }),
                    Page::first(100),
                )
                .await?;
            let rows: Vec<Row> = services
                .iter()
                .map(|service| {
                    vec![
                        ("id", plain(service, "_id").cloned().unwrap_or(Value::Null)),
                        (
                            "name",
                            plain(service, "name").cloned().unwrap_or(Value::Null),
                        ),
                    ]
                })
                .collect();
            Ok(found(
                serialize_rows(&rows, HIDE_ALL),
                "Telemetry services ({{count}} found)",
            ))
        }
        Some("metricNames") => {
            let metrics = read
                .records(
                    "MetricType",
                    name_query(search),
                    json!({ "name": true }),
                    json!({ "name": "ASC" }),
                    Page::first(200),
                )
                .await?;
            let rows: Vec<Row> = metrics
                .iter()
                .map(|metric| {
                    vec![(
                        "name",
                        plain(metric, "name").cloned().unwrap_or(Value::Null),
                    )]
                })
                .collect();
            Ok(found(
                serialize_rows(&rows, HIDE_ALL),
                "Metric names ({{count}} found)",
            ))
        }
        Some("attributeKeys") => attribute_keys(read, args, search).await,
        other => Err(ToolError::bad_data(format!(
            "Invalid lookup type: {}. Use one of: services, metricNames, attributeKeys.",
            other.unwrap_or("undefined")
        ))),
    }
}

async fn attribute_keys(
    read: Reader<'_>,
    args: Args<'_>,
    search: Option<&str>,
) -> Result<ToolOutput, ToolError> {
    let kind = args.string("telemetryType").unwrap_or("Log");
    let Some((_, path, label)) = ATTRIBUTE_ROUTES.iter().find(|(name, ..)| *name == kind) else {
        return Err(ToolError::bad_data(format!(
            "Invalid telemetryType: {kind}"
        )));
    };
    let metric = args.string("metricName").filter(|_| kind == "Metric");
    let body: Map<String, Value> = metric
        .map(|name| ("metricName".to_owned(), json!(name)))
        .into_iter()
        .collect();
    let answer = read.post(path, Value::Object(body)).await?;
    let wanted = search.map(str::to_lowercase);
    let keys: Vec<&str> = answer
        .get("attributes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|key| {
            wanted
                .as_deref()
                .is_none_or(|wanted| key.to_lowercase().contains(wanted))
        })
        .collect();
    let shown = &keys[..keys.len().min(MAX_ATTRIBUTE_KEYS)];
    let result = serialize_text(&shown.join("\n"), keys.len());
    let Some(name) = metric else {
        return Ok(found(result, label));
    };
    let count = figure(result.row_count);
    let label = Sentence::of(
        "{{metric}} Metric attribute keys ({{count}} found)",
        vec![("metric", said(name)), ("count", count)],
    );
    Ok(ToolOutput::of(result, label, None))
}
