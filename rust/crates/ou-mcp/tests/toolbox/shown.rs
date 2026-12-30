//! What a read of OneUptime AI leaves under an answer, as the Dashboard reads it
//! (`AIChatWidget`): the whole of it, for each way something is drawn - beside the text the model
//! is told, never instead of it.

use chrono::{Duration, Utc};
use ou_db_ch::testing::fresh_clickhouse;
use ou_db_pg::InteractionProps;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::harness::{
    insert, insert_row, iso, metric_point, record, TestResult, CHECKOUT, PROJECT_A,
};
use crate::responses::{id, with};
use crate::shared_reads::{member, AnyResult, Server};
use crate::telemetry::{log, span};

/// What `tool` leaves under an answer to a member, without its Open, which leads where the
/// source's does; null for nothing.
pub(crate) async fn shown(server: &Server, tool: &str, arguments: Value) -> AnyResult<Value> {
    shown_to(&member(), server, tool, arguments).await
}

/// What it leaves under an answer to somebody else.
pub(crate) async fn shown_to(
    reader: &InteractionProps,
    server: &Server,
    tool: &str,
    arguments: Value,
) -> AnyResult<Value> {
    let outcome = server.answer(reader, tool, arguments).await??;
    assert!(outcome.success && !outcome.text.is_empty(), "{outcome:?}");
    let source = outcome.details.ok_or("no source")?;
    let Some(mut widget) = source.widget else {
        return Ok(Value::Null);
    };
    let data = widget["data"].as_object_mut();
    let link = data.and_then(|data| data.remove("link"));
    assert_eq!(link, source.target, "{tool}");
    Ok(widget)
}

/// A record of a list without the moment it says, which is one.
fn without_moment(item: &Value, key: &str) -> Value {
    let mut item = item.clone();
    let moment = item.as_object_mut().and_then(|item| item.remove(key));
    let moment = moment.as_ref().and_then(Value::as_str).unwrap_or_default();
    assert!(
        chrono::DateTime::parse_from_rfc3339(moment).is_ok(),
        "{key}: {moment}"
    );
    item
}

#[tokio::test]
async fn incidents_alerts_and_exceptions_are_lists() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let last_seen = iso(Utc::now() - Duration::minutes(5));
    let exception = record(
        PROJECT_A,
        json!({
            "primaryEntityId": CHECKOUT, "message": "card declined",
            "exceptionType": "PaymentError", "fingerprint": "f1", "occuranceCount": 1200,
            "firstSeenAt": last_seen, "lastSeenAt": last_seen, "isResolved": false,
        }),
    );
    insert_row(&server.pool, "TelemetryException", exception).await?;

    let active = shown(&server, "query_incidents", json!({ "state": "active" })).await?;
    let items = active["data"]["items"].as_array().ok_or("incidents")?;
    let items: Vec<Value> = items
        .iter()
        .map(|item| without_moment(item, "createdAt"))
        .collect();
    assert_eq!(
        items,
        [
            json!({
                "id": id("Search returns nothing"), "incidentNumber": 43,
                "title": "Search returns nothing", "state": "Identified", "severity": "Critical",
            }),
            json!({
                "id": id("Checkout is down"), "incidentNumber": 41, "title": "Checkout is down",
                "state": "Acknowledged", "severity": "Critical",
            }),
        ]
    );
    let of_lists = |mut list: Value| {
        list["data"]["items"] = json!([]);
        list
    };
    assert_eq!(
        of_lists(active),
        json!({
            "id": "",
            "type": "IncidentList",
            "title": "Active incidents (2)",
            "description": "Regardless of when they were created",
            "data": {
                "items": [],
                "tableWords": {
                    "title": {
                        "template": "Active incidents ({{count}})",
                        "values": { "count": { "figure": 2 } },
                    },
                    "description": { "template": "Regardless of when they were created" },
                },
            },
        })
    );

    // One alone is a list of one, with what is written about it.
    let one = shown(
        &server,
        "query_alerts",
        json!({ "alertId": id("Disk is 90% full") }),
    )
    .await?;
    assert_eq!(
        without_moment(&one["data"]["items"][0], "createdAt"),
        json!({
            "id": id("Disk is 90% full"), "alertNumber": 7, "title": "Disk is 90% full",
            "description": "No space left on db-1", "state": "Identified",
            "severity": "Critical",
        })
    );
    assert_eq!(
        of_lists(one),
        json!({
            "id": "",
            "type": "AlertList",
            "title": "Alert #7",
            "data": {
                "items": [],
                "tableWords": {
                    "title": { "template": "Alert {{alert}}", "values": { "alert": "#7" } },
                },
            },
        })
    );

    let exceptions = shown(
        &server,
        "top_exceptions",
        json!({ "lastSeenWithinHours": 24 }),
    )
    .await?;
    assert_eq!(
        exceptions,
        json!({
            "id": "",
            "type": "ExceptionList",
            "title": "Top exceptions (1)",
            "description": "Last 24h, by occurrence count",
            "data": {
                "items": [{
                    "type": "PaymentError", "message": "card declined", "occurrences": 1200,
                    "isResolved": false, "lastSeenAt": last_seen,
                }],
                "tableWords": {
                    "title": {
                        "template": "Top exceptions ({{count}})",
                        "values": { "count": { "figure": 1 } },
                    },
                    "description": {
                        "template": "Last {{hours}}h, by occurrence count",
                        "values": { "hours": { "figure": 24 } },
                    },
                },
            },
        })
    );

    // Nothing found is said in words alone.
    let resolved = json!({ "state": "resolved", "createdWithinHours": 1 });
    let none = shown(&server, "query_incidents", resolved).await?;
    assert_eq!(none, Value::Null);
    Ok(())
}

