//! A request whose rows come to more than the write-ahead log holds in memory, as a scrape of a
//! large storage array sends it: it is stored, in parts, however often it is sent alone. It used to
//! be refused with a 503, which its sender takes for "later", until it gave up.

use crate::otlp_http_grpc::{send_h2_grpc, TestHarness};
use crate::shared_texts::{requests, TOKEN};
use axum::body::Body;
use http::{Method, Request, StatusCode};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::wal_synced_with;
use ou_db_ch::{IngestBuffer as _, WalConfig, WalRecord};
use ou_telemetry::auth::{TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType};
use ou_telemetry::otlp_codec::{
    encode_logs_protobuf, AnyValue, KeyValue, OtlpLogRecord, OtlpLogsRequest, ResourceLogs,
    ScopeLogs, TABLE_EXCEPTION_V3, TABLE_LOG_V3,
};
use ou_telemetry::otlp_grpc::{encode_grpc_frame, spawn_otlp_grpc_server};
use ou_telemetry::otlp_http::build_otlp_http_router;
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use serde_json::Value;
use sqlx::PgPool;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;
use tower::ServiceExt as _;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error>;
type TestResult = Result<(), AnyError>;

const PART: usize = 64 * 1024;

/// A log that takes parts of 64 KB, holds two of them in memory and `on_disk` bytes on the disk.
fn small_log(dir: &Path, on_disk: u64) -> WalBatcherConfig {
    let mut wal = WalConfig::new(dir.join("wal"));
    wal.max_total_bytes = on_disk;
    let mut config = WalBatcherConfig::new(wal);
    config.max_batch_bytes = PART;
    config.max_in_memory_bytes = 2 * PART;
    config
}

fn harness(on_disk: u64) -> Result<TestHarness, AnyError> {
    let dir = tempfile::tempdir()?;
    let log = WalBatchWriter::open(small_log(dir.path(), on_disk))?;
    Ok(TestHarness::with_wal(dir, Arc::new(log)))
}

async fn send(
    harness: &TestHarness,
    signal: &str,
    token: &str,
    body: Vec<u8>,
) -> Result<StatusCode, AnyError> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/otlp/v1/{signal}"))
        .header(TOKEN.0, token)
        .header("content-type", "application/x-protobuf")
        .body(Body::from(body))?;
    let answer = build_otlp_http_router(Arc::clone(&harness.service))
        .oneshot(request)
        .await?;
    Ok(answer.status())
}

/// A project of its own in `pool`.
pub(crate) async fn add_project(pool: &PgPool) -> Result<String, AnyError> {
    let project_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1::uuid, 'Shop', $1, 1)"#,
    )
    .bind(&project_id)
    .execute(pool)
    .await?;
    Ok(project_id)
}

pub(crate) fn server_key_of(project_id: &str) -> TelemetryIngestionKeyPolicy {
    TelemetryIngestionKeyPolicy {
        project_id: project_id.to_string(),
        ingestion_key_id: Uuid::new_v4().to_string(),
        key_type: TelemetryIngestionKeyType::Server,
        is_enabled: true,
        expires_at: None,
        allowed_origins: vec![],
        pinned_service_name: None,
        requests_per_minute_limit: None,
    }
}

pub(crate) fn service_resolver(pool: &PgPool) -> Arc<TelemetryServiceResolver> {
    Arc::new(TelemetryServiceResolver::new(
        Arc::new(PgTelemetryServiceStore::new(pool.clone())),
        Arc::new(LocalCacheBackend::new(100)),
    ))
}

pub(crate) fn key_values(attributes: &[(&str, &str)]) -> Vec<KeyValue> {
    let key_value = |(key, value): &(&str, &str)| KeyValue {
        key: key.to_string(),
        value: AnyValue::String(value.to_string()),
    };
    attributes.iter().map(key_value).collect()
}

/// A request of these logs, as it is sent.
fn logs_request(log_records: Vec<OtlpLogRecord>) -> Vec<u8> {
    let scope_logs = ScopeLogs {
        log_records,
        ..ScopeLogs::default()
    };
    let resource_logs = ResourceLogs {
        scope_logs: vec![scope_logs],
        ..ResourceLogs::default()
    };
    encode_logs_protobuf(&OtlpLogsRequest {
        resource_logs: vec![resource_logs],
    })
}

