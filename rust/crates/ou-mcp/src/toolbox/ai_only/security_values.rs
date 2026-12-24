//! What a project's security data says of some values - addresses, domains, hashes, users, hosts:
//! whether a threat feed lists them, and how active they were in the security events
//! (`LookupThreatIntelTool` and `SecurityEntityActivityTool` in
//! `Common/Server/Utils/AI/Toolbox/SecurityCaseTools.ts`).

use chrono::Duration;
use ou_ai::read_widgets::{Column, ReadWidget};
use ou_ai::setup_actions::words::{number_json, PluralTemplate, Sentence};
use ou_ai::shared_tool_reads::ThreatListing;
use ou_analytics_api::entity_activity::{observable_activity, ObservableActivity};
use ou_sandbox::js::utf16::utf16_len;
use ou_security::log_parsers::ocsf::OcsfSeverity;
use serde_json::json;

use super::super::args::{iso, Args};
use super::super::citation::CitationTarget;
use super::super::error::ToolError;
use super::super::read::Reader;
use super::super::serialize::{serialize_rows, Row, KEEP_OBSERVABLES};
use super::super::shown::{cells_of, cells_with, counted, figure, named};
use super::super::ToolOutput;
use crate::caller::js_trim;

/// The most values one call looks up (`MAX_LOOKUP_VALUES`).
const MAX_VALUES: usize = 25;

/// How long a value may be; a longer one is none that a feed or an event names.
const MAX_VALUE_LENGTH: usize = 2048;

/// How many values an answer is about (`AI_TOOL_CITATION_PLURALS.values`).
const VALUES: PluralTemplate = PluralTemplate {
    one: "{{count}} value",
    other: "{{count}} values",
};

/// How far back an answer reads (`AI_TOOL_CITATION_PLURALS.hours`).
const HOURS: PluralTemplate = PluralTemplate {
    one: "{{count}} hour",
    other: "{{count}} hours",
};

/// The same, as the line under a table (`entityActivityHours`).
const LAST_HOURS: PluralTemplate = PluralTemplate {
    one: "The last {{count}} hour",
    other: "The last {{count}} hours",
};

/// What a value that no feed lists is told as, and one that a feed does.
const VERDICTS: [(&str, &str); 2] = [("known-bad", "Known-bad"), ("no match", "No match")];

/// Of `given`, the values to look up: trimmed, each once, the first twenty-five.
fn looked_up(given: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut values: Vec<String> = Vec::new();
    for value in given {
        let value = js_trim(&value);
        let is_value = !value.is_empty() && utf16_len(value) <= MAX_VALUE_LENGTH;
        if is_value && !values.iter().any(|known| known == value) {
            values.push(value.to_owned());
        }
    }
    values.truncate(MAX_VALUES);
    values
}

/// What the feeds say of `value`.
fn verdict(value: &str, listings: &[ThreatListing]) -> Row {
    let mut row: Row = vec![("value", json!(value))];
    match listings.iter().find(|listing| listing.value == value) {
        Some(listing) => row.extend([
            ("match", json!("known-bad")),
            ("feed", json!(listing.feed)),
            ("indicator", json!(listing.indicator)),
            ("confidence", number_json(listing.confidence)),
            ("range", json!(listing.range)),
        ]),
        None => row.push(("match", json!("no match"))),
    }
    row
}

/// `lookup_threat_intel`: which of some values an active indicator of the project's threat feeds
/// matches, an address by a range that holds it too.
pub(super) async fn lookup_threat_intel(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    // The feeds are kept in lower case.
    let given = args.strings("values").unwrap_or_default().into_iter();
    let one = args.string("value").map(str::to_owned);
    let values = looked_up(given.chain(one).map(|value| value.to_lowercase()));
    if values.is_empty() {
        return Err(ToolError::bad_data(
            "values is required: the IP addresses, domains, URLs or file hashes to look up.",
        ));
    }
    let listings = read
        .platform()?
        .listed_by_threat_feeds(
            &read.analytics()?.client,
            read.project_uuid()?,
            &values,
            args.now(),
        )
        .await
        .map_err(ToolError::bad_data)?;
    let rows: Vec<Row> = values
        .iter()
        .map(|value| verdict(value, &listings))
        .collect();
    let known = listings.len();
    let mut result = serialize_rows(&rows, KEEP_OBSERVABLES);
    result.row_count = known;

    let columns = [
        Column::text("value", "Value"),
        Column::text("match", "Match"),
        Column::text("feed", "Feed"),
        Column::number("confidence", "Confidence"),
    ];
    let cells = cells_with(&rows, &columns, |key, value| match key {
        "match" => named(value, &VERDICTS),
        _ => value.into(),
    });
    let title = Sentence::of(
        "Threat intel ({{known}} of {{count}} known-bad)",
        vec![("known", figure(known)), ("count", figure(values.len()))],
    );
    let label = Sentence::of(
        "Threat intel lookup of {{values}}: {{known}} known-bad",
        vec![
            ("values", counted(VALUES, values.len())),
            ("known", figure(known)),
        ],
    );
    Ok(
        ToolOutput::of(result, label, CitationTarget::page("ThreatIntel"))
            .showing(Some(ReadWidget::table(&title, &columns, cells))),
    )
}