#[tokio::test]
async fn monitors_are_a_table_and_one_of_them_is_a_card() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let host = with(
        PROJECT_A,
        "database host",
        json!({
            "name": "db-1", "monitorType": "Server", "disableActiveMonitoring": true,
            "currentMonitorStatusId": id("operational"),
        }),
    );
    insert_row(&server.pool, "Monitor", host).await?;
    // Nothing checks the second, so its status is none it has now; the names are data.
    assert_eq!(
        shown(&server, "query_monitors", json!({})).await?["data"],
        json!({
            "columns": [
                { "key": "name", "title": "Monitor", "type": "text" },
                { "key": "type", "title": "Type", "type": "text" },
                { "key": "currentStatus", "title": "Status", "type": "text" },
            ],
            "rows": [
                { "name": "Checkout page", "type": "Website", "currentStatus": "Operational" },
                { "name": "db-1", "type": "Server / VM", "currentStatus": "Disabled" },
            ],
            "tableWords": {
                "title": {
                    "template": "Monitors ({{count}})", "values": { "count": { "figure": 2 } },
                },
                "description": { "template": "Non-operational first, Disabled last" },
                "cells": [
                    { "type": { "term": "Website" } },
                    { "type": { "term": "Server / VM" }, "currentStatus": { "term": "Disabled" } },
                ],
            },
        })
    );
    let monitor = |name: &str| json!({ "monitorId": id(name) });
    assert_eq!(
        shown(&server, "query_monitors", monitor("database host")).await?,
        json!({
            "id": "",
            "type": "ResourceCard",
            "title": "Monitor db-1",
            "data": {
                "resourceType": "Monitor",
                "heading": "db-1",
                "subheading": "Disabled",
                "statusColor": "#6b7280",
                "fields": [
                    { "label": "Type", "value": "Server / VM" },
                    { "label": "Last status", "value": "Operational" },
                    { "label": "Monitoring", "value": "Off - not checked" },
                ],
                "words": {
                    "kind": { "term": "Monitor" },
                    "line": [{ "template": "Disabled" }],
                    "facts": [
                        { "label": { "term": "Type" }, "value": { "term": "Server / VM" } },
                        { "label": { "term": "Last status" }, "value": "Operational" },
                        {
                            "label": { "term": "Monitoring" },
                            "value": { "term": "Off - not checked" },
                        },
                    ],
                },
                "origin": "Read",
            },
        })
    );
    let checked = shown(&server, "query_monitors", monitor("checkout monitor")).await?;
    let card = &checked["data"];
    assert_eq!(
        (&card["subheading"], &card["statusColor"], &card["fields"]),
        (
            &json!("Operational"),
            &json!("#000000"),
            &json!([{ "label": "Type", "value": "Website" }])
        )
    );
    Ok(())
}

