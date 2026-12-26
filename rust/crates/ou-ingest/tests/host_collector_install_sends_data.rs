//! A host added with the install command gets its config and sends its data.
//!
//! The docs' install script (`packages/App/FeatureSet/Docs/Static/scripts/host-collector/install.sh`)
//! runs as the Hosts page gives it (`… | sudo sh -s -- --url … --key …`). It talks to
//! OneUptime's own OpAMP and OTLP routes, served on 127.0.0.1 over the test PostgreSQL.
//!
//! What happens, in order:
//! 1. The installer downloads the collector release it pins, runs it as a systemd service and
//!    waits for OneUptime's config.
//! 2. OneUptime sends its default config for the host's system.
//! 3. The collector runs that config and sends the host's metrics.
//!
//! The test then checks these:
//! - the project has one host, which runs the config it was sent and is connected;
//! - the host's metrics are filed for the project;
//! - with the `--host-name` of the command on a host's own page, the machine reports into that
//!   host, and no other is made, also when the installer runs again without it;
//! - the installer's `--uninstall` removes the service.
//!
//! It installs a system service, so it runs only when `OU_TEST_HOST_COLLECTOR_INSTALL=1`. That is
//! set in the "Host Collector Install Test" workflow, which runs on a GitHub runner: it runs `sudo`
//! without a password and is thrown away afterwards.

use ou_cache::LocalCacheBackend;
use ou_db_ch::{IngestBuffer, WalConfig};
use ou_ingest::auth::{
    BasicJwtOidcVerifier, InMemoryTelemetryKeyStore, MemoryIngestBuffer, SheddingController,
    TelemetryKeyPolicy, TelemetryState,
};
use ou_ingest::secondary;
use ou_telemetry::auth::{
    InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder, InMemoryRpmLimiter,
    TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType, TelemetryIngestionSwitch,
};
use ou_telemetry::otlp_codec::TABLE_METRIC_V3;
use ou_telemetry::otlp_http::{
    build_otlp_http_router, InMemoryPipelineConfigProvider, OtlpIngestService,
};
use ou_telemetry::pipelines::InMemoryScrubRuleStore;
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The project's ingestion key, which the Hosts page puts in the command.
const KEY: &str = "host-collector-install-key";

/// What the installer says once OneUptime has sent the host its config.
const CONNECTED: &str = "is connected to OneUptime and runs the config OneUptime sent it.";

/// A host that was added by its full name, which the machine does not call itself. The collector
/// reads a name with such letters in another writing (`OTEL_RESOURCE_ATTRIBUTES`).
const ADDED_HOST: &str = "web-prod-01.m\u{fc}nchen.example.com";

/// How long the collector has to send its first metrics. OneUptime's default config collects
/// every 30 seconds and sends within 5.
const FIRST_DATA_WITHIN: Duration = Duration::from_secs(240);

/// OneUptime, as far as a host collector sees it: the OpAMP route it gets its config from
/// and the OTLP routes it sends to, on 127.0.0.1.
struct OneUptime {
    _db: ou_testkit::TestPgDatabase,
    _wal_dir: tempfile::TempDir,
    pool: PgPool,
    project_id: Uuid,
    wal: Arc<WalBatchWriter>,
    url: String,
}

