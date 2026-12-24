//! What belongs to no trace is no part of one: a filter for all that is not of one trace keeps
//! it (#18918). So it is with the first span of a trace, and with a span that calls no model.

use crate::common::{
    ndjson, owner_headers, send_json, HeaderCallers, TEST_SERVICE_ID, TEST_TENANT_ID,
};
use axum::http::{Method, StatusCode};
use chrono::Utc;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_telemetry::otlp_codec::{
    log_record_to_row, span_to_row, AnyValue, OtlpLogRecord, OtlpSpan, RowMaterializeContext,
    ScalarEntityKeys,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TRACE: &str = "0af7651916cd43dd8448eb211c80319c";
const OTHER_TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
const FIRST_SPAN: &str = "b7ad6b7169203331";

#[tokio::test]
async fn a_filter_for_all_that_is_not_of_one_trace_keeps_what_is_of_none() -> TestResult {
    let (_db, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3", "SpanItemV3"]).await?);
    let now = Utc::now();
    let at = u64::try_from(now.timestamp_nanos_opt().ok_or("no time")?)?;
    let project = RowMaterializeContext {
        project_id: TEST_TENANT_ID.to_string(),
        primary_entity_id: TEST_SERVICE_ID.to_string(),
        primary_entity_type: "Service".to_string(),
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        resource_stamps: BTreeMap::new(),
        retention_days: 15,
        now,
    };

    let logs = [
        ("of the trace", TRACE),
        ("of another", OTHER_TRACE),
        ("of none", ""),
    ]
    .map(|(body, trace)| {
        let log = OtlpLogRecord {
            time_unix_nano: at,
            body: Some(AnyValue::String(body.to_string())),
            trace_id: trace.to_string(),
            ..OtlpLogRecord::default()
        };
        json!(log_record_to_row(&log, None, None, &project))
    });
    let spans = [
        ("first", FIRST_SPAN, ""),
        ("second", "00f067aa0ba902b7", FIRST_SPAN),
        ("third", "00f067aa0ba902b8", "00f067aa0ba902b7"),
    ]
    .map(|(name, id, parent)| {
        let span = OtlpSpan {
            trace_id: TRACE.to_string(),
            span_id: id.to_string(),
            parent_span_id: parent.to_string(),
            name: name.to_string(),
            start_time_unix_nano: at,
            end_time_unix_nano: at,
            ..OtlpSpan::default()
        };
        json!(span_to_row(&span, None, None, &project))
    });
    for (table, rows) in [("LogItemV3", &logs), ("SpanItemV3", &spans)] {
        clickhouse
            .insert_json_each_row_bytes(table, ndjson(rows).as_bytes())
            .await?;
    }
    let router = analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse,
        Arc::new(HeaderCallers),
    )));

    let not = |value: &str| json!({ "_type": "NotEqual", "value": value });
    for (path, column, filter, named_by, kept) in [
        (
            "/logs/get-list",
            "traceId",
            not(TRACE),
            "body",
            &["of another", "of none"][..],
        ),
        ("/logs/get-list", "traceId", json!(""), "body", &["of none"]),
        (
            "/span/get-list",
            "parentSpanId",
            not(FIRST_SPAN),
            "name",
            &["first", "third"],
        ),
        (
            "/span/get-list",
            "parentSpanId",
            json!(""),
            "name",
            &["first"],
        ),
        (
            "/span/get-list",
            "llmRequestModel",
            not("a-model"),
            "name",
            &["first", "second", "third"],
        ),
    ] {
        let query = json!({
            "query": { column: filter },
            "select": { column: true, named_by: true },
        });
        let (status, answer) = send_json(
            &router,
            Method::POST,
            path,
            &owner_headers(),
            Some(query.clone()),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{path} {query}: {answer}");
        let answer: Value = serde_json::from_str(&answer)?;
        let listed = answer["data"].as_array().ok_or("no list")?;
        let mut names: Vec<&str> = listed
            .iter()
            .filter_map(|row| row[named_by].as_str())
            .collect();
        names.sort_unstable();
        assert_eq!(names, kept, "{path} {query}");
        assert!(
            listed.iter().all(|row| row[column].is_string()),
            "{path}: {answer}"
        );
    }
    Ok(())
}
