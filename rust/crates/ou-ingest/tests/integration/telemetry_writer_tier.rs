//! The telemetry writer tier end to end (#14694): a process with `TELEMETRY_WRITER_URL` set drains
//! its write-ahead log through the real writer endpoint, on a real listener, and the writer
//! inserts the rows.

use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::{TimeDelta, Utc};
use ou_config::EnvSource;
use ou_db_ch::{
    ClickHouseClient, ClickHouseConfig, ClickHouseError, IngestBuffer, LocalDiskWal,
    TelemetryWriterClient, TelemetryWriterSettings, WalConfig, WalRecord,
};
use ou_ingest::auth::TelemetryState;
use ou_ingest::secondary;
use ou_wire::ndjson_rows;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const CLUSTER_KEY: &str = "the-cluster-key-of-this-install";

/// The writer's ClickHouse: keeps what it is told to insert, refuses a batch that holds a row it
/// cannot read, does not get through one of more than 50 rows of a history, and says how many
/// inserts ran at once.
#[derive(Default)]
struct FakeClickHouse {
    inserted: Mutex<Vec<WalRecord>>,
    of_histories: Mutex<Vec<WalRecord>>,
    running: AtomicUsize,
    most_at_once: AtomicUsize,
}

#[async_trait::async_trait]
impl IngestBuffer for FakeClickHouse {
    async fn append(&self, record: &WalRecord) -> Result<(), ClickHouseError> {
        let running = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.most_at_once.fetch_max(running, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(20)).await;
        self.running.fetch_sub(1, Ordering::SeqCst);
        if record.payload.windows(3).any(|word| word == b"bad") {
            return Err(ClickHouseError::Http(
                "insert HTTP 400 Bad Request: Code: 27. DB::Exception: Cannot parse input. (CANNOT_PARSE_INPUT_ASSERTION_FAILED)".to_string(),
            ));
        }
        self.inserted.lock().push(record.clone());
        Ok(())
    }

    async fn append_history(&self, record: &WalRecord) -> Result<(), ClickHouseError> {
        if ndjson_rows(&record.payload).count() > 50 {
            return Err(ClickHouseError::Timeout("no answer".to_string()));
        }
        self.of_histories.lock().push(record.clone());
        Ok(())
    }

    async fn read_pending(&self) -> Result<Vec<WalRecord>, ClickHouseError> {
        Ok(Vec::new())
    }

    fn buffered_bytes(&self) -> u64 {
        0
    }
}

/// A writer: its routes, its state and its ClickHouse.
fn writer() -> (Router, TelemetryState, Arc<FakeClickHouse>) {
    let (mut state, keys, _, _, _) = TelemetryState::in_memory();
    keys.set_cluster_key(CLUSTER_KEY);
    let clickhouse = Arc::new(FakeClickHouse::default());
    state.ingest_buffer = clickhouse.clone();
    (secondary::router(state.clone()), state, clickhouse)
}

/// `app` on a listener of its own: its address.
async fn serve(app: Router) -> TestResult<String> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(std::future::IntoFuture::into_future(axum::serve(
        listener, app,
    )));
    Ok(url)
}

/// A process that posts to the writer at `url`, presenting `cluster_key`.
fn forwarding(url: &str, cluster_key: &str) -> TestResult<ClickHouseClient> {
    let env = EnvSource::from_pairs([("TELEMETRY_WRITER_URL", url)]);
    let settings = TelemetryWriterSettings::from_env(&env, &mut Vec::new()).ok_or("no writer")?;
    let writer = TelemetryWriterClient::new(settings, cluster_key)?;
    let client = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    Ok(client.delivering_through(writer))
}

fn record(table: &str, rows: &str) -> WalRecord {
    WalRecord {
        table: table.to_string(),
        payload: rows.as_bytes().to_vec(),
    }
}

