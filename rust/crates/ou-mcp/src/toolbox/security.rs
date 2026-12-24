//! Security events: what was done, by whom and to what, and how much of it there was
//! (`Common/Server/Utils/AI/Toolbox/SecurityEventTools.ts`). Their answers keep what a security
//! question is about - addresses, user names, file hashes - which every other tool's hide.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use super::args::Args;
use super::attributes::Interval;
use super::citation::{window_words, CitationTarget};
use super::error::ToolError;
use super::read::{
    between, contains, moment_text, number, plain, rows_of, text, wire_date, Page, Reader,
};
use super::serialize::{serialize_rows, Row, KEEP_OBSERVABLES};
use super::ToolOutput;
use crate::caller::js_trim;

const TABLE: &str = "SecurityEventItemV1";

/// How many kinds of event, each a class with a severity, a summary counts at most.
const MAX_KINDS: usize = 1000;

/// What a row says of an event, and the column it is from, in the order a responder reads it.
const SHOWN: [(&str, &str); 25] = [
    ("severity", "severityName"),
    ("class", "className"),
    ("activity", "activityName"),
    ("status", "statusName"),
    ("message", "message"),
    ("principalUser", "principalUser"),
    ("principalHost", "principalHost"),
    ("principalIp", "principalIp"),
    ("principalProcess", "principalProcess"),
    ("process", "processName"),
    ("processPath", "processPath"),
    ("commandLine", "processCommandLine"),
    ("parentProcess", "parentProcessName"),
    ("parentProcessPath", "parentProcessPath"),
    ("parentCommandLine", "parentProcessCommandLine"),
    ("targetUser", "targetUser"),
    ("targetHost", "targetHost"),
    ("targetIp", "targetIp"),
    ("targetPort", "targetPort"),
    ("targetResource", "targetResource"),
    ("vendor", "vendorName"),
    ("rule", "ruleName"),
    ("techniques", "mitreTechniques"),
    ("traceId", "traceId"),
    ("requestOutcome", "requestOutcome"),
];

/// The process columns that can already name the process that acted.
const PROCESS_COLUMNS: [&str; 6] = [
    "processName",
    "processPath",
    "processCommandLine",
    "parentProcessName",
    "parentProcessPath",
    "parentProcessCommandLine",
];

/// What a column holds that says something: a column an event does not fill holds an empty text,
/// a zero or an empty list.
fn said(event: &Map<String, Value>, column: &str) -> Value {
    let written = |text: &str| Some(js_trim(text).to_owned()).filter(|text| !text.is_empty());
    match plain(event, column) {
        Some(Value::String(text)) => json!(written(text)),
        Some(Value::Number(number)) if number.as_f64().is_some_and(|number| number > 0.0) => {
            json!(number)
        }
        Some(Value::Array(items)) => {
            let items: Vec<String> = items
                .iter()
                .filter_map(Value::as_str)
                .filter_map(written)
                .collect();
            json!((!items.is_empty()).then(|| items.join(", ")))
        }
        _ => Value::Null,
    }
}

/// An event as the model reads it (`securityEventSearchRow`): only what it says. The process that
/// acted is left out when the event's own process is the same, as it is but in an open, an
/// injection or an end.
fn event_row(event: &Map<String, Value>) -> Row {
    let acted = text(event, "principalProcess").map(|process| js_trim(&process).to_lowercase());
    let is_named_already = PROCESS_COLUMNS
        .iter()
        .any(|column| text(event, column).map(|process| js_trim(&process).to_lowercase()) == acted);
    let mut row: Row = vec![("time", moment_text(event, "time"))];
    row.extend(
        SHOWN
            .iter()
            .filter(|(_, column)| *column != "principalProcess" || !is_named_already)
            .map(|(name, column)| (*name, said(event, column))),
    );
    row
}