/// How active `value` was, by what the events say of it.
fn activity_of(value: &str, seen: &[ObservableActivity]) -> Row {
    let mut row: Row = vec![("value", json!(value))];
    match seen.iter().find(|seen| seen.value == value) {
        Some(seen) => {
            let worst = OcsfSeverity::from_id(seen.max_severity_id as f64);
            row.extend([
                ("events", json!(seen.event_count)),
                ("findings", json!(seen.finding_count)),
                ("worstSeverity", json!(worst.as_str())),
                ("firstSeen", json!(seen.first_seen.map(iso))),
                ("lastSeen", json!(seen.last_seen.map(iso))),
            ]);
        }
        None => row.extend([
            ("events", json!(0)),
            ("findings", json!(0)),
            // "Alice" is another value than "alice".
            (
                "note",
                json!("not seen in window, spelled exactly so (case counts)"),
            ),
        ]),
    }
    row
}

/// `security_entity_activity`: how many events and findings named each of some values over the
/// last hours, of the sources the caller may read, the worst severity among them, and when each
/// was first and last seen.
pub(super) async fn security_entity_activity(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    // Compared as the events store them, so case is kept.
    let values = looked_up(args.strings("values").unwrap_or_default());
    if values.is_empty() {
        return Err(ToolError::bad_data(
            "values is required: the users, hosts or addresses to read.",
        ));
    }
    let hours = args.number("hours", 24 * 7, 1, 24 * 30);
    let end = args.now();
    let start = end - Duration::hours(hours);
    let (project_id, scope) = read.telemetry_scope("SecurityEventItemV1").await?;
    let seen = observable_activity(
        &read.analytics()?.client,
        &project_id,
        &values,
        (start, end),
        &scope.to_service_filter(None, None),
    )
    .await?;
    let rows: Vec<Row> = values
        .iter()
        .map(|value| activity_of(value, &seen))
        .collect();
    let mut result = serialize_rows(&rows, KEEP_OBSERVABLES);
    result.row_count = seen.len();
    result.text = format!(
        "Window: the last {hours} hour(s), {} - {}.\n{}",
        iso(start),
        iso(end),
        result.text
    );

    let columns = [
        Column::text("value", "Value"),
        Column::number("events", "Events"),
        Column::number("findings", "Findings"),
        Column::date("firstSeen", "First Seen"),
        Column::date("lastSeen", "Last Seen"),
    ];
    let table = ReadWidget::table(
        &Sentence::plain("Entity activity"),
        &columns,
        cells_of(&rows, &columns),
    )
    .saying(&Sentence::counting(LAST_HOURS, hours, Vec::new()));
    let label = Sentence::of(
        "Security activity of {{values}} over {{hours}}",
        vec![
            ("values", counted(VALUES, values.len())),
            (
                "hours",
                counted(HOURS, usize::try_from(hours).unwrap_or_default()),
            ),
        ],
    );
    Ok(ToolOutput::of(result, label, CitationTarget::page("SecurityEvents")).showing(Some(table)))
}

#[cfg(test)]
mod tests {
    use chrono::DateTime;
    use serde_json::Value;

    use super::*;

    fn said(row: &Row) -> Vec<(&'static str, Value)> {
        row.iter()
            .filter(|(_, value)| !value.is_null())
            .cloned()
            .collect()
    }

    #[test]
    fn a_value_is_looked_up_once_and_twenty_five_at_most() {
        let given = [" 198.51.100.7 ", "", "198.51.100.7", "Alice", "alice"].map(str::to_owned);
        assert_eq!(looked_up(given), ["198.51.100.7", "Alice", "alice"]);
        let too_long = "a".repeat(MAX_VALUE_LENGTH + 1);
        assert!(looked_up([too_long]).is_empty());
        let many = (0..40).map(|at| format!("host-{at}"));
        assert_eq!(looked_up(many).len(), MAX_VALUES);
    }

    #[test]
    fn an_address_listed_by_its_range_says_the_range() {
        let listings = [ThreatListing {
            value: "198.51.100.7".to_owned(),
            feed: "Example feed".to_owned(),
            indicator: "ipv4-addr".to_owned(),
            confidence: 90.0,
            range: Some("198.51.100.0/24".to_owned()),
        }];
        assert_eq!(
            said(&verdict("198.51.100.7", &listings)),
            [
                ("value", json!("198.51.100.7")),
                ("match", json!("known-bad")),
                ("feed", json!("Example feed")),
                ("indicator", json!("ipv4-addr")),
                ("confidence", json!(90)),
                ("range", json!("198.51.100.0/24")),
            ]
        );
        assert_eq!(
            said(&verdict("203.0.113.9", &listings)),
            [
                ("value", json!("203.0.113.9")),
                ("match", json!("no match"))
            ]
        );
    }

    #[test]
    fn a_value_no_event_names_is_told_as_not_seen() {
        let seen = [ObservableActivity {
            value: "alice".to_owned(),
            event_count: 12,
            finding_count: 2,
            max_severity_id: 5,
            first_seen: DateTime::from_timestamp(1_792_054_800, 0),
            last_seen: None,
        }];
        assert_eq!(
            said(&activity_of("alice", &seen)),
            [
                ("value", json!("alice")),
                ("events", json!(12)),
                ("findings", json!(2)),
                ("worstSeverity", json!("Critical")),
                ("firstSeen", json!("2026-10-15T09:00:00.000Z")),
            ]
        );
        assert_eq!(
            said(&activity_of("Alice", &seen)),
            [
                ("value", json!("Alice")),
                ("events", json!(0)),
                ("findings", json!(0)),
                (
                    "note",
                    json!("not seen in window, spelled exactly so (case counts)")
                ),
            ]
        );
    }
}
