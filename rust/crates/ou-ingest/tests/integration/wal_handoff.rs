//! #14872: on Kubernetes the app's pods are a Deployment's, whose disk goes with the pod. A pod
//! that stops while ClickHouse is away hands what its write-ahead log still holds to another
//! replica, through the real handoff route on a real listener: that replica keeps the rows in
//! its own log, to write them to ClickHouse once it can, and the stopping pod's log is empty.
//! Rows no replica takes stay in the stopping pod's log.

use axum::Router;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::{
    ClickHouseClient, ClickHouseConfig, ClickHouseError, IngestBuffer, TelemetryWriterClient,
    TelemetryWriterSettings, WalConfig, WalRecord, TELEMETRY_WAL_HANDOFF_FROM_HEADER,
    TELEMETRY_WAL_HANDOFF_ROUTE,
};
use ou_ingest::auth::TelemetryState;
use ou_ingest::secondary;
use ou_telemetry::auth::{
    InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder, InMemoryRpmLimiter,
    TelemetryIngestionSwitch,
};
use ou_telemetry::otlp_http::{InMemoryPipelineConfigProvider, OtlpIngestService};
use ou_telemetry::pipelines::InMemoryScrubRuleStore;
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig, WalHandoff};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const CLUSTER_KEY: &str = "the-cluster-key-of-this-install";
const LOGS: &str = "LogItemV3";

/// A telemetry log of its own in `dir`.
fn log_in(dir: &Path) -> TestResult<Arc<WalBatchWriter>> {
    Ok(Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
        WalConfig::new(dir),
    ))?))
}

/// A replica that runs Telemetry: its routes, on a listener of its own, over `log`.
async fn replica(log: &Arc<WalBatchWriter>) -> TestResult<String> {
    let (state, keys, _, _, _) = TelemetryState::in_memory();
    keys.set_cluster_key(CLUSTER_KEY);
    // The handoff reads no project's services: a pool that never connects.
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
    let otlp = Arc::new(OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: Arc::new(InMemoryKeyStore::default()),
        rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::new()),
        scrub_store: Arc::new(InMemoryScrubRuleStore::new()),
        pipeline_config: Arc::new(InMemoryPipelineConfigProvider::new()),
        wal_writer: Arc::clone(log),
        encryption_secret: "handoff-secret".to_string(),
        max_wire_bytes: 16 * 1024 * 1024,
        max_decompressed_bytes: 64 * 1024 * 1024,
        service_resolver: Arc::new(TelemetryServiceResolver::new(
            Arc::new(PgTelemetryServiceStore::new(pool)),
            Arc::new(LocalCacheBackend::new(1_000)),
        )),
    });
    serve(secondary::router(state.with_otlp_service(otlp))).await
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

/// The replicas at `url`, as `TELEMETRY_WAL_HANDOFF_URL` names them, presenting `cluster_key`.
fn replicas_at(url: &str, cluster_key: &str) -> TestResult<TelemetryWriterClient> {
    let env = EnvSource::from_pairs([("TELEMETRY_WAL_HANDOFF_URL", url)]);
    let settings =
        TelemetryWriterSettings::handoff_from_env(&env, &mut Vec::new()).ok_or("no replicas")?;
    Ok(TelemetryWriterClient::new(settings, cluster_key)?)
}

/// Hands a stopping pod's rows to the replicas, as the app does.
struct ToReplicas(TelemetryWriterClient);

#[async_trait::async_trait]
impl WalHandoff for ToReplicas {
    async fn hand_off(
        &self,
        record: &WalRecord,
        from: &str,
        waited: Duration,
    ) -> Result<(), ClickHouseError> {
        let (table, rows) = (record.table.as_str(), record.payload.as_slice());
        self.0.hand_off(table, rows, from, waited).await
    }
}

/// A ClickHouse that does not answer: nothing listens at its address.
async fn away() -> TestResult<ClickHouseClient> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    drop(listener);
    Ok(ClickHouseClient::new(ClickHouseConfig::new(format!(
        "http://{address}"
    )))?)
}

/// Accepts `bodies` into `log`, as an exporter's request is accepted.
async fn accept(log: &WalBatchWriter, bodies: &[&str]) -> TestResult {
    let rows: String = bodies
        .iter()
        .map(|body| format!("{{\"body\":\"{body}\"}}\n"))
        .collect();
    log.commit_request_batches(vec![(LOGS.to_string(), rows.into_bytes(), bodies.len())])
        .await?;
    Ok(())
}

/// The bodies `log` holds, in order.
async fn held(log: &WalBatchWriter) -> TestResult<Vec<String>> {
    let mut bodies = Vec::new();
    for record in log.wal().read_pending().await? {
        assert_eq!(record.table, LOGS);
        for line in String::from_utf8(record.payload)?.lines() {
            let row: serde_json::Value = serde_json::from_str(line)?;
            bodies.push(row["body"].as_str().unwrap_or_default().to_string());
        }
    }
    Ok(bodies)
}