#[tokio::test]
async fn rows_drained_by_one_process_are_inserted_by_the_writer() -> TestResult {
    let (app, _state, clickhouse) = writer();
    let url = serve(app).await?;
    let directory = tempfile::tempdir()?;
    let log = LocalDiskWal::open(WalConfig::new(directory.path()))?;
    log.append_sync(&record("LogItemV3", "{\"a\":1}\n{\"a\":2}\n"))?;

    // With another install's key nothing is inserted, and nothing is lost.
    let stranger = forwarding(&url, "another-installs-key")?;
    let refused = stranger.flush_wal_detailed(&log).await;
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(
        (log.read_all_sync()?.len(), log.dead_letter_count()),
        (1, 0)
    );

    let report = forwarding(&url, CLUSTER_KEY)?
        .flush_wal_detailed(&log)
        .await?;
    assert_eq!(report.flushed_records, 1);
    assert_eq!(log.read_all_sync()?.len(), 0);
    let inserted = clickhouse.inserted.lock().clone();
    assert_eq!(inserted, [record("LogItemV3", "{\"a\":1}\n{\"a\":2}\n")]);
    Ok(())
}

/// The process that posts a history says so, and the writer says when ClickHouse did not get
/// through it, so that it posts fewer days at once.
#[tokio::test]
async fn a_history_is_inserted_apart_and_in_smaller_pieces_when_it_takes_too_long() -> TestResult {
    let (app, _state, clickhouse) = writer();
    let url = serve(app).await?;
    let directory = tempfile::tempdir()?;
    let log = LocalDiskWal::open(WalConfig::new(directory.path()))?;
    let now = Utc::now();
    let logs = |days: Range<i64>| {
        let row = |day| {
            let time = (now - TimeDelta::days(day)).format("%Y-%m-%d %H:%M:%S");
            format!("{{\"time\":\"{time}\"}}\n")
        };
        record("LogItemV3", &days.map(row).collect::<String>())
    };
    log.append_sync(&logs(10..210))?;
    log.append_sync(&logs(0..1))?;

    let client = forwarding(&url, CLUSTER_KEY)?;
    let (mut holds, no_time) = (HashMap::new(), Duration::ZERO);
    let mut passes = 0;
    while !log.read_all_sync()?.is_empty() {
        passes += 1;
        assert!(passes < 10, "{holds:?}");
        client
            .flush_wal_with_holds(&log, &mut holds, no_time, no_time, &|_, _| {})
            .await?;
        // What is of now is inserted whatever becomes of the history.
        assert_eq!(*clickhouse.inserted.lock(), [logs(0..1)]);
    }
    let of_histories = clickhouse.of_histories.lock();
    let rows_of = |batch: &WalRecord| ndjson_rows(&batch.payload).count();
    let rows: Vec<usize> = of_histories.iter().map(rows_of).collect();
    assert_eq!(rows, [50; 4]);
    Ok(())
}

#[tokio::test]
async fn a_row_clickhouse_refuses_is_set_aside_by_the_process_that_posted_it() -> TestResult {
    let (app, _state, clickhouse) = writer();
    let url = serve(app).await?;
    let directory = tempfile::tempdir()?;
    let log = LocalDiskWal::open(WalConfig::new(directory.path()))?;
    log.append_sync(&record(
        "LogItemV3",
        "{\"a\":1}\n{\"a\":\"bad\"}\n{\"a\":3}\n",
    ))?;
    let report = forwarding(&url, CLUSTER_KEY)?
        .flush_wal_detailed(&log)
        .await?;
    assert_eq!(report.dead_lettered_records, 1);
    assert_eq!(
        (log.read_all_sync()?.len(), log.dead_letter_count()),
        (0, 1)
    );
    let inserted: String = clickhouse
        .inserted
        .lock()
        .iter()
        .map(|batch| String::from_utf8_lossy(&batch.payload).to_string())
        .collect();
    assert_eq!(inserted, "{\"a\":1}\n{\"a\":3}\n");
    Ok(())
}

