use super::*;
use crate::setup_actions::words::{term, text, PluralTemplate};

fn hosts() -> Value {
    json!({ "type": "Hosts" })
}

#[test]
fn a_table_keeps_what_was_read_and_says_the_rest() {
    let columns = [
        Column::text("name", "Name"),
        Column::text("status", "Status"),
        Column::number("restarts", "Restarts"),
        Column::date("lastSeen", "Last seen"),
    ];
    let steps = Sentence::of("{{step}}. {{title}}", vec![("title", text("Call Ana"))]);
    let rows = vec![
        vec![
            json!("web-1").into(),
            term("Stopped reporting").into(),
            json!(3.0).into(),
            json!("2026-01-01T00:00:00.000Z").into(),
        ],
        vec![
            json!("web-2").into(),
            steps.clone().into(),
            Value::Null.into(),
            Value::Null.into(),
        ],
    ];
    let title = Sentence::of("Containers of {{host}}", vec![("host", text("db-1"))]);
    let table = ReadWidget::table(&title, &columns, rows)
        .saying(&Sentence::plain("Averages"))
        .opening(hosts());
    assert_eq!(
        table.to_json(),
        json!({
            "id": "",
            "type": "Table",
            "title": "Containers of db-1",
            "description": "Averages",
            "data": {
                "columns": [
                    { "key": "name", "title": "Name", "type": "text" },
                    { "key": "status", "title": "Status", "type": "text" },
                    { "key": "restarts", "title": "Restarts", "type": "number" },
                    { "key": "lastSeen", "title": "Last seen", "type": "date" },
                ],
                "rows": [
                    {
                        "name": "web-1",
                        "status": "Stopped reporting",
                        "restarts": 3,
                        "lastSeen": "2026-01-01T00:00:00.000Z",
                    },
                    { "name": "web-2", "status": steps.english() },
                ],
                "link": { "type": "Hosts" },
                "tableWords": {
                    "title": {
                        "template": "Containers of {{host}}",
                        "values": { "host": "db-1" },
                    },
                    "description": { "template": "Averages" },
                    "cells": [
                        { "status": { "term": "Stopped reporting" } },
                        { "status": steps.to_json() },
                    ],
                },
            },
        })
    );
}

#[test]
fn a_chart_goes_by_time_and_leaves_a_gap_where_there_was_no_value() {
    let series = [Series {
        name: "web-1".to_owned(),
        // As an aggregate answers them: the newest first.
        points: vec![
            ("2026-01-01T00:02:00.000Z".to_owned(), Some(7.0)),
            ("2026-01-01T00:01:00.000Z".to_owned(), None),
            ("2026-01-01T00:00:00.000Z".to_owned(), Some(12.5)),
        ],
    }];
    let title = Sentence::plain("Log volume");
    let drawn = json!([{
        "name": "web-1",
        "points": [
            { "x": "2026-01-01T00:00:00.000Z", "y": 12.5 },
            { "x": "2026-01-01T00:01:00.000Z", "y": null },
            { "x": "2026-01-01T00:02:00.000Z", "y": 7 },
        ],
    }]);
    let words = json!({ "title": { "template": "Log volume" } });

    let lines = ReadWidget::lines_over_time(&title, &series)
        .with("bucketTimezone", json!("UTC"))
        .with("unit", Value::Null);
    assert_eq!(
        lines.to_json(),
        json!({
            "id": "",
            "type": "TimeSeriesChart",
            "title": "Log volume",
            "data": {
                "series": drawn,
                "xIsTime": true,
                "bucketTimezone": "UTC",
                "tableWords": words,
            },
        })
    );
    let bars = ReadWidget::bars_over_time(&title, &series).with("unit", json!("logs"));
    assert_eq!(
        bars.to_json(),
        json!({
            "id": "",
            "type": "BarChart",
            "title": "Log volume",
            "data": {
                "series": drawn,
                "stacked": true,
                "xIsTime": true,
                "unit": "logs",
                "tableWords": words,
            },
        })
    );
}

