//! `MetricService.insertJsonRows` (`ou_telemetry::metric_rows`): the settings
//! an insert is sent with, as Node's `getInsertJsonRowsSettings` gives them
//! (its tests, `InsertJsonRowsSettings.test.ts`), and rows written to a real
//! ClickHouse as Node's builders make them.

use chrono::{TimeZone, Utc};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig, ClickHouseError};
use ou_telemetry::metric_rows::{
    insert_json_rows, insert_json_rows_settings, insert_metric_rows, should_wait_for_async_insert,
    InsertJsonRowsOptions, METRIC_TABLE,
};
use ou_telemetry::otlp_codec::{
    decode_metrics_json, metric_to_rows, OtlpMetric, OtlpMetricData, RowMaterializeContext,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;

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
    let rows = [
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

/// Regression tests for A5-T4-10 (preserve deduplicated summaryQuantiles on OTLP/JSON stale
/// markers even when quantile value is "NaN", while dropping non-finite values on non-stale
/// points) and A5-T4-15 (fall back timeUnixNano to ctx.now across all 5 metric point kinds when
/// datapoint timeUnixNano is 0).
#[test]
fn otlp_json_summary_stale_quantiles_and_zero_timestamp_fallback() -> TestResult {
    let now = Utc
        .with_ymd_and_hms(2026, 5, 14, 10, 30, 0)
        .single()
        .ok_or("invalid timestamp")?;
    let expected_now_nano = now.timestamp_nanos_opt().ok_or("no nanos")? as u64;
    let ctx = RowMaterializeContext {
        project_id: "proj-1".to_string(),
        primary_entity_id: "svc-1".to_string(),
        primary_entity_type: "Service".to_string(),
        entity_keys: Vec::new(),
        scalar_entity_keys: Default::default(),
        resource_stamps: BTreeMap::new(),
        retention_days: 30,
        now,
    };

    // 1. A5-T4-10: OTLP/JSON stale Summary datapoint with NaN values & duplicate quantiles.
    let summary_json = json!({
        "resourceMetrics": [{
            "scopeMetrics": [{
                "metrics": [{
                    "name": "rpc.duration",
                    "summary": {
                        "dataPoints": [
                            {
                                "timeUnixNano": "0",
                                "count": "0",
                                "sum": "NaN",
                                "flags": 1,
                                "quantileValues": [
                                    { "quantile": 0.5, "value": "NaN" },
                                    { "quantile": 0.99, "value": "NaN" },
                                    { "quantile": 0.99, "value": "NaN" }
                                ]
                            },
                            {
                                "timeUnixNano": "1700000000000000000",
                                "count": "10",
                                "sum": 5.5,
                                "flags": 0,
                                "quantileValues": [
                                    { "quantile": 0.5, "value": 0.2 },
                                    { "quantile": 0.99, "value": "NaN" }
                                ]
                            }
                        ]
                    }
                }]
            }]
        }]
    });
    let req = decode_metrics_json(&serde_json::to_vec(&summary_json)?)?;
    let metric = &req.resource_metrics[0].scope_metrics[0].metrics[0];
    let rows = metric_to_rows(metric, None, None, &ctx);
    assert_eq!(rows.len(), 2);
    // Stale marker: preserves deduplicated finite quantiles, empty summary_values, timeUnixNano fallback!
    assert_eq!(rows[0].summary_quantiles, vec![0.5, 0.99]);
    assert!(rows[0].summary_values.is_empty());
    assert!(rows[0].value.is_none());
    assert!(rows[0].count.is_none());
    assert_eq!(rows[0].time_unix_nano, expected_now_nano);
    // Live datapoint: drops NaN quantile entry, keeps finite 0.5 and explicit timestamp.
    assert_eq!(rows[1].summary_quantiles, vec![0.5]);
    assert_eq!(rows[1].summary_values, vec![0.2]);
    assert_eq!(rows[1].time_unix_nano, 1_700_000_000_000_000_000);

    // 2. A5-T4-15: Zero timeUnixNano falls back to ctx.now across Gauge, Sum, Histogram, ExpHistogram.
    let all_zero_json = json!({
        "resourceMetrics": [{
            "scopeMetrics": [{
                "metrics": [
                    { "name": "m.gauge", "gauge": { "dataPoints": [{ "timeUnixNano": "0", "asDouble": 1.0 }] } },
                    { "name": "m.sum", "sum": { "dataPoints": [{ "timeUnixNano": "0", "asInt": "2" }], "isMonotonic": true } },
                    { "name": "m.hist", "histogram": { "dataPoints": [{ "timeUnixNano": "0", "count": "1", "sum": 3.0 }] } },
                    { "name": "m.exphist", "exponentialHistogram": { "dataPoints": [{ "timeUnixNano": "0", "count": "1", "sum": 4.0 }] } }
                ]
            }]
        }]
    });
    let req2 = decode_metrics_json(&serde_json::to_vec(&all_zero_json)?)?;
    for m in &req2.resource_metrics[0].scope_metrics[0].metrics {
        let m_rows = metric_to_rows(m, None, None, &ctx);
        assert_eq!(m_rows.len(), 1, "metric {}", m.name);
        assert_eq!(
            m_rows[0].time_unix_nano, expected_now_nano,
            "metric {} must fall back timeUnixNano to ctx.now",
            m.name
        );
    }
    // Sanity check unused import avoidance
    let empty_metric = OtlpMetric {
        name: "m.empty".to_string(),
        description: String::new(),
        unit: String::new(),
        data: OtlpMetricData::Empty,
    };
    assert!(metric_to_rows(&empty_metric, None, None, &ctx).is_empty());
    Ok(())
}