#[tokio::test]
async fn a_writer_inserts_a_few_posts_at_once_and_counts_those_it_refuses() -> TestResult {
    let (app, state, clickhouse) = writer();
    let post = |n: usize| {
        let rows = format!("{{\"tableName\":\"LogItemV3\",\"rows\":[{{\"n\":{n}}}]}}");
        let request = Request::post("/telemetry-writer/insert")
            .header("clusterkey", CLUSTER_KEY)
            .body(Body::from(rows));
        let app = app.clone();
        async move { Ok::<_, axum::http::Error>(app.oneshot(request?).await) }
    };
    let mut posts = tokio::task::JoinSet::new();
    for n in 0..12 {
        posts.spawn(post(n));
    }
    while let Some(answer) = posts.join_next().await {
        assert_eq!(answer???.status(), StatusCode::OK);
    }
    assert_eq!(clickhouse.inserted.lock().len(), 12);
    let most = clickhouse.most_at_once.load(Ordering::SeqCst);
    assert!((1..=4).contains(&most), "{most} inserts at once");

    // Full, it refuses a post without reading it, and KEDA hears of it.
    state.shedding.set_writer_limits(0, 1);
    assert_eq!(post(12).await??.status(), StatusCode::TOO_MANY_REQUESTS);
    let asked = Request::get("/metrics/telemetry-writer-shed-rate").body(Body::empty())?;
    let answer = app.clone().oneshot(asked).await?;
    let sheds: serde_json::Value =
        serde_json::from_slice(&to_bytes(answer.into_body(), 1024).await?)?;
    assert_eq!(sheds["shedCount"], 1);
    Ok(())
}

