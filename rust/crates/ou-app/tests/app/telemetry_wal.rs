//! #14872: the telemetry a server accepted while ClickHouse was away is in its write-ahead log,
//! on the volume Docker Compose mounts at `TELEMETRY_WAL_DIR`, and a server that starts with
//! that directory writes it to ClickHouse once ClickHouse is back. Each server keeps its log in
//! a directory of the volume of its own, and one that starts takes over those no running server
//! holds. A server that can write no directory keeps its log in memory (#17341).

#[cfg(target_os = "linux")]
use crate::support::{compose, image, mounted, on_a_stack_of_its_own, Services};
use crate::support::{logged, TestResult};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig, WalConfig};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinHandle;

const LOGS: &str = "LogItemV3";

/// A ClickHouse that does not answer: nothing listens at its address.
async fn away() -> TestResult<ClickHouseClient> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    drop(listener);
    Ok(ClickHouseClient::new(ClickHouseConfig::new(format!(
        "http://{address}"
    )))?)
}

/// A server's telemetry log as the app opens it (`ingest::build_otlp_runtime_parts`): in a
/// directory of its own of `root`, written to its ClickHouse in the background.
struct Server {
    writer: Arc<WalBatchWriter>,
    stop: watch::Sender<bool>,
    flusher: JoinHandle<()>,
}

impl Server {
    fn start(root: &Path, clickhouse: ClickHouseClient) -> TestResult<Self> {
        let mut config = WalBatcherConfig::new(WalConfig::new(root));
        config.wal.shared_root = true;
        config.flush_interval = Duration::from_millis(50);
        config.retry_base_delay = Duration::from_millis(20);
        config.retry_max_delay = Duration::from_millis(100);
        let writer = Arc::new(WalBatchWriter::open(config)?);
        let (stop, stopping) = watch::channel(false);
        let flusher = writer.spawn_background_flusher(clickhouse, stopping);
        Ok(Self {
            writer,
            stop,
            flusher,
        })
    }

    /// Accepts `bodies` as the logs of `project`, as an exporter's request is accepted: in the
    /// log on disk before the server answers 200.
    async fn accept(&self, project: &str, bodies: &[&str]) -> TestResult {
        let rows: String = bodies
            .iter()
            .enumerate()
            .map(|(at, body)| {
                format!(
                    "{}\n",
                    json!({
                        "projectId": project,
                        "_id": format!("{project}-{at}"),
                        "time": "2026-12-19 10:00:00.000000000",
                        "timeUnixNano": 1_797_674_400_000_000_000_u64,
                        "body": body,
                        "retentionDate": "2100-01-01 00:00:00",
                        "createdAt": "2026-12-19 10:00:00",
                    })
                )
            })
            .collect();
        self.writer
            .commit_request_batches_for_project(
                project,
                vec![(LOGS.to_string(), rows.into_bytes(), bodies.len())],
            )
            .await?;
        Ok(())
    }

    /// Stops the server as its container stops: its flusher writes what it can, and its log
    /// is closed.
    async fn stop(self) -> TestResult {
        self.stop.send(true)?;
        self.flusher.await?;
        drop(self.writer);
        Ok(())
    }
}

