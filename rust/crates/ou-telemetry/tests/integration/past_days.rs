//! Telemetry of past days: what was sent late, or the history of another tool sent at once.
//! ClickHouse keeps each day of a table in parts of their own, and takes no more rows from anyone
//! once a table has too many of them. So a project that sends records of many different days waits
//! between them, and nobody else does.

use crate::large_requests::{add_project, key_values, server_key_of, service_resolver};
use crate::logged::Logged;
use crate::otlp_http_grpc::{send_h2_grpc, TestHarness};
use crate::shared_texts::TOKEN;
use crate::wal_writer::start_mock_clickhouse;
use axum::body::Body;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use base64::Engine as _;
use chrono::{Duration, Utc};
use http::{header, Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig, IngestBuffer as _, WalConfig};
use ou_telemetry::auth::{
    AuthorizedIngest, BatchCount, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
};
use ou_telemetry::encode_google_rpc_status;
use ou_telemetry::otlp_codec::{
    encode_logs_protobuf, AnyValue, NumberDataPoint, NumberValue, OtlpLogRecord, OtlpLogsRequest,
    OtlpMetric, OtlpMetricData, OtlpMetricsRequest, OtlpResource, ResourceLogs, ResourceMetrics,
    ScopeLogs, ScopeMetrics, TABLE_CHANGE_EVENT_V1, TABLE_METRIC_V3,
};
use ou_telemetry::otlp_grpc::{encode_grpc_frame, spawn_otlp_grpc_server, GRPC_PATH_LOGS};
use ou_telemetry::otlp_http::build_otlp_http_router;
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use serde_json::{json, Value};
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;
use tower::ServiceExt as _;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error>;
type TestResult = Result<(), AnyError>;

/// A log of `text` of each of the `days`, which are so many days ago.
fn logs_of(text: &str, days: impl Iterator<Item = i64>) -> Result<Vec<u8>, AnyError> {
    let log = |days| {
        let time = (Utc::now() - Duration::days(days)).timestamp_nanos_opt();
        Ok(OtlpLogRecord {
            time_unix_nano: u64::try_from(time.ok_or("no such time")?)?,
            body: Some(AnyValue::String(text.to_string())),
            ..OtlpLogRecord::default()
        })
    };
    Ok(encode_logs_protobuf(&OtlpLogsRequest {
        resource_logs: vec![ResourceLogs {
            scope_logs: vec![ScopeLogs {
                log_records: days.map(log).collect::<Result<_, AnyError>>()?,
                ..ScopeLogs::default()
            }],
            ..ResourceLogs::default()
        }],
    }))
}

struct Answer {
    status: StatusCode,
    retry_after: Option<String>,
    body: String,
}

/// Sends a log of each of the `days` with the key `token`.
async fn send(
    harness: &TestHarness,
    token: &str,
    days: impl Iterator<Item = i64>,
) -> Result<Answer, AnyError> {
    send_logs(harness, token, logs_of("order 17 was placed", days)?).await
}

async fn send_logs(harness: &TestHarness, token: &str, logs: Vec<u8>) -> Result<Answer, AnyError> {
    let request = Request::builder()
        .method(Method::POST)
        .uri("/otlp/v1/logs")
        .header(TOKEN.0, token)
        .header("content-type", "application/x-protobuf")
        .body(Body::from(logs))?;
    let answer = build_otlp_http_router(Arc::clone(&harness.service))
        .oneshot(request)
        .await?;
    let retry_after = answer.headers().get(header::RETRY_AFTER);
    let retry_after = retry_after.and_then(|seconds| seconds.to_str().ok());
    Ok(Answer {
        status: answer.status(),
        retry_after: retry_after.map(str::to_string),
        body: String::from_utf8_lossy(&answer.into_body().collect().await?.to_bytes()).into_owned(),
    })
}

/// How many rows the log holds.
async fn stored(harness: &TestHarness) -> Result<usize, AnyError> {
    let records = harness.wal.wal().read_pending().await?;
    let lines = records.iter().flat_map(|record| &record.payload);
    Ok(lines.filter(|byte| **byte == b'\n').count())
}

/// All the days long past that telemetry is stored under.
const PAST_DAYS: Range<i64> = 8..400;