#[tokio::test]
async fn telemetry_is_drawn_over_time_and_a_trace_as_its_spans() -> TestResult {
    let mut server = ou_testkit::or_skip!(Server::new().await?);
    let (_ch, client) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let hour = Utc::now().timestamp() / 3600 - 3;
    let start = chrono::DateTime::from_timestamp(hour * 3600, 0).ok_or("an hour")?;
    let end = start + Duration::hours(1);
    let at = |minutes: i64| start + Duration::minutes(minutes);
    let point = |minutes, value| {
        let attributes = json!({ "region": "eu" });
        metric_point(
            PROJECT_A,
            CHECKOUT,
            "cart.size",
            at(minutes),
            value,
            attributes,
        )
    };
    let points = [point(5, 10.0), point(5, 20.0), point(20, 7.5)];
    insert(&client, "MetricItemV3", &points).await?;
    let line = |id: &str, minutes: i64, severity: &str| {
        log(
            PROJECT_A,
            CHECKOUT,
            id,
            at(minutes),
            severity,
            "a line",
            json!({}),
        )
    };
    let lines = [
        line("l1", 0, "Information"),
        line("l2", 0, "Information"),
        line("l3", 0, "Error"),
        line("l4", 30, "Error"),
    ];
    insert(&client, "LogItemV3", &lines).await?;
    let trace = Uuid::new_v4().simple().to_string();
    let part = |id: &str, parent: &str, name: &str, after: i64, ms: i64, failed: bool| {
        let began = start + Duration::milliseconds(after);
        span(
            PROJECT_A, CHECKOUT, &trace, id, parent, name, began, ms, failed,
        )
    };
    let spans = [
        part("a1", "", "GET /checkout", 0, 250, false),
        part("b2", "a1", "charge the card", 40, 230, true),
    ];
    insert(&client, "SpanItemV3", &spans).await?;
    server.clickhouse = Some(client);

    let window = json!({
        "template": "{{start}} – {{end}}",
        "values": { "start": { "moment": iso(start) }, "end": { "moment": iso(end) } },
    });
    let over = |mut arguments: Value| {
        arguments["startTime"] = json!(iso(start));
        arguments["endTime"] = json!(iso(end));
        arguments
    };
    let under = format!("{} – {}", iso(start), iso(end));
    let metric = over(json!({ "metricName": "cart.size", "aggregationType": "Avg" }));
    assert_eq!(
        shown(&server, "query_metrics", metric).await?,
        json!({
            "id": "",
            "type": "TimeSeriesChart",
            "title": "Avg of cart.size",
            "description": under,
            "data": {
                "series": [{
                    "name": "Avg(cart.size)",
                    "points": [{ "x": iso(at(5)), "y": 15 }, { "x": iso(at(20)), "y": 7.5 }],
                }],
                "xIsTime": true,
                "valueLabel": "Avg",
                "tableWords": {
                    "title": {
                        "template": "{{aggregation}} of {{metric}}",
                        "values": { "aggregation": "Avg", "metric": "cart.size" },
                    },
                    "description": window,
                },
            },
        })
    );

    let volume = shown(&server, "log_histogram", over(json!({}))).await?;
    let bars = |name: &str, first: i64, last: i64| {
        json!({
            "name": name,
            "points": [{ "x": iso(at(0)), "y": first }, { "x": iso(at(30)), "y": last }],
        })
    };
    assert_eq!(
        volume,
        json!({
            "id": "",
            "type": "BarChart",
            "title": "Log volume by severity",
            "description": under,
            "data": {
                "series": [bars("Error", 1, 1), bars("Information", 2, 0)],
                "stacked": true,
                "xIsTime": true,
                "unit": "logs",
                "tableWords": {
                    "title": { "template": "Log volume by severity" },
                    "description": window,
                },
            },
        })
    );

    assert_eq!(
        shown(&server, "get_trace", json!({ "traceId": trace })).await?,
        json!({
            "id": "",
            "type": "TraceWaterfall",
            "title": "Trace waterfall (2 spans)",
            "description": "270 ms total",
            "data": {
                "spans": [
                    {
                        "spanId": "a1", "name": "GET /checkout", "startOffsetMs": 0,
                        "durationMs": 250, "isError": false,
                    },
                    {
                        "spanId": "b2", "parentSpanId": "a1", "name": "charge the card",
                        "startOffsetMs": 40, "durationMs": 230, "isError": true,
                    },
                ],
                "totalDurationMs": 270,
                "tableWords": {
                    "title": {
                        "template": "Trace waterfall ({{count}} spans)",
                        "values": { "count": { "figure": 2 } },
                    },
                    "description": {
                        "template": "{{duration}} ms total",
                        "values": { "duration": { "figure": 270 } },
                    },
                },
            },
        })
    );
    Ok(())
}
