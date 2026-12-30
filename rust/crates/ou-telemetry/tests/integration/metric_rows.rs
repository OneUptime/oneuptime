//! `MetricService.insertJsonRows` (`ou_telemetry::metric_rows`): the settings
//! an insert is sent with, as Node's `getInsertJsonRowsSettings` gives them
//! (its tests, `InsertJsonRowsSettings.test.ts`), and rows written to a real
//! ClickHouse as Node's builders make them.

use ou_db_ch::settings::METRIC_TABLE;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig, ClickHouseError};
use ou_telemetry::metric_rows::{
    insert_json_rows, insert_json_rows_settings, insert_metric_rows, should_wait_for_async_insert,
    InsertJsonRowsOptions,
};
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn settings(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
        .collect()
}

fn options(token: Option<&str>, asked: &[(&str, &str)]) -> InsertJsonRowsOptions {
    InsertJsonRowsOptions {
        dedup_token: token.map(ToString::to_string),
        clickhouse_settings: settings(asked),
    }
}

#[test]
fn without_a_token_an_insert_is_async_with_the_ack_mode() {
    assert_eq!(
        insert_json_rows_settings(&options(None, &[]), false),
        settings(&[("async_insert", "1"), ("wait_for_async_insert", "0")])
    );
    assert_eq!(
        insert_json_rows_settings(&options(None, &[]), true),
        settings(&[("async_insert", "1"), ("wait_for_async_insert", "1")])
    );
}

#[test]
fn an_explicit_token_makes_the_insert_synchronous_carrying_it() {
    assert_eq!(
        insert_json_rows_settings(&options(Some("own-change:job:42"), &[]), true),
        settings(&[
            ("async_insert", "0"),
            ("insert_deduplication_token", "own-change:job:42"),
        ])
    );
}

#[test]
fn whatever_else_the_caller_asks_for_a_tokens_insert_stays_synchronous() {
    let asked = [
        ("async_insert", "0"),
        ("insert_distributed_sync", "1"),
        ("wait_for_async_insert", "1"),
    ];
    assert_eq!(
        insert_json_rows_settings(&options(Some("change-detection:a"), &asked), false),
        settings(&[
            ("async_insert", "0"),
            ("insert_distributed_sync", "1"),
            ("wait_for_async_insert", "1"),
            ("insert_deduplication_token", "change-detection:a"),
        ])
    );
}

#[test]
fn an_insert_asked_to_be_async_is_sent_without_its_token() {
    let asked = [
        ("async_insert", "1"),
        ("async_insert_busy_timeout_ms", "1000"),
    ];
    assert_eq!(
        insert_json_rows_settings(&options(Some("fanin:MetricItemV3:019a"), &asked), false),
        settings(&[
            ("async_insert", "1"),
            ("wait_for_async_insert", "0"),
            ("async_insert_busy_timeout_ms", "1000"),
        ])
    );
}

#[test]
fn an_async_insert_never_carries_a_token_even_one_put_in_its_settings() {
    let asked = [
        ("insert_deduplication_token", "slipped-in"),
        ("async_insert_deduplicate", "1"),
    ];
    assert_eq!(
        insert_json_rows_settings(&options(None, &asked), false),
        settings(&[("async_insert", "1"), ("wait_for_async_insert", "0")])
    );
}

#[test]
fn the_callers_settings_win_over_the_defaults_of_an_untokened_insert() {
    let asked = [("wait_for_async_insert", "1"), ("async_insert", "0")];
    assert_eq!(
        insert_json_rows_settings(&options(None, &asked), false),
        settings(&[("async_insert", "0"), ("wait_for_async_insert", "1")])
    );
}

#[test]
fn a_setting_given_twice_keeps_the_later_value_at_the_first_place() {
    let asked = [
        ("async_insert", "1"),
        ("async_insert_busy_timeout_ms", "200"),
        ("async_insert", "0"),
    ];
    // An empty token is no token, as in Node.
    assert_eq!(
        insert_json_rows_settings(&options(Some(""), &asked), true),
        settings(&[
            ("async_insert", "0"),
            ("wait_for_async_insert", "1"),
            ("async_insert_busy_timeout_ms", "200"),
        ])
    );
}

#[test]
fn an_async_insert_waits_for_its_flush_unless_told_false_or_0() {
    for waits in [
        None,
        Some(""),
        Some("true"),
        Some("1"),
        Some("no"),
        Some("\u{85}false"),
    ] {
        assert!(should_wait_for_async_insert(waits), "{waits:?}");
    }
    for fire_and_forget in [
        Some("false"),
        Some(" FALSE "),
        Some("0"),
        Some("\u{feff}0\t"),
    ] {
        assert!(
            !should_wait_for_async_insert(fire_and_forget),
            "{fire_and_forget:?}"
        );
    }
}