#[tokio::test]
async fn a_project_that_sends_many_past_days_at_once_waits_and_nobody_else_does() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut log = WalConfig::new(dir.path().join("wal"));
    // Each of the large requests has a segment for itself, so its days count again.
    log.max_segment_bytes = 32 * 1024;
    let log = WalBatchWriter::open(WalBatcherConfig::new(log))?;
    let harness = TestHarness::with_wal(dir, Arc::new(log));
    harness._keys.insert_policy(
        "bank-token",
        TelemetryIngestionKeyPolicy {
            project_id: "bank".into(),
            ingestion_key_id: "key-bank".into(),
            key_type: TelemetryIngestionKeyType::Server,
            is_enabled: true,
            expires_at: None,
            allowed_origins: vec![],
            pinned_service_name: None,
            requests_per_minute_limit: None,
        },
    );
    // Ten days a second, and those of three minutes at once.
    for request in 0..5 {
        let answer = send(&harness, "srv-token", PAST_DAYS).await?;
        assert_eq!(answer.status, StatusCode::OK, "{request}: {}", answer.body);
    }
    assert_eq!(stored(&harness).await?, 5 * 392);

    let refused = send(&harness, "srv-token", 10..13).await?;
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS);
    let says_when = |message: &str, seconds: u64| {
        assert!((1..=16).contains(&seconds), "{message}");
        let when = format!("Send this request again in {seconds} seconds.");
        assert!(message.contains(&when), "{message}");
        assert!(message.contains("in the order of its time"), "{message}");
        assert!(message.contains("max_elapsed_time: 0"), "{message}");
    };
    let seconds = refused.retry_after.ok_or("it does not say when")?;
    says_when(&refused.body, seconds.parse()?);

    let server =
        spawn_otlp_grpc_server("127.0.0.1:0".parse()?, Arc::clone(&harness.service)).await?;
    let frame = encode_grpc_frame(&logs_of("a", 10..13)?, false);
    let (_, headers, trailers, _) =
        send_h2_grpc(server.local_addr, GRPC_PATH_LOGS, &[TOKEN], frame).await?;
    let says = |name: &str| {
        let value = trailers.get(name).or_else(|| headers.get(name));
        value
            .and_then(|value| value.to_str().ok())
            .ok_or("not said")
    };
    assert_eq!(says("grpc-status")?, "8");
    // A collector repeats it only when it is told when to.
    let message = says("grpc-message")?;
    let seconds = (1..=16).find(|seconds| {
        let status = encode_google_rpc_status(8, message, Some(*seconds));
        says("grpc-status-details-bin") == Ok(&STANDARD_NO_PAD.encode(status))
    });
    says_when(message, seconds.ok_or("it does not say when")?);
    server.shutdown().await;
    assert_eq!(stored(&harness).await?, 5 * 392);

    // What the project sends of now, what its public keys send late, and what others do.
    for (token, from) in [("srv-token", 0), ("mobile-token", 10), ("bank-token", 10)] {
        let answer = send(&harness, token, from..from + 2).await?;
        assert_eq!(answer.status, StatusCode::OK, "{token}: {}", answer.body);
    }
    assert_eq!(stored(&harness).await?, 5 * 392 + 6);
    Ok(())
}

/// What a cloud's notifications say happened is stored as changes of the days that they say,
/// whatever day their logs are of. These days count as the others do.
#[tokio::test]
async fn changes_of_many_past_days_that_logs_of_now_tell_of_count_too() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let mut log = WalConfig::new(dir.path().join("wal"));
    log.max_segment_bytes = 32 * 1024;
    let log = WalBatchWriter::open(WalBatcherConfig::new(log))?;
    let mut harness = TestHarness::with_wal(dir, Arc::new(log));
    let project_id = add_project(&pool).await?;
    harness
        ._keys
        .insert_policy("cloud-token", server_key_of(&project_id));
    Arc::get_mut(&mut harness.service)
        .ok_or("the service is shared")?
        .service_resolver = service_resolver(&pool);

    let now = Utc::now();
    let read_now = u64::try_from(now.timestamp_nanos_opt().ok_or("no such time")?)?;
    let log_of = |days: i64| {
        let happened = (now - Duration::days(days)).format("%Y-%m-%d %H:%M:%S%.6f");
        let notification = json!({
            "message_id": Uuid::new_v4(),
            "publisher_id": "nova-compute:compute-01",
            "event_type": "instance.create.end",
            "priority": "INFO",
            "timestamp": happened.to_string(),
            "payload": { "nova_object.data": { "uuid": Uuid::new_v4(), "state": "active" } },
        });
        OtlpLogRecord {
            time_unix_nano: read_now,
            body: Some(AnyValue::String(notification.to_string())),
            ..OtlpLogRecord::default()
        }
    };
    let notifications = encode_logs_protobuf(&OtlpLogsRequest {
        resource_logs: vec![ResourceLogs {
            resource: Some(OtlpResource {
                attributes: key_values(&[("openstack.cloud.name", "lab")]),
                ..OtlpResource::default()
            }),
            scope_logs: vec![ScopeLogs {
                log_records: (8..360).map(log_of).collect(),
                ..ScopeLogs::default()
            }],
            ..ResourceLogs::default()
        }],
    });
    let mut taken = 0;
    let refused = loop {
        let answer = send_logs(&harness, "cloud-token", notifications.clone()).await?;
        if answer.status != StatusCode::OK || taken == 20 {
            break answer;
        }
        taken += 1;
    };
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS, "{taken}");
    assert_ne!(taken, 0);
    let records = harness.wal.wal().read_pending().await?;
    let changes = records
        .iter()
        .filter(|record| record.table == TABLE_CHANGE_EVENT_V1)
        .flat_map(|record| &record.payload)
        .filter(|byte| **byte == b'\n');
    assert_eq!(changes.count(), taken * 352);
    Ok(())
}