/// How many rows of each table the log holds, and what its largest write comes to.
async fn stored(harness: &TestHarness) -> Result<(BTreeMap<String, usize>, usize), AnyError> {
    let mut rows = BTreeMap::new();
    let mut largest = 0;
    for record in harness.wal.wal().read_pending().await? {
        largest = largest.max(record.payload.len());
        let lines = record.payload.iter().filter(|byte| **byte == b'\n').count();
        *rows.entry(record.table).or_default() += lines;
    }
    Ok((rows, largest))
}

#[tokio::test]
async fn a_request_of_more_rows_than_wait_in_memory_is_stored_in_parts() -> TestResult {
    let text = "x".repeat(1024);
    let tables: [&[(&str, usize)]; 7] = [
        &[("LogItemV3", 300)],
        // One row of 300 fields, which is more than a part by itself.
        &[("LogItemV3", 1)],
        &[("SpanItemV3", 300)],
        &[("ExceptionItemV3", 300), ("SpanItemV3", 1)],
        &[("MetricItemV3", 300)],
        &[("MetricItemV3", 300)],
        &[
            ("ProfileItemV3", 1),
            ("ProfileSampleItemV3", 300),
            ("ProfileStackV1", 1),
        ],
    ];
    for ((signal, _, body), expected) in requests(&text, 300).into_iter().zip(tables) {
        let harness = harness(512 * 1024 * 1024)?;
        let status = send(&harness, signal, TOKEN.1, body).await?;
        assert_eq!(status, StatusCode::OK, "{signal}: {expected:?}");
        let (rows, largest) = stored(&harness).await?;
        let expected: BTreeMap<String, usize> = expected
            .iter()
            .map(|(table, rows)| ((*table).to_string(), *rows))
            .collect();
        assert_eq!(rows, expected, "{signal}");
        // The rows of a profile are made at once.
        if !expected.contains_key("ProfileItemV3") && expected.values().sum::<usize>() >= 300 {
            assert!(largest < 2 * PART, "{signal}: {largest} bytes in one write");
        }
    }
    Ok(())
}

/// A small request may come to many megabytes of rows, as each has a copy of the attributes of its
/// resource. So the rows of all requests are held to a limit together: one that would pass it
/// waits, and none is refused.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn requests_that_arrive_at_once_take_turns_in_memory() -> TestResult {
    const MB: usize = 1024 * 1024;
    let dir = tempfile::tempdir()?;
    let mut config = small_log(dir.path(), 512 * MB as u64);
    config.max_batch_bytes = 2 * MB;
    config.max_in_memory_bytes = 4 * MB;
    let harness = TestHarness::with_wal(dir, Arc::new(WalBatchWriter::open(config)?));
    // Each comes to some 2 MB.
    let [(signal, _, body), ..] = requests(&"x".repeat(64 * 1024), 30);
    assert!(body.len() < 128 * 1024);
    ou_testkit::forget_most_memory()?;
    let before = ou_testkit::most_memory_kb()?;
    let sent = (0..30).map(|_| send(&harness, signal, TOKEN.1, body.clone()));
    let answered = futures::future::try_join_all(sent).await?;
    let more = ou_testkit::most_memory_kb()? - before;
    // By turns it is some 30 MB, a little more or less each time, as the allocator keeps what it
    // has for later. All thirty at once take 77.
    assert!(more < 45 * 1024, "{more} kB");
    assert_eq!(answered, vec![StatusCode::OK; 30]);
    let (rows, _) = stored(&harness).await?;
    assert_eq!(rows, BTreeMap::from([("LogItemV3".to_string(), 30 * 30)]));
    Ok(())
}