/// The bodies of `project`'s logs in ClickHouse, once there are `expected` of them (or after
/// 60 s, whatever there is).
async fn logs_in_clickhouse(
    clickhouse: &ClickHouseClient,
    project: &str,
    expected: usize,
) -> TestResult<Vec<String>> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let rows: Vec<Value> = clickhouse
            .query_json_rows(&format!(
                "SELECT body FROM {}.{LOGS} WHERE projectId = '{project}' ORDER BY body",
                clickhouse.database()
            ))
            .await?;
        let bodies: Vec<String> = rows
            .iter()
            .filter_map(|row| row["body"].as_str().map(str::to_string))
            .collect();
        if bodies.len() >= expected || tokio::time::Instant::now() >= deadline {
            return Ok(bodies);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn rows_a_stopped_server_left_in_its_log_reach_clickhouse_when_a_new_one_starts_with_its_directory(
) -> TestResult {
    logged();
    let (_db, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&[LOGS]).await?);
    let volume = tempfile::tempdir()?;
    let project = uuid::Uuid::new_v4().to_string();

    let stopped = Server::start(volume.path(), away().await?)?;
    stopped
        .accept(&project, &["accepted while ClickHouse was away"])
        .await?;
    stopped.stop().await?;
    assert!(logs_in_clickhouse(&clickhouse, &project, 0)
        .await?
        .is_empty());

    let started = Server::start(volume.path(), clickhouse.clone())?;
    assert_eq!(
        logs_in_clickhouse(&clickhouse, &project, 1).await?,
        vec!["accepted while ClickHouse was away"]
    );
    assert_eq!(started.writer.wal().total_bytes(), 0);
    started.stop().await?;
    Ok(())
}

#[tokio::test]
async fn a_server_that_starts_takes_over_the_logs_no_running_server_holds() -> TestResult {
    logged();
    let (_db, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&[LOGS]).await?);
    let volume = tempfile::tempdir()?;
    let (first, second, running) = (
        uuid::Uuid::new_v4().to_string(),
        uuid::Uuid::new_v4().to_string(),
        uuid::Uuid::new_v4().to_string(),
    );

    // Three replicas share the volume, each in a directory of its own, while ClickHouse is away.
    let replicas = [
        Server::start(volume.path(), away().await?)?,
        Server::start(volume.path(), away().await?)?,
        Server::start(volume.path(), away().await?)?,
    ];
    let dirs: Vec<_> = replicas
        .iter()
        .map(|replica| replica.writer.wal().config().dir.clone())
        .collect();
    assert_eq!(
        dirs,
        ["replica-1", "replica-2", "replica-3"]
            .map(|name| volume.path().join(name))
            .to_vec()
    );
    let [one, two, three] = replicas;
    one.accept(&first, &["the first replica's"]).await?;
    two.accept(&second, &["the second replica's"]).await?;
    three.accept(&running, &["the running replica's"]).await?;
    one.stop().await?;
    two.stop().await?;

    // ClickHouse is back, and a replica starts: it writes what both stopped ones left.
    let started = Server::start(volume.path(), clickhouse.clone())?;
    assert_eq!(
        logs_in_clickhouse(&clickhouse, &first, 1).await?,
        vec!["the first replica's"]
    );
    assert_eq!(
        logs_in_clickhouse(&clickhouse, &second, 1).await?,
        vec!["the second replica's"]
    );
    // The running replica's rows stay in its own log, for it to write.
    assert!(logs_in_clickhouse(&clickhouse, &running, 0)
        .await?
        .is_empty());
    assert!(three.writer.wal().total_bytes() > 0);
    started.stop().await?;
    three.stop().await?;
    Ok(())
}

/// In a container whose file system is read-only the Node release started, and so does this one.
/// Nobody can make a directory in /proc either, which stands in for that here.
#[cfg(target_os = "linux")]
#[test]
fn a_server_that_can_write_no_directory_starts_and_keeps_its_log_in_memory() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let files = image()?;
        let name = format!("ou-telemetry-wal-{}", uuid::Uuid::new_v4().simple());
        let unwritable = format!("/proc/{name}");
        let env = services.env(&[
            ("HOST", "oneuptime.example.com"),
            ("ONEUPTIME_SECRET", concat!("read-only-", "cluster-key")),
            ("ENCRYPTION_SECRET", concat!("read-only-", "encryption-key")),
            ("TELEMETRY_WAL_DIR", unwritable.as_str()),
        ]);
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let kept_in = Path::new("/dev/shm").join(&name);
        assert_eq!(
            server
                .routes
                .otlp_service()
                .ok_or("the OTLP service runs")?
                .wal_writer
                .wal()
                .config()
                .dir,
            kept_in.join("replica-1")
        );
        std::fs::remove_dir_all(&kept_in)?;
        Ok(())
    })
}