#[tokio::test]
async fn writer_and_handoff_cover_ndjson_unknown_table_and_oversized_refusals() -> TestResult {
    let (app, _state, clickhouse) = writer();

    // 1. Unknown analytics table -> 503 Service Unavailable (rolling upgrade safe)
    let req_unknown = Request::post("/telemetry-writer/insert")
        .header("clusterkey", CLUSTER_KEY)
        .body(Body::from(
            r#"{"tableName":"FutureTableV99","rows":[{"a":1}]}"#,
        ))?;
    assert_eq!(
        app.clone().oneshot(req_unknown).await?.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );

    // 2. NDJSON insert with metadata header line -> 200 OK; bad rowCount & non-object row -> 400
    let req_ndjson = Request::post("/telemetry-writer/insert")
        .header("clusterkey", CLUSTER_KEY)
        .header("content-type", "application/x-ndjson")
        .body(Body::from(
            "{\"tableName\":\"LogItemV3\",\"rowCount\":2}\n{\"k\":1}\n{\"k\":2}\n",
        ))?;
    let resp_ndjson = app.clone().oneshot(req_ndjson).await?;
    assert_eq!(resp_ndjson.status(), StatusCode::OK);
    let body_ndjson: serde_json::Value =
        serde_json::from_slice(&to_bytes(resp_ndjson.into_body(), 1024).await?)?;
    assert_eq!(body_ndjson["insertedRows"], 2);
    assert_eq!(clickhouse.inserted.lock().len(), 1);

    let req_ndjson_bad_cnt = Request::post("/telemetry-writer/insert")
        .header("clusterkey", CLUSTER_KEY)
        .header("content-type", "application/x-ndjson")
        .body(Body::from(
            "{\"tableName\":\"LogItemV3\",\"rowCount\":5}\n{\"k\":1}\n",
        ))?;
    assert_eq!(
        app.clone().oneshot(req_ndjson_bad_cnt).await?.status(),
        StatusCode::BAD_REQUEST
    );
    let req_ndjson_bad_row = Request::post("/telemetry-writer/insert")
        .header("clusterkey", CLUSTER_KEY)
        .header("content-type", "application/x-ndjson")
        .body(Body::from("{\"tableName\":\"LogItemV3\"}\n[1,2,3]\n"))?;
    assert_eq!(
        app.clone().oneshot(req_ndjson_bad_row).await?.status(),
        StatusCode::BAD_REQUEST
    );

    // 3. Oversized body (> 64 MiB) on /telemetry-writer/insert -> 413 Payload Too Large
    let big = vec![b'x'; 65 * 1024 * 1024];
    let req_big = Request::post("/telemetry-writer/insert")
        .header("clusterkey", CLUSTER_KEY)
        .body(Body::from(big))?;
    assert_eq!(
        app.clone().oneshot(req_big).await?.status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );

    // 4. Handoff without otlp_service wired -> 503 Service Unavailable
    let req_handoff = Request::post("/telemetry-writer/handoff")
        .header("clusterkey", CLUSTER_KEY)
        .body(Body::from(r#"{"tableName":"LogItemV3","rows":[{"a":1}]}"#))?;
    assert_eq!(
        app.clone().oneshot(req_handoff).await?.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );

    // 5. Handoff with otlp_service wired: self-handoff -> 503, NDJSON -> 200, unknown table -> 503, oversized -> 413
    struct NoopSvcStore;
    #[async_trait::async_trait]
    impl ou_telemetry::service_resolution::TelemetryServiceStore for NoopSvcStore {
        async fn find_service(
            &self,
            _project_id: &str,
            _service_name: &str,
        ) -> Result<
            Option<ou_telemetry::service_resolution::ServiceResolution>,
            ou_telemetry::service_resolution::ServiceResolutionError,
        > {
            Ok(None)
        }
        async fn create_service(
            &self,
            _project_id: &str,
            _service_name: &str,
        ) -> Result<
            ou_telemetry::service_resolution::ServiceResolution,
            ou_telemetry::service_resolution::ServiceResolutionError,
        > {
            Ok(ou_telemetry::service_resolution::ServiceResolution {
                service_id: "00000000-0000-0000-0000-0000000000bb".to_string(),
                retain_telemetry_data_for_days: Some(15),
                telemetry_retention_config: None,
            })
        }
    }
    let dir = tempfile::tempdir()?;
    let wal = Arc::new(ou_telemetry::wal_writer::WalBatchWriter::open(
        ou_telemetry::wal_writer::WalBatcherConfig::new(WalConfig::new(dir.path().to_path_buf())),
    )?);
    let handoff_id = wal.handoff_id().to_string();
    let otlp = Arc::new(ou_telemetry::otlp_http::OtlpIngestService {
        switch: Arc::new(ou_telemetry::auth::TelemetryIngestionSwitch::new(false)),
        key_lookup: Arc::new(ou_telemetry::auth::InMemoryKeyStore::default()),
        rpm_limiter: Arc::new(ou_telemetry::auth::InMemoryRpmLimiter::new()),
        shedder: Arc::new(ou_telemetry::auth::InMemoryQueueShedder::new()),
        budget_gate: Arc::new(ou_telemetry::auth::InMemoryBudgetGate::new()),
        scrub_store: Arc::new(ou_telemetry::pipelines::InMemoryScrubRuleStore::new()),
        pipeline_config: Arc::new(ou_telemetry::otlp_http::InMemoryPipelineConfigProvider::new()),
        wal_writer: wal,
        encryption_secret: "sec".to_string(),
        max_wire_bytes: 16 * 1024 * 1024,
        max_decompressed_bytes: 64 * 1024 * 1024,
        service_resolver: Arc::new(
            ou_telemetry::service_resolution::TelemetryServiceResolver::new(
                Arc::new(NoopSvcStore),
                Arc::new(ou_cache::LocalCacheBackend::new(64)),
            ),
        ),
    });
    let (mut h_state, h_keys, _, _, _) = TelemetryState::in_memory();
    h_keys.set_cluster_key(CLUSTER_KEY);
    h_state = h_state.with_otlp_service(otlp);
    let h_app = secondary::router(h_state);

    // Self-handoff refused (503)
    let req_self = Request::post("/telemetry-writer/handoff")
        .header("clusterkey", CLUSTER_KEY)
        .header(ou_db_ch::TELEMETRY_WAL_HANDOFF_FROM_HEADER, handoff_id)
        .body(Body::from(r#"{"tableName":"LogItemV3","rows":[{"a":1}]}"#))?;
    assert_eq!(
        h_app.clone().oneshot(req_self).await?.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );

    // NDJSON handoff accepted (200)
    let req_h_ndjson = Request::post("/telemetry-writer/handoff")
        .header("clusterkey", CLUSTER_KEY)
        .header("content-type", "application/x-ndjson")
        .body(Body::from("{\"tableName\":\"LogItemV3\"}\n{\"h\":1}\n"))?;
    let resp_h = h_app.clone().oneshot(req_h_ndjson).await?;
    assert_eq!(resp_h.status(), StatusCode::OK);

    // Oversized handoff refused (413)
    let req_h_big = Request::post("/telemetry-writer/handoff")
        .header("clusterkey", CLUSTER_KEY)
        .body(Body::from(vec![b'z'; 65 * 1024 * 1024]))?;
    assert_eq!(
        h_app.clone().oneshot(req_h_big).await?.status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );

    Ok(())
}