/// A project whose requests take long holds no more than its share of the room. There is room for
/// a large batch of another project beside it, so nobody waits behind that batch.
#[tokio::test]
async fn a_large_batch_fits_in_beside_a_project_that_holds_its_share() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let mut config = small_log(dir.path(), 512 * 1024 * 1024);
    config.max_in_memory_bytes = 4 * PART;
    let mut harness = TestHarness::with_wal(dir, Arc::new(WalBatchWriter::open(config)?));
    for token in ["bank", "mart", "shop"] {
        let project_id = add_project(&pool).await?;
        harness
            ._keys
            .insert_policy(token, server_key_of(&project_id));
    }
    Arc::get_mut(&mut harness.service)
        .ok_or("the service is shared")?
        .service_resolver = service_resolver(&pool);
    let logs = |texts: Vec<String>, attributes: &[(&str, &str)]| {
        let log = |text: String| OtlpLogRecord {
            severity_number: 17,
            body: Some(AnyValue::String(text)),
            attributes: key_values(attributes),
            ..OtlpLogRecord::default()
        };
        logs_request(texts.into_iter().map(log).collect())
    };
    let exception = [("exception.type", "Odd"), ("exception.message", "It broke")];

    // The rows of an exception wait for the issues, which nobody else can read now.
    let mut issues = pool.begin().await?;
    sqlx::query(r#"LOCK TABLE "TelemetryException""#)
        .execute(&mut *issues)
        .await?;
    // It takes as much room as a project may have.
    let of_bank = logs(vec!["x".repeat(2 * PART)], &exception);
    let of_mart = logs(vec!["x".repeat(1024); 300], &[]);
    let of_shop = logs(vec!["hello".to_string()], &[]);
    let others = async {
        let waiting = r#"SELECT count(*) FROM pg_locks WHERE NOT granted
            AND relation = '"TelemetryException"'::regclass
            AND database = (SELECT oid FROM pg_database WHERE datname = current_database())"#;
        while sqlx::query_scalar::<_, i64>(waiting)
            .fetch_one(&pool)
            .await?
            == 0
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let of_mart = send(&harness, "logs", "mart", of_mart);
        let of_shop = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            send(&harness, "logs", "shop", of_shop).await
        };
        let answers = futures::future::try_join(of_mart, of_shop);
        // One that waits for room is refused after thirty seconds.
        let answers = tokio::time::timeout(Duration::from_secs(25), answers).await;
        issues.rollback().await?;
        answers?
    };
    let of_bank = send(&harness, "logs", "bank", of_bank);
    let (of_bank, others) = futures::future::join(of_bank, others).await;
    assert_eq!(others?, (StatusCode::OK, StatusCode::OK));
    assert_eq!(of_bank?, StatusCode::OK);
    Ok(())
}

/// The frames of a call stack are stored with the first profile that has it, and not again with
/// each that follows.
#[tokio::test]
async fn a_call_stack_that_is_stored_is_not_stored_with_every_profile() -> TestResult {
    let [.., (signal, _, profile)] = requests("handle_request", 3);
    let harness = harness(512 * 1024 * 1024)?;
    for _ in 0..2 {
        let status = send(&harness, signal, TOKEN.1, profile.clone()).await?;
        assert_eq!(status, StatusCode::OK);
    }
    let (rows, _) = stored(&harness).await?;
    let expected = [
        ("ProfileItemV3", 2),
        ("ProfileSampleItemV3", 6),
        ("ProfileStackV1", 1),
    ];
    let expected: BTreeMap<String, usize> = expected
        .map(|(table, rows)| (table.to_string(), rows))
        .into();
    assert_eq!(rows, expected);
    Ok(())
}

/// What a sender is told to send again must not be stored in part: the log on the disk has room
/// for all of it, or takes nothing of it.
#[tokio::test]
async fn a_large_request_waits_until_the_log_has_room_for_all_of_it() -> TestResult {
    let [logs, ..] = requests(&"x".repeat(1024), 300);
    let (signal, _, body) = logs;
    let harness = harness(2 * 1024 * 1024)?;
    // Bytes the log cannot compress: they take as many on the disk.
    let bytes = std::iter::repeat_with(Uuid::new_v4).flat_map(Uuid::into_bytes);
    let mut line: Vec<u8> = bytes
        .filter(|byte| *byte != b'\n')
        .take(1_600_000)
        .collect();
    line.push(b'\n');
    harness
        .wal
        .wal()
        .append_batch(&[WalRecord {
            table: TABLE_LOG_V3.to_string(),
            payload: line,
        }])
        .await?;

    let status = send(&harness, signal, TOKEN.1, body.clone()).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let (rows, _) = stored(&harness).await?;
    assert_eq!(rows, BTreeMap::from([(TABLE_LOG_V3.to_string(), 1)]));

    for segment in harness.wal.wal().sealed_segments().await? {
        assert!(harness.wal.wal().compact_sealed_segment(segment).await?);
    }
    let status = send(&harness, signal, TOKEN.1, body).await?;
    assert_eq!(status, StatusCode::OK);
    let (rows, _) = stored(&harness).await?;
    assert_eq!(rows, BTreeMap::from([(TABLE_LOG_V3.to_string(), 300)]));
    Ok(())
}

