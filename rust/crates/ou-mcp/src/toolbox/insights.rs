//! OneUptime AI's insights: the early warnings its sensors found in the telemetry, and how each
//! was triaged (`Common/Server/Utils/AI/Toolbox/AIMetaTools.ts`, `QueryAIInsightsTool`).

use chrono::Duration;
use ou_ai::read_widgets::{Column, ReadWidget};
use ou_ai::setup_actions::words::Sentence;
use serde_json::{json, Map, Value};

use super::args::Args;
use super::error::ToolError;
use super::read::{between, moment_text, value_of, Page, Reader};
use super::serialize::{serialize_rows, Row, Serialized, HIDE_ALL};
use super::shown::{cells_with, figure, named};
use super::ToolOutput;

/// What an insight can be (`AIInsightStatus`).
const STATUSES: [&str; 5] = [
    "Detected",
    "ActionRequired",
    "FixOpened",
    "Resolved",
    "Dismissed",
];

/// What the insights inbox calls a status, a severity and what the triage made of one.
const STATUS_NAMES: [(&str, &str); 5] = [
    ("Detected", "Detected"),
    ("ActionRequired", "Needs Attention"),
    ("FixOpened", "Fix task"),
    ("Resolved", "Resolved"),
    ("Dismissed", "Dismissed"),
];
const SEVERITIES: [(&str, &str); 3] = [("High", "High"), ("Medium", "Medium"), ("Low", "Low")];
const TRIAGES: [(&str, &str); 5] = [
    ("code-fault", "Code fault"),
    ("user-error", "User error"),
    ("expected-denial", "Expected denial"),
    ("infrastructure", "Infrastructure"),
    ("unknown", "Unclassified"),
];

/// The status `asked` names, whatever its case.
fn status_named(asked: &str) -> Option<&'static str> {
    STATUSES
        .iter()
        .find(|status| status.eq_ignore_ascii_case(asked))
        .copied()
}

/// What an agent is told of a status no insight can be in: nothing is read, and the answer says
/// which there are, as Node's did.
fn invalid_status(asked: &str) -> ToolOutput {
    let refusal = Serialized {
        text: format!(
            "Error: status \"{asked}\" is not a valid AI insight status. Valid statuses: {}.",
            STATUSES.join(", ")
        ),
        row_count: 0,
        redaction_count: 0,
        is_truncated: false,
    };
    let label = Sentence::plain("AI insights (invalid status filter)");
    ToolOutput::of(refusal, label, None)
}

/// `query_ai_insights`: the insights last seen in a window, the latest first; or one, with its
/// evidence, however long ago it was seen.
pub(super) async fn query_ai_insights(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let insight_id = args.string("insightId");
    let status = match args.string("status") {
        None => None,
        Some(asked) => match status_named(asked) {
            Some(status) => Some(status),
            None => return Ok(invalid_status(asked)),
        },
    };
    let lookback_days = args.number("lookbackDays", 7, 1, 90);

    // Last seen, not first: a finding the sensors still see today is the live warning this is
    // for. One asked for by its id is read whenever it was seen.
    let mut query = Map::from_iter([("projectId".to_owned(), json!(read.project_id()))]);
    match insight_id {
        Some(id) => {
            query.insert("_id".to_owned(), json!(id));
        }
        None => {
            let end = args.now();
            query.insert(
                "lastSeenAt".to_owned(),
                between(end - Duration::days(lookback_days), end),
            );
        }
    }
    if let Some(service) = args.string("serviceId") {
        query.insert("telemetryServiceId".to_owned(), json!(service));
    }
    if let Some(status) = status {
        query.insert("status".to_owned(), json!(status));
    }

    let total = read.count("AIInsight", query.clone()).await?;
    let mut select = Map::from_iter(
        [
            "_id",
            "insightType",
            "status",
            "severity",
            "classification",
            "title",
            "serviceName",
            "telemetryServiceId",
            "metricName",
            "occurrenceCount",
            "firstSeenAt",
            "lastSeenAt",
            "triageSummaryMarkdown",
            "humanVerdict",
        ]
        .map(|column| (column.to_owned(), json!(true))),
    );
    if insight_id.is_some() {
        select.insert("detailMarkdown".to_owned(), json!(true));
    }
    let page = match insight_id {
        Some(_) => Page::first(1),
        None => Page::asked(&args, 10, 25),
    };
    let insights = read
        .records(
            "AIInsight",
            Value::Object(query),
            Value::Object(select),
            json!({ "lastSeenAt": "DESC" }),
            page,
        )
        .await?;

    let rows: Vec<Row> = insights
        .iter()
        .map(|insight| {
            let value = |key: &str| value_of(insight, key);
            let mut row: Row = vec![
                ("id", value("_id")),
                ("insightType", value("insightType")),
                ("status", value("status")),
                ("severity", value("severity")),
                ("classification", value("classification")),
                ("title", value("title")),
                ("serviceName", value("serviceName")),
                ("telemetryServiceId", value("telemetryServiceId")),
                ("metricName", value("metricName")),
                ("occurrenceCount", value("occurrenceCount")),
                ("firstSeenAt", moment_text(insight, "firstSeenAt")),
                ("lastSeenAt", moment_text(insight, "lastSeenAt")),
                ("humanVerdict", value("humanVerdict")),
                ("triageSummary", value("triageSummaryMarkdown")),
            ];
            if insight_id.is_some() {
                row.push(("detailMarkdown", value("detailMarkdown")));
            }
            row
        })
        .collect();
    let mut result = serialize_rows(&rows, HIDE_ALL);
    result.text = page.saying_which_rows(rows.len(), total, &result.text);
    let days = usize::try_from(lookback_days).unwrap_or_default();
    let days = ("days", figure(days));
    let count = (
        "count",
        figure(usize::try_from(total).unwrap_or(usize::MAX)),
    );
    let table = (!rows.is_empty()).then(|| {
        let columns = [
            Column::text("severity", "Severity"),
            Column::text("title", "Finding"),
            Column::text("serviceName", "Service"),
            Column::text("status", "Status"),
            Column::text("classification", "Triage"),
            Column::date("lastSeenAt", "Last seen"),
        ];
        let cells = cells_with(&rows, &columns, |key, value| match key {
            "severity" => named(value, &SEVERITIES),
            "status" => named(value, &STATUS_NAMES),
            "classification" => named(value, &TRIAGES),
            _ => value.into(),
        });
        let title = Sentence::of("AI insights ({{count}})", vec![count.clone()]);
        ReadWidget::table(&title, &columns, cells).saying(&Sentence::of(
            "Preventive findings seen in the last {{days}}d",
            vec![days.clone()],
        ))
    });
    let label = Sentence::of(
        "AI insights, last {{days}}d ({{count}} found)",
        vec![days, count],
    );
    // The insights have no page of their own to link to, as in Node.
    Ok(ToolOutput::of(result, label, None).showing(table))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_is_named_in_any_case_and_an_unknown_one_reads_nothing() {
        assert_eq!(status_named("actionrequired"), Some("ActionRequired"));
        assert_eq!(status_named("Dismissed"), Some("Dismissed"));
        assert_eq!(status_named("Open"), None);
        let refused = invalid_status("Open");
        assert_eq!(
            refused.result.text,
            "Error: status \"Open\" is not a valid AI insight status. Valid statuses: Detected, ActionRequired, FixOpened, Resolved, Dismissed."
        );
        assert_eq!(refused.result.row_count, 0);
        assert_eq!(refused.label.text(), "AI insights (invalid status filter)");
        assert!(refused.target.is_none());
    }
}
