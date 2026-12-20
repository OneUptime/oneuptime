//! The telemetry writer tier end to end (#14694): a process with `TELEMETRY_WRITER_URL` set drains
//! its write-ahead log through the real writer endpoint, on a real listener, and the writer
//! inserts the rows.

use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use axum::Router;
use ou_config::EnvSource;
use ou_db_ch::{
    ClickHouseClient, ClickHouseConfig, ClickHouseError, IngestBuffer, LocalDiskWal,
    TelemetryWriterClient, TelemetryWriterSettings, WalConfig, WalRecord,
};
use ou_ingest::auth::TelemetryState;
use ou_ingest::secondary;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const CLUSTER_KEY: &str = "the-cluster-key-of-this-install";

/// The writer's ClickHouse: keeps what it is told to insert, refuses a batch that holds a row it
/// cannot read, and says how many inserts ran at once.
#[derive(Default)]
struct FakeClickHouse {
    inserted: Mutex<Vec<WalRecord>>,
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