/// A collector gives up on a request after some seconds, and sends it again. What it sent is stored
/// whole all the same, not up to where it gave up.
#[tokio::test]
async fn a_large_request_whose_sender_hangs_up_is_stored_whole() -> TestResult {
    let dir = tempfile::tempdir()?;
    let config = small_log(dir.path(), 512 * 1024 * 1024);
    let begun = Arc::new(Notify::new());
    let written = Arc::clone(&begun);
    let slow = wal_synced_with(config.wal.clone(), move |_| {
        written.notify_one();
        std::thread::sleep(Duration::from_millis(50));
        Ok(())
    })?;
    let harness = TestHarness::with_wal(dir, Arc::new(WalBatchWriter::with_wal(config, slow)));
    let server =
        spawn_otlp_grpc_server("127.0.0.1:0".parse()?, Arc::clone(&harness.service)).await?;
    let [logs, ..] = requests(&"x".repeat(1024), 300);
    let (_, path, body) = logs;
    let frame = encode_grpc_frame(&body, false);
    tokio::select! {
        answer = send_h2_grpc(server.local_addr, path, &[TOKEN], frame) => {
            return Err(format!("answered {} before it hung up", answer?.0).into());
        }
        () = begun.notified() => {}
    }

    let whole = BTreeMap::from([(TABLE_LOG_V3.to_string(), 300)]);
    let all_stored = async {
        while stored(&harness).await?.0 != whole {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok::<_, AnyError>(())
    };
    tokio::time::timeout(Duration::from_secs(20), all_stored).await??;
    server.shutdown().await;
    Ok(())
}

/// The exceptions of a request that is stored in parts belong to the issues that those of its
/// first part made, and each is counted once.
#[tokio::test]
async fn the_exceptions_of_every_part_are_counted_on_their_issue() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = add_project(&pool).await?;
    let mut harness = harness(512 * 1024 * 1024)?;
    harness
        ._keys
        .insert_policy("shop-token", server_key_of(&project_id));
    Arc::get_mut(&mut harness.service)
        .ok_or("the service is shared")?
        .service_resolver = service_resolver(&pool);

    let logs = (0..200).map(|number| {
        let kind = if number % 2 == 0 { "Even" } else { "Odd" };
        let attributes = [
            ("exception.type", kind),
            ("exception.message", "It broke"),
            (
                "exception.stacktrace",
                "Error: It broke\n    at handler (app.js:10:5)",
            ),
        ];
        OtlpLogRecord {
            severity_number: 17,
            attributes: key_values(&attributes),
            ..OtlpLogRecord::default()
        }
    });
    let status = send(&harness, "logs", "shop-token", logs_request(logs.collect())).await?;
    assert_eq!(status, StatusCode::OK);

    let mut writes = 0;
    let mut fingerprints = HashSet::new();
    for record in harness.wal.wal().read_pending().await? {
        if record.table != TABLE_EXCEPTION_V3 {
            continue;
        }
        writes += 1;
        for row in serde_json::Deserializer::from_slice(&record.payload).into_iter::<Value>() {
            fingerprints.insert(row?["fingerprint"].to_string());
        }
    }
    assert!(writes > 1, "the request was stored in one part");
    assert_eq!(fingerprints.len(), 2);
    let issues: Vec<(String, i32)> = sqlx::query_as(
        r#"SELECT "exceptionType", "occuranceCount" FROM "TelemetryException"
           WHERE "projectId" = $1::uuid ORDER BY "exceptionType""#,
    )
    .bind(&project_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        issues,
        [("Even".to_string(), 100), ("Odd".to_string(), 100)]
    );
    Ok(())
}