/// Stops the pod `log` is of, as Kubernetes stops it, while ClickHouse is away.
async fn stop(log: &Arc<WalBatchWriter>) -> TestResult {
    let (stop, stopping) = tokio::sync::watch::channel(false);
    let flusher = log.spawn_background_flusher(away().await?, stopping);
    stop.send(true)?;
    flusher.await?;
    Ok(())
}

struct Dirs {
    stopping: TempDir,
    running: TempDir,
}

fn dirs() -> TestResult<Dirs> {
    Ok(Dirs {
        stopping: tempfile::tempdir()?,
        running: tempfile::tempdir()?,
    })
}

#[tokio::test]
async fn a_pod_that_stops_while_clickhouse_is_away_hands_its_rows_to_another_replica() -> TestResult
{
    let dirs = dirs()?;
    let running = log_in(dirs.running.path())?;
    let url = replica(&running).await?;
    let stopping = log_in(dirs.stopping.path())?;
    stopping.set_handoff(Arc::new(ToReplicas(replicas_at(&url, CLUSTER_KEY)?)));
    accept(&stopping, &["first", "second"]).await?;
    accept(&stopping, &["third"]).await?;

    stop(&stopping).await?;

    assert_eq!(held(&running).await?, vec!["first", "second", "third"]);
    assert!(held(&stopping).await?.is_empty());
    assert_eq!(stopping.wal().total_bytes(), 0);
    Ok(())
}

/// #18654: the rows wait to be stored since they were received, whichever replica has them.
#[tokio::test]
async fn rows_that_were_handed_over_wait_since_they_were_received() -> TestResult {
    let dirs = dirs()?;
    let running = log_in(dirs.running.path())?;
    let url = replica(&running).await?;
    let stopping = log_in(dirs.stopping.path())?;
    stopping.set_handoff(Arc::new(ToReplicas(replicas_at(&url, CLUSTER_KEY)?)));
    accept(&running, &["its own"]).await?;
    accept(&stopping, &["waits"]).await?;
    let half_an_hour = Duration::from_secs(30 * 60);
    let received = SystemTime::now().checked_sub(half_an_hour);
    let received = received.ok_or("no such time")?;
    stopping.wal().received_since(received).await?;

    stop(&stopping).await?;

    assert_eq!(stopping.oldest_waits().await?, None);
    let waits = running.oldest_waits().await?.ok_or("nothing waits")?;
    assert!(waits > Duration::from_secs(29 * 60), "{waits:?}");
    Ok(())
}

#[tokio::test]
async fn rows_no_replica_takes_stay_in_the_stopping_pods_log() -> TestResult {
    let dirs = dirs()?;
    let running = log_in(dirs.running.path())?;
    let url = replica(&running).await?;
    let stopping = log_in(dirs.stopping.path())?;
    // A key the replicas do not know: they refuse every post.
    stopping.set_handoff(Arc::new(ToReplicas(replicas_at(&url, "not-the-key")?)));
    accept(&stopping, &["kept"]).await?;

    stop(&stopping).await?;

    assert!(held(&running).await?.is_empty());
    assert_eq!(held(&stopping).await?, vec!["kept"]);
    Ok(())
}

#[tokio::test]
async fn a_replica_refuses_rows_from_its_own_log_and_a_server_with_no_log_refuses_all() -> TestResult
{
    let dirs = dirs()?;
    let running = log_in(dirs.running.path())?;
    let url = replica(&running).await?;
    let replicas = replicas_at(&url, CLUSTER_KEY)?;
    let rows = b"{\"body\":\"its own\"}\n";

    let now = Duration::ZERO;
    let own = replicas
        .hand_off(LOGS, rows, running.handoff_id(), now)
        .await;
    assert!(
        matches!(&own, Err(error) if error.to_string().contains("503")),
        "{own:?}"
    );
    assert!(held(&running).await?.is_empty());

    // A server that runs no Telemetry keeps no log to take them into.
    let (state, keys, _, _, _) = TelemetryState::in_memory();
    keys.set_cluster_key(CLUSTER_KEY);
    let without = serve(secondary::router(state)).await?;
    let refused = replicas_at(&without, CLUSTER_KEY)?
        .hand_off(LOGS, rows, "another-pod", now)
        .await;
    assert!(
        matches!(&refused, Err(error) if error.to_string().contains("503")),
        "{refused:?}"
    );

    // Another pod's rows, it takes.
    replicas.hand_off(LOGS, rows, "another-pod", now).await?;
    assert_eq!(held(&running).await?, vec!["its own"]);
    assert_eq!(TELEMETRY_WAL_HANDOFF_ROUTE, "/telemetry-writer/handoff");
    assert_eq!(
        TELEMETRY_WAL_HANDOFF_FROM_HEADER,
        "x-oneuptime-handoff-from"
    );
    Ok(())
}