impl OneUptime {
    async fn serve() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Hosts', $2)"#,
        )
        .bind(project_id)
        .bind(format!("hosts-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        let opamp_keys = Arc::new(InMemoryTelemetryKeyStore::new());
        opamp_keys.upsert_key(TelemetryKeyPolicy::server(
            Uuid::new_v4().to_string(),
            project_id.to_string(),
            KEY,
        ));
        let opamp = TelemetryState::postgres(
            opamp_keys,
            Arc::new(MemoryIngestBuffer::new()),
            pool.clone(),
            Arc::new(LocalCacheBackend::new(1_000)),
            Arc::new(BasicJwtOidcVerifier::new()),
            Arc::new(SheddingController::new()),
        );

        let otlp_keys = Arc::new(InMemoryKeyStore::new());
        otlp_keys.insert_policy(
            KEY,
            TelemetryIngestionKeyPolicy {
                project_id: project_id.to_string(),
                ingestion_key_id: Uuid::new_v4().to_string(),
                key_type: TelemetryIngestionKeyType::Server,
                is_enabled: true,
                expires_at: None,
                allowed_origins: Vec::new(),
                pinned_service_name: None,
                requests_per_minute_limit: None,
            },
        );
        let wal_dir = tempfile::tempdir()?;
        let wal = Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
            WalConfig::new(wal_dir.path().join("wal")),
        ))?);
        let otlp = Arc::new(OtlpIngestService {
            switch: Arc::new(TelemetryIngestionSwitch::new(false)),
            key_lookup: otlp_keys,
            rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
            shedder: Arc::new(InMemoryQueueShedder::new()),
            budget_gate: Arc::new(InMemoryBudgetGate::new()),
            scrub_store: Arc::new(InMemoryScrubRuleStore::new()),
            pipeline_config: Arc::new(InMemoryPipelineConfigProvider::new()),
            wal_writer: wal.clone(),
            encryption_secret: "host-collector-install-secret".into(),
            max_wire_bytes: 16 * 1024 * 1024,
            max_decompressed_bytes: 64 * 1024 * 1024,
            service_resolver: Arc::new(TelemetryServiceResolver::new(
                Arc::new(PgTelemetryServiceStore::new(pool.clone())),
                Arc::new(LocalCacheBackend::new(1_000)),
            )),
        });

        let app = secondary::router(opamp).merge(build_otlp_http_router(otlp));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Some(Self {
            _db: db,
            _wal_dir: wal_dir,
            pool,
            project_id,
            wal,
            url,
        }))
    }

    /// The metrics filed for the project so far: the host each is of, and its name.
    async fn metrics(&self) -> TestResult<BTreeSet<(String, String)>> {
        self.wal.flush_all_to_wal().await?;
        let project_id = self.project_id.to_string();
        let mut metrics = BTreeSet::new();
        for record in self.wal.wal().read_pending().await? {
            if record.table != TABLE_METRIC_V3 {
                continue;
            }
            for line in record.payload.split(|b| *b == b'\n') {
                if line.is_empty() {
                    continue;
                }
                let row: Value = serde_json::from_slice(line)?;
                if row["projectId"].as_str() == Some(project_id.as_str()) {
                    let host = &row["attributes"]["resource.host.name"];
                    if let (Some(host), Some(name)) = (host.as_str(), row["name"].as_str()) {
                        metrics.insert((host.to_string(), name.to_string()));
                    }
                }
            }
        }
        Ok(metrics)
    }

    /// Adds a host by hand, as the form for hosts without an agent does.
    async fn add_host(&self, identifier: &str) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "Host" ("version", "projectId", "name", "slug", "hostIdentifier")
               VALUES (1, $1, 'Added by hand', 'added-by-hand', $2)"#,
        )
        .bind(self.project_id)
        .bind(identifier)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The project's hosts: identifier, config status, healthy, collector status, seen.
    async fn hosts(&self) -> TestResult<Vec<HostRow>> {
        let rows = sqlx::query(
            r#"SELECT "hostIdentifier" AS identifier, "collectorConfigStatus"::text AS config_status,
                      "isCollectorHealthy" AS healthy, "otelCollectorStatus"::text AS status,
                      "lastSeenAt" IS NOT NULL AS seen
                 FROM "Host" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(self.project_id)
        .fetch_all(&self.pool)
        .await?;
        let mut hosts = Vec::new();
        for row in rows {
            hosts.push(HostRow {
                identifier: row.try_get("identifier")?,
                config_status: row.try_get("config_status")?,
                healthy: row.try_get("healthy")?,
                status: row.try_get("status")?,
                seen: row.try_get("seen")?,
            });
        }
        Ok(hosts)
    }
}

#[derive(Debug)]
struct HostRow {
    identifier: String,
    config_status: Option<String>,
    healthy: Option<bool>,
    status: Option<String>,
    seen: bool,
}