#[test]
fn a_list_of_records_and_a_trace_keep_their_items() {
    let title = Sentence::plain("Active incidents");
    let item = json!({ "id": "7d0e", "number": "#12", "title": "Checkout is down" });
    for (of, kind) in [
        (RecordList::Incidents, "IncidentList"),
        (RecordList::Alerts, "AlertList"),
        (RecordList::Exceptions, "ExceptionList"),
    ] {
        let list = ReadWidget::records(of, &title, vec![item.clone()]).noting(Some(String::new()));
        assert_eq!(
            list.to_json(),
            json!({
                "id": "",
                "type": kind,
                "title": "Active incidents",
                "data": {
                    "items": [item],
                    "tableWords": { "title": { "template": "Active incidents" } },
                },
            })
        );
    }
    let span = json!({ "spanId": "a1", "name": "GET /", "durationMs": 12.5 });
    assert_eq!(
        ReadWidget::trace(&title, vec![span.clone()], 12.5)
            .noting(Some("GET /".to_owned()))
            .to_json(),
        json!({
            "id": "",
            "type": "TraceWaterfall",
            "title": "Active incidents",
            "description": "GET /",
            "data": {
                "spans": [span],
                "totalDurationMs": 12.5,
                "tableWords": { "title": { "template": "Active incidents" } },
            },
        })
    );
}

#[test]
fn a_card_says_each_thing_once() {
    let card = |color: &str| ReadCard {
        title: "Monitor".to_owned(),
        heading: "Checkout".to_owned(),
        kind: "Monitor",
        line: vec![term("Website").into(), json!("Operational").into()],
        facts: vec![
            (term("Name").into(), json!("Checkout").into()),
            (term("Status").into(), json!("Operational").into()),
            (term("Interval").into(), json!("1 minute").into()),
        ],
        status_color: Some(color.to_owned()),
    };
    let drawn = ReadWidget::from(card("#0a0")).to_json();
    assert_eq!(
        drawn,
        json!({
            "id": "",
            "type": "ResourceCard",
            "title": "Monitor",
            "data": {
                "resourceType": "Monitor",
                "heading": "Checkout",
                "subheading": "Website · Operational",
                "statusColor": "#0a0",
                "fields": [{ "label": "Interval", "value": "1 minute" }],
                "words": {
                    "kind": { "term": "Monitor" },
                    "line": [{ "term": "Website" }, "Operational"],
                    "facts": [{ "label": { "term": "Interval" }, "value": "1 minute" }],
                },
                "origin": "Read",
            },
        })
    );
    // A colour is drawn as it is written, so nothing but a colour is.
    for not_one in ["", "red", "#0a0a", "#00aa00;", "0a0"] {
        let drawn = ReadWidget::from(card(not_one)).to_json();
        assert_eq!(drawn["data"].get("statusColor"), None, "{not_one}");
    }
}

#[test]
fn a_source_is_said_in_english_and_by_its_template() {
    const RUNS: PluralTemplate = PluralTemplate {
        one: "{{count}} run",
        other: "{{count}} runs",
    };
    let label = ReadLabel::from(Sentence::of(
        "AI investigation for {{subject}} ({{runs}})",
        vec![
            ("subject", text("#12")),
            (
                "runs",
                SentenceValue::List(vec![Sentence::counting(RUNS, 1, Vec::new())]),
            ),
        ],
    ));
    assert_eq!(label.text(), "AI investigation for #12 (1 run)");
    assert_eq!(
        label.words(),
        Some(json!({
            "template": "AI investigation for {{subject}} ({{runs}})",
            "values": {
                "subject": "#12",
                "runs": { "list": [{ "template": "{{count}} runs", "count": 1 }] },
            },
        }))
    );
    let data = ReadLabel::from("GET /checkout");
    assert_eq!((data.text(), data.words()), ("GET /checkout", None));
}

#[test]
fn a_widget_names_its_source() {
    let widget = ReadWidget::table(&Sentence::plain("Hosts"), &[], Vec::new()).to_json();
    let placed = of_source(widget, "W2", "C3");
    assert_eq!(placed["id"], "W2");
    assert_eq!(placed["citationId"], "C3");
    assert_eq!(placed["type"], "Table");
}