/// `search_security_events`: the newest events that match.
pub(super) async fn search_security_events(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let window = args.time_range(24, 30)?;
    let limit = u32::try_from(args.number("limit", 25, 1, 50)).unwrap_or(25);
    let mut query = Map::from_iter([("time".to_owned(), between(window.start, window.end))]);
    for (argument, column) in [
        ("severityNames", "severityName"),
        ("classNames", "className"),
    ] {
        if let Some(names) = args.strings(argument) {
            query.insert(
                column.to_owned(),
                json!({ "_type": "Includes", "value": names }),
            );
        }
    }
    for (argument, column) in [
        ("messageSearchText", "message"),
        ("processName", "processName"),
        ("commandLineSearchText", "processCommandLine"),
    ] {
        if let Some(words) = args.string(argument) {
            query.insert(column.to_owned(), contains(words));
        }
    }
    for column in ["principalUser", "principalHost"] {
        if let Some(who) = args.string(column) {
            query.insert(column.to_owned(), json!(who));
        }
    }
    if let Some(observable) = args.string("observable") {
        query.insert(
            "observables".to_owned(),
            json!({ "_type": "Includes", "value": [observable] }),
        );
    }
    let columns: Vec<&str> = std::iter::once("time")
        .chain(SHOWN.iter().map(|(_, column)| *column))
        .collect();
    let events = read
        .telemetry(
            TABLE,
            Value::Object(query),
            &columns,
            json!({ "time": "DESC" }),
            Page::first(limit),
        )
        .await?;
    let rows: Vec<Row> = events.iter().map(event_row).collect();
    Ok(ToolOutput::of(
        serialize_rows(&rows, KEEP_OBSERVABLES),
        format!(
            "Security events {} ({} shown)",
            window_words(window.start, window.end),
            rows.len()
        ),
        CitationTarget::page("SecurityEvents"),
    ))
}

/// `security_event_summary`: how many events there were of each class and severity, all of those
/// the caller may read. (Node read the newest 500 and counted no others.)
pub(super) async fn security_event_summary(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let window = args.time_range(24, 30)?;
    let mut query = Map::from_iter([("time".to_owned(), between(window.start, window.end))]);
    if let Some(observable) = args.string("observable") {
        query.insert(
            "observables".to_owned(),
            json!({ "_type": "Includes", "value": [observable] }),
        );
    }
    let counted = read
        .aggregate(
            TABLE,
            json!({
                // Every event has one, so that this counts the events.
                "aggregateColumnName": "eventUid",
                "aggregationTimestampColumnName": "time",
                "aggregationType": "Count",
                "aggregationInterval": Interval::Total.name(),
                "startTimestamp": wire_date(window.start),
                "endTimestamp": wire_date(window.end),
                "query": query,
                "groupBy": { "className": true, "severityName": true },
                "limit": MAX_KINDS,
                "skip": 0,
            }),
        )
        .await?;
    let kinds = rows_of(&counted, "data");
    let mut counts: BTreeMap<(String, String), u64> = BTreeMap::new();
    for kind in &kinds {
        let count = number(kind, "value")
            .ok_or_else(|| ToolError::bad_data("The security events could not be counted."))?;
        let of = (
            text(kind, "className").unwrap_or_else(|| "Base Event".to_owned()),
            text(kind, "severityName").unwrap_or_else(|| "Unknown".to_owned()),
        );
        *counts.entry(of).or_default() += count as u64;
    }
    let total: u64 = counts.values().sum();
    let mut counts: Vec<((String, String), u64)> = counts.into_iter().collect();
    counts.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    let rows: Vec<Row> = counts
        .into_iter()
        .map(|((class, severity), count)| {
            vec![
                ("class", json!(class)),
                ("severity", json!(severity)),
                ("count", json!(count)),
            ]
        })
        .collect();
    let mut result = serialize_rows(&rows, KEEP_OBSERVABLES);
    let mut events = match total {
        1 => "1 event".to_owned(),
        _ => format!("{total} events"),
    };
    if kinds.len() >= MAX_KINDS {
        result.is_truncated = true;
        events.push_str(&format!(" of {MAX_KINDS} kinds, and there are more kinds"));
    }
    Ok(ToolOutput::of(
        result,
        format!(
            "Security event summary {} ({events})",
            window_words(window.start, window.end)
        ),
        CitationTarget::page("SecurityEvents"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::toolbox::read::object;

    #[test]
    fn an_event_says_only_what_its_source_said() {
        let event = object(json!({
            "time": "2026-01-01 00:00:00", "severityName": "High", "className": "Process Activity",
            "message": " ", "principalUser": "ana@example.com", "targetPort": 0,
            "mitreTechniques": ["T1059", ""], "principalProcess": "PowerShell.exe",
            "processName": "powershell.exe", "observables": [],
        }));
        let written: Vec<String> = event_row(&event)
            .into_iter()
            .filter(|(_, value)| !value.is_null())
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        assert_eq!(
            written,
            [
                "time=\"2026-01-01T00:00:00.000Z\"",
                "severity=\"High\"",
                "class=\"Process Activity\"",
                "principalUser=\"ana@example.com\"",
                "process=\"powershell.exe\"",
                "techniques=\"T1059\"",
            ]
        );
        // The process that acted on another is named.
        let injected = object(json!({
            "principalProcess": "evil.exe", "processName": "lsass.exe",
        }));
        assert!(event_row(&injected).contains(&("principalProcess", json!("evil.exe"))));
    }
}