/// A metric has no place to say which time it was sent with, and monitors would take one of an older
/// history for a value of now. So it is left out, which the log says, and those beside it are
/// stored.
#[tokio::test]
async fn metric_points_of_an_older_history_are_left_out() -> TestResult {
    let harness = TestHarness::new()?;
    let now = Utc::now();
    let gauge = |name: &str, days: &[i64]| -> Result<OtlpMetric, AnyError> {
        let point = |days: &i64| {
            let time = (now - Duration::days(*days)).timestamp_nanos_opt();
            Ok(NumberDataPoint {
                attributes: key_values(&[("taken", &format!("{days} days ago"))]),
                time_unix_nano: u64::try_from(time.ok_or("no such time")?)?,
                value: Some(NumberValue::Double(*days as f64)),
                ..NumberDataPoint::default()
            })
        };
        let points = days.iter().map(point).collect::<Result<_, AnyError>>()?;
        Ok(OtlpMetric {
            name: name.to_string(),
            data: OtlpMetricData::Gauge(points),
            ..OtlpMetric::default()
        })
    };
    let request = OtlpMetricsRequest {
        resource_metrics: vec![ResourceMetrics {
            scope_metrics: vec![ScopeMetrics {
                metrics: vec![
                    gauge("orders", &[401, 0, 3_649, 399])?,
                    gauge("refunds", &[500])?,
                ],
                ..ScopeMetrics::default()
            }],
            ..ResourceMetrics::default()
        }],
    };
    let sender = AuthorizedIngest {
        policy: server_key_of("bank"),
        resolved_client_origin: None,
        counted: BatchCount::default(),
    };
    let (logged, _guard) = Logged::start();
    let ingested = harness
        .service
        .ingest_typed_metrics(&sender, &request, None)
        .await?;
    assert_eq!((ingested.accepted_rows, ingested.dropped_rows), (2, 3));
    let said = logged.with("metric points that are not of the last 400 days");
    assert_eq!(said.len(), 1, "{:?}", logged.lines());
    assert!(said[0].contains("left_out=3"), "{}", said[0]);

    let mut stored = Vec::new();
    for record in harness.wal.wal().read_pending().await? {
        if record.table != TABLE_METRIC_V3 {
            continue;
        }
        for line in record.payload.split(|byte| *byte == b'\n') {
            if !line.is_empty() {
                stored.push(serde_json::from_slice::<Value>(line)?);
            }
        }
    }
    let expected = [0, 399].map(|days| {
        let day = (now - Duration::days(days)).format("%Y-%m-%d").to_string();
        json!(["orders", days as f64, format!("{days} days ago"), day])
    });
    let stored = stored.iter().map(|row| {
        let day = row["time"].as_str().and_then(|time| time.get(..10));
        json!([row["name"], row["value"], row["attributes"]["taken"], day])
    });
    assert_eq!(stored.collect::<Vec<_>>(), expected);
    Ok(())
}

/// A history in no order, as of metrics that were exported one by one: each request has records of
/// a whole year. The log writes the rows of a segment together, so a day makes one part for all
/// that come into it.
#[tokio::test]
async fn requests_of_a_whole_year_come_in_while_their_rows_are_written_together() -> TestResult {
    let harness = TestHarness::new()?;
    for request in 0..20 {
        let answer = send(&harness, "srv-token", 8..373).await?;
        assert_eq!(answer.status, StatusCode::OK, "{request}: {}", answer.body);
    }
    assert_eq!(stored(&harness).await?, 20 * 365);
    Ok(())
}