impl HostRow {
    fn runs_its_config_and_is_connected(&self) -> bool {
        self.config_status.as_deref() == Some("applied")
            && self.healthy == Some(true)
            && self.status.as_deref() == Some("connected")
            && self.seen
    }
}

/// `curl -fsSL <url>/docs/static/scripts/host-collector/install.sh | sudo sh -s -- <args>`,
/// with the script read from the repository rather than downloaded.
async fn run_installer(args: Vec<String>) -> TestResult<Output> {
    let script = std::fs::File::open(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../packages/App/FeatureSet/Docs/Static/scripts/host-collector/install.sh"),
    )?;
    let shown = args.join(" ");
    let output = tokio::task::spawn_blocking(move || {
        Command::new("sudo")
            .args(["-n", "sh", "-s", "--"])
            .args(&args)
            .stdin(Stdio::from(script))
            .output()
    })
    .await??;
    eprintln!(
        "$ sudo sh -s -- {shown}  (exit {:?})\n{}{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(output)
}

/// Installs the collector with `more` of the installer's options, and waits until one of the
/// project's `hosts` runs its config and has its metrics: the `added` one, when it is named.
async fn install_and_wait_for_data(
    oneuptime: &OneUptime,
    more: &[&str],
    added: Option<&str>,
    hosts_expected: usize,
) -> TestResult {
    let mut args = vec![
        "--url".to_string(),
        oneuptime.url.clone(),
        "--key".to_string(),
        KEY.to_string(),
    ];
    args.extend(more.iter().map(|arg| arg.to_string()));
    let installed = run_installer(args).await?;
    let said = String::from_utf8_lossy(&installed.stdout);
    if !installed.status.success() || !said.contains(CONNECTED) {
        return Err(format!(
            "the installer did not see OneUptime send the host its config (exit {:?})",
            installed.status.code()
        )
        .into());
    }

    if let Some(name) = added {
        let told = format!("It reports into the host {name};");
        if !said.contains(&told) {
            return Err(format!("the installer did not say {told:?}").into());
        }
    }

    let started = Instant::now();
    loop {
        let metrics = oneuptime.metrics().await?;
        let hosts = oneuptime.hosts().await?;
        let reports = |host: &HostRow| {
            added.is_none_or(|name| host.identifier == name)
                && host.runs_its_config_and_is_connected()
                && metrics
                    .iter()
                    .any(|(of, name)| *of == host.identifier && name.starts_with("system."))
        };
        if hosts.len() == hosts_expected && hosts.iter().any(reports) {
            return Ok(());
        }
        if started.elapsed() > FIRST_DATA_WITHIN {
            return Err(format!(
                "after {}s: metrics {metrics:?}, hosts {hosts:?}",
                FIRST_DATA_WITHIN.as_secs()
            )
            .into());
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_host_added_with_the_install_command_runs_its_config_and_sends_its_metrics() -> TestResult
{
    if std::env::var("OU_TEST_HOST_COLLECTOR_INSTALL").as_deref() != Ok("1") {
        eprintln!(
            "skipped: OU_TEST_HOST_COLLECTOR_INSTALL=1 installs the host collector as a system \
             service (root, systemd and the network)"
        );
        return Ok(());
    }
    let Some(oneuptime) = OneUptime::serve().await? else {
        return Err("OU_TEST_HOST_COLLECTOR_INSTALL=1 needs OU_TEST_PG_URL".into());
    };
    let outcome = async {
        install_and_wait_for_data(&oneuptime, &[], None, 1).await?;
        oneuptime.add_host(ADDED_HOST).await?;
        let named = ["--host-name", ADDED_HOST];
        install_and_wait_for_data(&oneuptime, &named, Some(ADDED_HOST), 2).await?;
        install_and_wait_for_data(&oneuptime, &[], Some(ADDED_HOST), 2).await
    }
    .await;

    let removed = run_installer(vec!["--uninstall".into()]).await?;
    outcome?;
    assert!(removed.status.success(), "--uninstall failed");
    let active = Command::new("systemctl")
        .args(["is-active", "--quiet", "oneuptime-collector"])
        .status()?;
    assert!(
        !active.success(),
        "the service still runs after --uninstall"
    );
    Ok(())
}
