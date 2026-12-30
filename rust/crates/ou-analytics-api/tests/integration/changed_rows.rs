//! What a change or a deletion of one row of telemetry does in ClickHouse. With several shards
//! any of them may hold the row, so each is told.

use crate::common::{
    inlined_statement, ndjson, send_json, server_admin_headers, telemetry_row, HeaderCallers,
    MockClickHouse,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::Utc;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{sleep, Instant};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// How long ClickHouse may take to change or delete a row.
const LIMIT: Duration = Duration::from_secs(60);

/// Asks for the log `first` to be changed to `to`, or, without it, deleted.
async fn change_first(router: &Router, to: Option<Value>) -> TestResult {
    let method = if to.is_some() {
        Method::PUT
    } else {
        Method::DELETE
    };
    let body = to.map(|to| json!({ "data": to }));
    let headers = server_admin_headers();
    let (status, answer) = send_json(router, method, "/logs/first", &headers, body).await?;
    assert_eq!((status, answer.as_str()), (StatusCode::OK, "{}"));
    Ok(())
}

#[tokio::test]
async fn a_row_is_changed_and_deleted_on_every_server_of_the_cluster() -> TestResult {
    let mock = MockClickHouse::start(|request| {
        if request.contains("DELETE FROM ") {
            let refused =
                "Code: 48. DB::Exception: DELETE query is not supported (NOT_IMPLEMENTED)";
            (500, refused.to_string())
        } else {
            (200, ndjson(&[json!({ "existsFlag": 1 })]))
        }
    })
    .await?;
    let router = mock.router()?;
    change_first(&router, Some(json!({ "severityNumber": 13 }))).await?;
    change_first(&router, None).await?;

    let sent = mock.requests.lock().clone();
    let changes: Vec<String> = sent
        .iter()
        .map(|request| inlined_statement(request))
        .filter(|statement| !statement.starts_with("SELECT "))
        .collect();
    let logs = "oneuptime.LogItemV3Local ON CLUSTER 'oneuptime'";
    let expected = [
        format!("ALTER TABLE {logs} UPDATE severityNumber = "),
        format!("DELETE FROM {logs} WHERE TRUE AND "),
        // ClickHouse refuses the quick deletion, so the slower one follows.
        format!("ALTER TABLE {logs} DELETE WHERE TRUE AND "),
    ];
    assert_eq!(changes.len(), expected.len(), "{changes:#?}");
    for (change, start) in changes.iter().zip(&expected) {
        assert!(change.starts_with(start), "{change}\nand not {start}");
    }
    Ok(())
}

#[tokio::test]
async fn a_changed_log_reads_as_changed_and_a_deleted_one_is_gone() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let logs = ["first", "second"]
        .map(|id| telemetry_row(Utc::now(), json!({ "_id": id, "severityNumber": 9 })));
    clickhouse
        .insert_json_each_row_bytes("LogItemV3", ndjson(&logs).as_bytes())
        .await?;
    let state = AnalyticsApiState::new(clickhouse.clone(), Arc::new(HeaderCallers));
    let router = analytics_router(Arc::new(state));

    let read_as = async |expected: &str| -> TestResult {
        let until = Instant::now() + LIMIT;
        loop {
            let logs = clickhouse
                .execute("SELECT _id, severityNumber FROM LogItemV3 ORDER BY _id FORMAT CSV")
                .await?;
            if logs == expected {
                return Ok(());
            }
            if Instant::now() > until {
                return Err(format!("the logs read {logs:?} and not {expected:?}").into());
            }
            sleep(Duration::from_millis(100)).await;
        }
    };
    read_as("\"first\",9\n\"second\",9\n").await?;
    change_first(&router, Some(json!({ "severityNumber": 13 }))).await?;
    read_as("\"first\",13\n\"second\",9\n").await?;
    change_first(&router, None).await?;
    read_as("\"second\",9\n").await
}