/// A metric row as Node's `MonitorMetricUtil.buildMonitorMetricRow` builds
/// one, its gauge `value` given.
fn metric_row(id: &str, project_id: &str, name: &str, value: f64) -> Value {
    json!({
        "_id": id,
        "createdAt": "2026-12-14 08:00:00",
        "projectId": project_id,
        "primaryEntityId": project_id,
        "primaryEntityType": "Monitor",
        "name": name,
        "aggregationTemporality": null,
        "metricPointType": "Gauge",
        "time": "2026-12-14 08:00:00",
        "startTime": null,
        "timeUnixNano": "1797235200000000000",
        "startTimeUnixNano": null,
        "attributes": { "monitorId": "m-1", "probeName": "p\"1" },
        "attributeKeys": ["monitorId", "probeName"],
        "isMonotonic": null,
        "count": null,
        "sum": null,
        "min": null,
        "max": null,
        "bucketCounts": [],
        "explicitBounds": [],
        "value": value,
        "retentionDate": "2027-01-13 08:00:00",
    })
}

async fn metric_values(
    ch: &ClickHouseClient,
    project_id: &str,
) -> Result<Vec<Value>, ClickHouseError> {
    ch.query_json_rows::<Value>(&format!(
        "SELECT name, value, attributes, attributeKeys, toString(timeUnixNano) AS t FROM {METRIC_TABLE} WHERE projectId = '{project_id}' ORDER BY name"
    ))
    .await
}

#[tokio::test]
async fn metric_rows_are_stored_as_node_builds_them() -> TestResult {
    let (_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = uuid::Uuid::new_v4().to_string();
    let mut rows = [
        metric_row(
            &uuid::Uuid::now_v7().to_string(),
            &project_id,
            "monitor.response.time",
            12.5,
        ),
        metric_row(
            &uuid::Uuid::now_v7().to_string(),
            &project_id,
            "monitor.is.online",
            1.0,
        ),
    ];
    // A row is sent without the keys of its attributes, and ClickHouse fills them in.
    let without_keys = rows[1].as_object_mut().ok_or("a row")?;
    assert!(without_keys.remove("attributeKeys").is_some());

    insert_metric_rows(&ch, &rows).await?;

    // Waited for its flush, the rows are there once the insert returns.
    let stored = metric_values(&ch, &project_id).await?;
    assert_eq!(
        stored,
        vec![
            json!({
                "name": "monitor.is.online",
                "value": 1,
                "attributes": { "monitorId": "m-1", "probeName": "p\"1" },
                "attributeKeys": ["monitorId", "probeName"],
                "t": "1797235200000000000",
            }),
            json!({
                "name": "monitor.response.time",
                "value": 12.5,
                "attributes": { "monitorId": "m-1", "probeName": "p\"1" },
                "attributeKeys": ["monitorId", "probeName"],
                "t": "1797235200000000000",
            }),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_tokened_insert_is_sent_synchronously_with_its_token() -> TestResult {
    let (_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = uuid::Uuid::new_v4().to_string();
    let row = metric_row(
        &uuid::Uuid::now_v7().to_string(),
        &project_id,
        "slo.burn.rate",
        0.5,
    );
    // A token with a quote and a backslash in it reaches ClickHouse as it is.
    let options = options(
        Some("own-change:it's\\1"),
        &[("insert_distributed_sync", "1")],
    );

    insert_json_rows(&ch, METRIC_TABLE, &[row], &options).await?;

    assert_eq!(metric_values(&ch, &project_id).await?.len(), 1);
    Ok(())
}

/// A client of a ClickHouse that is not there.
fn unreachable_clickhouse() -> Result<ClickHouseClient, ClickHouseError> {
    ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:9"))
}

#[tokio::test]
async fn no_rows_send_nothing() -> TestResult {
    insert_metric_rows(&unreachable_clickhouse()?, &[]).await?;
    Ok(())
}

#[tokio::test]
async fn a_table_or_setting_that_is_not_a_name_is_refused_before_anything_is_sent() -> TestResult {
    let ch = unreachable_clickhouse()?;
    let row = json!({ "name": "x" });
    let bad_table = insert_json_rows(
        &ch,
        "MetricItemV3; DROP",
        std::slice::from_ref(&row),
        &InsertJsonRowsOptions::default(),
    )
    .await;
    assert!(
        matches!(bad_table, Err(ClickHouseError::BadQuery(_))),
        "{bad_table:?}"
    );
    let bad_setting = insert_json_rows(
        &ch,
        METRIC_TABLE,
        &[row],
        &options(None, &[("max threads", "1")]),
    )
    .await;
    assert!(
        matches!(bad_setting, Err(ClickHouseError::BadQuery(_))),
        "{bad_setting:?}"
    );
    Ok(())
}

#[tokio::test]
async fn an_insert_that_fails_is_logged_and_returned() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let failed = insert_json_rows(
        &ch,
        "NoSuchTable",
        &[json!({ "name": "x" })],
        &InsertJsonRowsOptions::default(),
    )
    .await;
    assert!(
        matches!(failed, Err(ClickHouseError::Http(_))),
        "{failed:?}"
    );
    Ok(())
}
