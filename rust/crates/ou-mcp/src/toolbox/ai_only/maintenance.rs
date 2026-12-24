//! Planned maintenance: what is over, what is on and what is coming up
//! (`Common/Server/Utils/AI/Toolbox/ScheduledMaintenanceTools.ts`).

use chrono::Duration;
use serde_json::{json, Value};

use super::super::args::Args;
use super::super::citation::CitationTarget;
use super::super::error::ToolError;
use super::super::read::{
    moment_text, object, related, related_names, text, value_of, wire_date, Page, Reader,
};
use super::super::serialize::{serialize_rows, Row, HIDE_ALL};
use super::super::ToolOutput;

/// One event, with the monitors it is about.
async fn one_event(read: Reader<'_>, id: &str) -> Result<ToolOutput, ToolError> {
    let event = read
        .records(
            "ScheduledMaintenance",
            json!({ "_id": id }),
            json!({
                "_id": true, "title": true, "description": true,
                "scheduledMaintenanceNumber": true, "createdAt": true, "startsAt": true,
                "endsAt": true, "currentScheduledMaintenanceState": { "name": true },
                "monitors": { "_id": true, "name": true }, "labels": { "name": true },
            }),
            json!({}),
            Page::first(1),
        )
        .await?
        .into_iter()
        .next();
    let rows: Vec<Row> = event
        .iter()
        .map(|event| {
            let value = |key: &str| value_of(event, key);
            vec![
                ("id", value("_id")),
                (
                    "scheduledMaintenanceNumber",
                    value("scheduledMaintenanceNumber"),
                ),
                ("title", value("title")),
                ("description", value("description")),
                (
                    "state",
                    json!(related(event, "currentScheduledMaintenanceState", "name")),
                ),
                ("startsAt", moment_text(event, "startsAt")),
                ("endsAt", moment_text(event, "endsAt")),
                ("createdAt", moment_text(event, "createdAt")),
                ("affectedMonitors", json!(related_names(event, "monitors"))),
                ("labels", json!(related_names(event, "labels"))),
            ]
        })
        .collect();
    let number = event
        .as_ref()
        .and_then(|event| text(event, "scheduledMaintenanceNumber"))
        .map_or_else(|| id.to_owned(), |number| format!("#{number}"));
    Ok(ToolOutput::of(
        serialize_rows(&rows, HIDE_ALL),
        format!("Maintenance event {number}"),
        CitationTarget::page("ScheduledMaintenanceView").with("scheduledMaintenanceId", id),
    ))
}

/// `query_scheduled_maintenance`: the events that are on at some time between `pastDays` ago and
/// `upcomingDays` from now, the one that starts last first; or one of them in full.
pub(super) async fn query_scheduled_maintenance(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    if let Some(id) = args.string("scheduledMaintenanceId") {
        return one_event(read, id).await;
    }
    let past = args.number("pastDays", 30, 0, 365);
    let upcoming = args.number("upcomingDays", 30, 0, 365);
    let page = Page::asked(&args, 10, 25);
    let (from, until) = (
        args.now() - Duration::days(past),
        args.now() + Duration::days(upcoming),
    );
    let query = json!({
        "startsAt": { "_type": "LessThanOrEqual", "value": wire_date(until) },
        "endsAt": { "_type": "GreaterThanOrEqual", "value": wire_date(from) },
    });
    let events = read
        .records(
            "ScheduledMaintenance",
            query.clone(),
            json!({
                "_id": true, "title": true, "scheduledMaintenanceNumber": true,
                "startsAt": true, "endsAt": true,
                "currentScheduledMaintenanceState": { "name": true },
                "monitors": { "_id": true, "name": true },
            }),
            json!({ "startsAt": "DESC" }),
            page,
        )
        .await?;
    let total = read.count("ScheduledMaintenance", object(query)).await?;
    let rows: Vec<Row> = events
        .iter()
        .map(|event| {
            let value = |key: &str| -> Value { value_of(event, key) };
            vec![
                ("id", value("_id")),
                (
                    "scheduledMaintenanceNumber",
                    value("scheduledMaintenanceNumber"),
                ),
                ("title", value("title")),
                (
                    "state",
                    json!(related(event, "currentScheduledMaintenanceState", "name")),
                ),
                ("startsAt", moment_text(event, "startsAt")),
                ("endsAt", moment_text(event, "endsAt")),
                ("affectedMonitors", json!(related_names(event, "monitors"))),
            ]
        })
        .collect();
    let mut result = serialize_rows(&rows, HIDE_ALL);
    result.text = page.saying_which_rows(rows.len(), total, &result.text);
    Ok(ToolOutput::of(
        result,
        format!(
            "Scheduled maintenance, -{past}d/+{upcoming}d ({})",
            Page::count_words(rows.len(), total)
        ),
        CitationTarget::page("ScheduledMaintenanceEvents"),
    ))
}