/// Nobody sends a history with a key that anyone can read: a request with one opens no more days
/// than a phone may have kept.
#[tokio::test]
async fn a_request_with_a_public_key_is_of_fewer_past_days() -> TestResult {
    let harness = TestHarness::new()?;
    for (token, days, expected) in [
        ("mobile-token", 180, StatusCode::OK),
        ("mobile-token", 181, StatusCode::PAYLOAD_TOO_LARGE),
        ("srv-token", 181, StatusCode::OK),
    ] {
        let answer = send(&harness, token, 10..10 + days).await?;
        assert_eq!(answer.status, expected, "{days} days of {token}");
        let is_told = answer.body.contains("fewer days");
        assert_eq!(is_told, expected != StatusCode::OK, "{}", answer.body);
    }
    assert_eq!(stored(&harness).await?, 361);
    Ok(())
}

/// A large request is stored in parts, each of which opens its days once more. One of too many is
/// refused before the first of them is stored, and the same logs are stored when each part has
/// those of a few days.
#[tokio::test]
async fn a_large_request_of_many_days_in_no_order_is_not_stored_by_half() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut config = WalBatcherConfig::new(WalConfig::new(dir.path().join("wal")));
    config.max_batch_bytes = 64 * 1024;
    let harness = TestHarness::with_wal(dir, Arc::new(WalBatchWriter::open(config)?));
    let in_no_order = (0..4_500).map(|log| 10 + log % 100);
    let answer = send(&harness, "srv-token", in_no_order).await?;
    assert_eq!(answer.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(answer.body.contains("fewer days"), "{}", answer.body);
    assert_eq!(stored(&harness).await?, 0);
    let in_order = (0..4_500).map(|log| 10 + log / 45);
    let answer = send(&harness, "srv-token", in_order).await?;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    assert_eq!(stored(&harness).await?, 4_500);
    Ok(())
}

/// Which days the other parts of a large request are of is known only after its first is stored.
/// So while its project has to wait, a large request waits whatever its first part is of.
#[tokio::test]
async fn a_large_request_waits_though_its_first_part_is_of_now() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut config = WalBatcherConfig::new(WalConfig::new(dir.path().join("wal")));
    config.max_batch_bytes = 64 * 1024;
    let harness = TestHarness::with_wal(dir, Arc::new(WalBatchWriter::open(config)?));
    for days in [10..60, 60..110, 110..160, 160..210] {
        let answer = send(&harness, "mobile-token", days).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    }
    let late =
        |logs: i64| (0..logs).map(move |log| if log < logs - 10 { 0 } else { 10 + log % 10 });
    let answer = send(&harness, "mobile-token", late(2_000)).await?;
    assert_eq!(answer.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(stored(&harness).await?, 200);

    // One whose size did not tell that it has other parts, as its characters are written as six,
    // is refused with the first that is of past days.
    let longer = logs_of(&"\u{1}".repeat(1_000), late(25))?;
    let answer = send_logs(&harness, "mobile-token", longer).await?;
    assert_eq!(answer.status, StatusCode::TOO_MANY_REQUESTS);
    assert!((201..230).contains(&stored(&harness).await?));

    let answer = send(&harness, "mobile-token", 0..3).await?;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    Ok(())
}

/// Each write makes a part of each day it has rows of. So a history that comes in many small
/// requests is written once a second, not once for each of them, and its first rows wait for what
/// comes with them too.
#[tokio::test]
async fn late_records_are_written_once_a_second() -> TestResult {
    let (url, inserts, _clickhouse) = start_mock_clickhouse().await?;
    let dir = tempfile::tempdir()?;
    let mut log = WalBatcherConfig::new(WalConfig::new(dir.path().join("wal")));
    // Without the writes of the log's own beat.
    log.flush_interval = std::time::Duration::from_secs(600);
    let harness = TestHarness::with_wal(dir, Arc::new(WalBatchWriter::open(log)?));
    let client = ClickHouseClient::new(ClickHouseConfig::new(url))?;
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let flusher = harness.wal.spawn_background_flusher(client, stopped);
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let begun = Instant::now();
    for _ in 0..30 {
        let answer = send(&harness, "srv-token", 10..11).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let writes = inserts.lock().len();
    let seconds = usize::try_from(begun.elapsed().as_secs())?;
    assert!(writes <= seconds, "{writes} writes in {seconds} seconds");
    stop.send(true)?;
    flusher.await?;
    let rows = |(_, lines): &(String, String)| lines.lines().count();
    assert_eq!(inserts.lock().iter().map(rows).sum::<usize>(), 30);
    Ok(())
}
