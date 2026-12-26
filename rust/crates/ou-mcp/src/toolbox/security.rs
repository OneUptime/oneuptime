//! Security events: what was done, by whom and to what, and how much of it there was
//! (`Common/Server/Utils/AI/Toolbox/SecurityEventTools.ts`). Their answers keep what a security
//! question is about - addresses, user names, file hashes - which every other tool's hide.

use std::collections::BTreeMap;

use ou_ai::read_widgets::{Column, ReadWidget};
use ou_ai::setup_actions::words::Sentence;
use ou_sandbox::js::utf16::utf16_slice;
use serde_json::{json, Map, Value};

use super::args::Args;
use super::attributes::Interval;
use super::citation::CitationTarget;
use super::error::ToolError;
use super::read::{
    between, contains, moment_text, number, plain, rows_of, text, wire_date, Page, Reader,
};
use super::serialize::{serialize_rows, Row, KEEP_OBSERVABLES};
use super::shown::{cells_of, field, figure, window as window_of, window_line};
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

/// How much of an event's words is searched for its process: both come from outside, at any
/// length.
const SEARCHED_FOR_PROCESS: usize = 1000;

/// An event in one cell of the table under an answer (`securityEventTableText`): what happened,
/// then the process it is about, when the words do not name it.
fn event_shown(row: &Row) -> String {
    let said = |key: &str| {
        let value = field(row, key);
        value.as_str().unwrap_or_default().trim().to_owned()
    };
    let is_same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();

    let (message, class) = (said("message"), said("class"));
    // A message that is only the event's class says nothing: an event stored without one.
    let mut happened = match message.is_empty() || is_same(&message, &class) {
        false => message,
        true => match (class, said("activity")) {
            (class, activity) if activity.is_empty() => class,
            (class, activity) if class.is_empty() => activity,
            (class, activity) => format!("{class}: {activity}"),
        },
    };
    // Some sources write one message for a sign-in that worked and for one that did not.
    let status = said("status");
    if !happened.is_empty() && is_same(&status, "failure") {
        happened = format!("{happened} ({status})");
    }

    let process = ["commandLine", "process", "principalProcess"]
        .into_iter()
        .map(said)
        .find(|process| !process.is_empty())
        .unwrap_or_default();
    match (happened.is_empty(), process.is_empty()) {
        (_, true) => happened,
        (true, false) => process,
        (false, false) if names(&happened, &process) => happened,
        (false, false) => format!("{happened} · {process}"),
    }
}

/// Whether `words` name `process` as a word of its own: "Process injection into lsass.exe" names
/// lsass.exe, "SSH brute force" does not name sh.
fn names(words: &str, process: &str) -> bool {
    let words = utf16_slice(words, 0, SEARCHED_FOR_PROCESS).to_lowercase();
    let process = process.to_lowercase();
    let is_word = |character: Option<char>| {
        character.is_some_and(|character| {
            character.is_ascii_lowercase() || character.is_ascii_digit() || character == '_'
        })
    };
    words.char_indices().any(|(at, _)| {
        words[at..]
            .strip_prefix(process.as_str())
            .is_some_and(|rest| {
                !is_word(words[..at].chars().next_back()) && !is_word(rest.chars().next())
            })
    })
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
    let mut rows: Vec<Row> = events.iter().map(event_row).collect();
    let result = serialize_rows(&rows, KEEP_OBSERVABLES);
    // The table's own column, which the model is not shown.
    for row in &mut rows {
        let event = event_shown(row);
        row.push(("eventShown", json!((!event.is_empty()).then_some(event))));
    }
    let count = ("count", figure(rows.len()));
    let table = (!rows.is_empty()).then(|| {
        let columns = [
            Column::date("time", "Time"),
            Column::text("severity", "Severity"),
            Column::text("eventShown", "Event"),
            Column::text("principalHost", "Host"),
        ];
        let title = Sentence::of("Security Events ({{count}})", vec![count.clone()]);
        ReadWidget::table(&title, &columns, cells_of(&rows, &columns))
            .saying(&window_line(window.start, window.end))
    });
    let mut values = window_of(window.start, window.end);
    values.push(count);
    Ok(ToolOutput::of(
        result,
        Sentence::of(
            "Security events {{start}} – {{end}} ({{count}} shown)",
            values,
        ),
        CitationTarget::page("SecurityEvents"),
    )
    .showing(table))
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
    result.text = format!("({events})\n{}", result.text);
    let table = (!rows.is_empty()).then(|| {
        let columns = [
            Column::text("class", "Event Class"),
            Column::text("severity", "Severity"),
            Column::number("count", "Count"),
        ];
        let title = Sentence::plain("Security events by class and severity");
        ReadWidget::table(&title, &columns, cells_of(&rows, &columns))
            .saying(&window_line(window.start, window.end))
    });
    Ok(ToolOutput::of(
        result,
        Sentence::of(
            "Security event summary {{start}} – {{end}}",
            window_of(window.start, window.end),
        ),
        CitationTarget::page("SecurityEvents"),
    )
    .showing(table))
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

    #[test]
    fn an_event_is_said_in_one_cell() {
        for (event, wanted) in [
            (
                json!({ "className": "Process Activity", "activityName": "Launch",
                    "message": "process activity", "processName": "powershell.exe",
                    "processCommandLine": "powershell.exe -nop" }),
                "Process Activity: Launch · powershell.exe -nop",
            ),
            (
                json!({ "message": "User login to Okta", "statusName": "Failure" }),
                "User login to Okta (Failure)",
            ),
            (
                json!({ "message": "User login to Okta", "statusName": "Success" }),
                "User login to Okta",
            ),
            (
                json!({ "message": "Process injection into lsass.exe", "processName": "LSASS.exe" }),
                "Process injection into lsass.exe",
            ),
            (
                json!({ "message": "SSH brute force", "processName": "sh" }),
                "SSH brute force · sh",
            ),
            (json!({ "processName": "cron" }), "cron"),
            (json!({ "className": "Base Event" }), "Base Event"),
            (json!({}), ""),
        ] {
            assert_eq!(event_shown(&event_row(&object(event))), wanted);
        }
    }
}
