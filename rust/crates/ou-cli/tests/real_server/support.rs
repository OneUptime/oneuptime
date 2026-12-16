//! A real OneUptime API for the CLI's tests.
//!
//! The server's own CRUD router (`ou-base-api`'s `BaseApiRouter`, with the `PgAuthResolver` that
//! checks API keys) runs over a fresh database holding the baseline schema (`ou-db-pg`'s
//! `testing::fresh_pool`, on `OU_TEST_PG_URL`), served on a local port. Nothing here answers in
//! the server's place: a select the server refuses is refused, and what the CLI writes is in the
//! database for the test to read back.
//!
//! [`RealServer::start_with_data_observability`] serves the platform's Data Observability routes
//! (`ou-domain-platform`) beside the CRUD, as the app composes them: callers told apart by the
//! same resolver, records saved through the tables' own hooks.
//!
//! Without `OU_TEST_PG_URL` [`RealServer::start`] returns `None` and the test skips, unless
//! `OU_TEST_REQUIRE_SERVICES=1`.

use async_trait::async_trait;
use axum::extract::Request;
use ou_base_api::router::{BaseApiConfig, BaseApiRouter};
use ou_base_api::{AuthResolver, PgAuthResolver, PgAuthSettings};
use ou_cache::LocalCacheBackend;
use ou_cli::prompt::{ScriptedPrompter, SharedPrompter};
use ou_cli::{run_cli, CliOutput, CliRuntime};
use ou_config::EnvSource;
use ou_db_ch::{ClickHouseClient, ClickHouseError, IngestBuffer, WalConfig, WalRecord};
use ou_db_pg::{ModelEventEmitters, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_data_hooks::{self, SecurityDataHookDeps};
use ou_domain_platform::state::{PlatformConfig, PlatformDomainState, ServerSettings};
use ou_domain_platform::{build_api_router, PlatformAuth};
use ou_ingest::auth::{TelemetryKeyPolicy, TelemetryState};
use ou_ingest::secondary_stores::PgSecondaryFeedStore;
use ou_model_hooks::ModelHookDeps;
use ou_security::InMemoryRateLimitStore;
use ou_telemetry::auth::{
    InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder, InMemoryRpmLimiter,
    TelemetryIngestionSwitch,
};
use ou_telemetry::otlp_http::{InMemoryPipelineConfigProvider, OtlpIngestService};
use ou_telemetry::pipelines::InMemoryScrubRuleStore;
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use ou_testkit::TestClickHouseDatabase;
use ou_testkit::TestPgDatabase;
use sqlx::PgPool;
use std::collections::HashMap;
use std::error::Error;
use std::sync::Arc;
use tempfile::TempDir;
use tokio::task::JoinHandle;
use tower::ServiceExt as _;

pub type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

/// `ENCRYPTION_SECRET` of the server: API keys are stored as their hash under it.
const SECRET: &str = concat!("cli-", "real-", "server-", "secret");
/// The key sessions would be signed with; the CLI signs in with an API key only.
const SIGNING_KEY: &str = concat!("cli-", "real-", "server-", "signing");

/// The project the API key belongs to.
pub const PROJECT_ID: &str = "b0000000-0000-4000-8000-0000000000c1";
/// The API key the CLI is given, as a person would paste it.
pub const API_KEY: &str = "5e000000-0000-4000-8000-0000000000c1";
/// The project's telemetry ingestion key, as a pipeline is given it.
pub const INGESTION_KEY: &str = "6e000000-0000-4000-8000-0000000000c1";
const INGESTION_KEY_ID: &str = "6f000000-0000-4000-8000-0000000000c1";
const API_KEY_ID: &str = "90000000-0000-4000-8000-0000000000c1";

/// The project's incident states, top of the list first.
pub const INCIDENT_IDENTIFIED: &str = "a1000000-0000-4000-8000-000000000001";
pub const INCIDENT_ACKNOWLEDGED: &str = "a1000000-0000-4000-8000-000000000002";
pub const INCIDENT_MITIGATED: &str = "a1000000-0000-4000-8000-000000000003";
pub const INCIDENT_RESOLVED: &str = "a1000000-0000-4000-8000-000000000004";
/// INC-1, Identified.
pub const INCIDENT_1: &str = "a2000000-0000-4000-8000-000000000001";
/// INC-2, Mitigated: after Acknowledged in the list, so acknowledged already.
pub const INCIDENT_2: &str = "a2000000-0000-4000-8000-000000000002";
/// INC-3, Resolved.
pub const INCIDENT_3: &str = "a2000000-0000-4000-8000-000000000003";

/// The project's alert states.
pub const ALERT_CREATED: &str = "a3000000-0000-4000-8000-000000000001";
pub const ALERT_ACKNOWLEDGED: &str = "a3000000-0000-4000-8000-000000000002";
pub const ALERT_RESOLVED: &str = "a3000000-0000-4000-8000-000000000003";
/// ALT-7, Created.
pub const ALERT_7: &str = "a4000000-0000-4000-8000-000000000007";
/// IE-4, an incident episode, Identified.
pub const INCIDENT_EPISODE_4: &str = "a7000000-0000-4000-8000-000000000004";
/// AE-7, an alert episode, Acknowledged.
pub const ALERT_EPISODE_7: &str = "a8000000-0000-4000-8000-000000000007";

/// The project's scheduled maintenance states.
pub const MAINTENANCE_SCHEDULED: &str = "a5000000-0000-4000-8000-000000000001";
pub const MAINTENANCE_ONGOING: &str = "a5000000-0000-4000-8000-000000000002";
pub const MAINTENANCE_ENDED: &str = "a5000000-0000-4000-8000-000000000003";
pub const MAINTENANCE_COMPLETED: &str = "a5000000-0000-4000-8000-000000000004";
/// SM-5, Scheduled.
pub const MAINTENANCE_5: &str = "a6000000-0000-4000-8000-000000000005";

/// A project with an API key that owns it, its incident, alert and scheduled maintenance
/// states as a new project has them (with a state of its own, Mitigated, after Acknowledged),
/// and records in them.
fn seed_sql() -> String {
    format!(
        r#"
INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ('{PROJECT_ID}', 1, 'Acme', 'acme');

INSERT INTO "ApiKey" ("_id", "version", "projectId", "name", "slug", "expiresAt", "apiKey", "isEnabled") VALUES
  ('{API_KEY_ID}', 1, '{PROJECT_ID}', 'CLI tests', 'cli-tests', now() + interval '1 year',
   encode(sha256(convert_to('{SECRET}' || '{API_KEY}', 'UTF8')), 'hex'), true);

INSERT INTO "ApiKeyPermission" ("version", "apiKeyId", "projectId", "permission", "isBlockPermission") VALUES
  (1, '{API_KEY_ID}', '{PROJECT_ID}', 'ProjectOwner', false);

INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES
  ('a0000000-0000-4000-8000-000000000001', 1, '{PROJECT_ID}', 'High', 'high', '#ff0000', 1);

INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState") VALUES
  ('{INCIDENT_IDENTIFIED}', 1, '{PROJECT_ID}', 'Identified', 'identified', '#ff0000', 1, true, false, false),
  ('{INCIDENT_ACKNOWLEDGED}', 1, '{PROJECT_ID}', 'Acknowledged', 'acknowledged', '#ffff00', 2, false, true, false),
  ('{INCIDENT_MITIGATED}', 1, '{PROJECT_ID}', 'Mitigated', 'mitigated', '#00ffff', 3, false, false, false),
  ('{INCIDENT_RESOLVED}', 1, '{PROJECT_ID}', 'Resolved', 'resolved', '#00ff00', 4, false, false, true);

INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix") VALUES
  ('{INCIDENT_1}', 1, '{PROJECT_ID}', 'Checkout is down', 'checkout-is-down', '{INCIDENT_IDENTIFIED}', 'a0000000-0000-4000-8000-000000000001', 1, 'INC-1'),
  ('{INCIDENT_2}', 1, '{PROJECT_ID}', 'Search is slow', 'search-is-slow', '{INCIDENT_MITIGATED}', 'a0000000-0000-4000-8000-000000000001', 2, 'INC-2'),
  ('{INCIDENT_3}', 1, '{PROJECT_ID}', 'Login failed', 'login-failed', '{INCIDENT_RESOLVED}', 'a0000000-0000-4000-8000-000000000001', 3, 'INC-3');

INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES
  ('a0000000-0000-4000-8000-000000000002', 1, '{PROJECT_ID}', 'High', 'high', '#ff0000', 1);

INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState") VALUES
  ('{ALERT_CREATED}', 1, '{PROJECT_ID}', 'Created', '#ff0000', 1, true, false, false),
  ('{ALERT_ACKNOWLEDGED}', 1, '{PROJECT_ID}', 'Acknowledged', '#ffff00', 2, false, true, false),
  ('{ALERT_RESOLVED}', 1, '{PROJECT_ID}', 'Resolved', '#00ff00', 3, false, false, true);

INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "alertNumber", "alertNumberWithPrefix") VALUES
  ('{ALERT_7}', 1, '{PROJECT_ID}', 'CPU above 90%', '{ALERT_CREATED}', 'a0000000-0000-4000-8000-000000000002', 7, 'ALT-7');

INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title", "currentIncidentStateId", "episodeNumber", "episodeNumberWithPrefix") VALUES
  ('{INCIDENT_EPISODE_4}', 1, '{PROJECT_ID}', 'Payments degraded', '{INCIDENT_IDENTIFIED}', 4, 'IE-4');

INSERT INTO "AlertEpisode" ("_id", "version", "projectId", "title", "currentAlertStateId", "episodeNumber", "episodeNumberWithPrefix") VALUES
  ('{ALERT_EPISODE_7}', 1, '{PROJECT_ID}', 'Disk pressure', '{ALERT_ACKNOWLEDGED}', 7, 'AE-7');

INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isScheduledState", "isOngoingState", "isEndedState", "isResolvedState") VALUES
  ('{MAINTENANCE_SCHEDULED}', 1, '{PROJECT_ID}', 'Scheduled', 'scheduled', '#0000ff', 1, true, false, false, false),
  ('{MAINTENANCE_ONGOING}', 1, '{PROJECT_ID}', 'Ongoing', 'ongoing', '#ffff00', 2, false, true, false, false),
  ('{MAINTENANCE_ENDED}', 1, '{PROJECT_ID}', 'Ended', 'ended', '#00ff00', 3, false, false, true, false),
  ('{MAINTENANCE_COMPLETED}', 1, '{PROJECT_ID}', 'Completed', 'completed', '#00ff00', 4, false, false, false, true);

INSERT INTO "ScheduledMaintenance" ("_id", "version", "projectId", "title", "slug", "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "scheduledMaintenanceNumber", "scheduledMaintenanceNumberWithPrefix") VALUES
  ('{MAINTENANCE_5}', 1, '{PROJECT_ID}', 'Database upgrade', 'database-upgrade', '{MAINTENANCE_SCHEDULED}', now() + interval '1 day', now() + interval '1 day 2 hours', 5, 'SM-5');
"#
    )
}

/// `request` with the slashes at the end of its path taken off, as the app takes them off.
fn without_trailing_slash(mut request: Request) -> Request {
    let path = request.uri().path();
    if path.len() > 1 && path.ends_with('/') {
        let trimmed = path.trim_end_matches('/');
        let path_and_query = match request.uri().query() {
            Some(query) => format!("{trimmed}?{query}"),
            None => trimmed.to_string(),
        };
        if let Ok(uri) = path_and_query.parse::<axum::http::Uri>() {
            *request.uri_mut() = uri;
        }
    }
    request
}

/// Inserts each batch into ClickHouse as it comes, as the app's `ClickHouseInserts` does.
#[derive(Debug)]
struct ClickHouseInserts(ClickHouseClient);

#[async_trait]
impl IngestBuffer for ClickHouseInserts {
    async fn append(&self, record: &WalRecord) -> Result<(), ClickHouseError> {
        self.0
            .insert_json_each_row_bytes(&record.table, &record.payload)
            .await
    }

    async fn read_pending(&self) -> Result<Vec<WalRecord>, ClickHouseError> {
        Ok(Vec::new())
    }

    fn buffered_bytes(&self) -> u64 {
        0
    }
}

/// The telemetry ingest (`/telemetry/...`) over the server's database and a ClickHouse
/// database of the test's own, as the app serves it: the services an upload names are found
/// or created in Postgres, what a data feed (dbt's artifacts, OpenLineage) says is kept there,
/// and its rows are inserted into ClickHouse.
pub struct RealIngest {
    /// Where the ingest answers: `http://127.0.0.1:<port>`, `/telemetry` under it.
    pub url: String,
    /// The ClickHouse database the rows are written to, for the test to read back.
    pub clickhouse: ClickHouseClient,
    _clickhouse_db: TestClickHouseDatabase,
    _wal: TempDir,
    _server: JoinHandle<()>,
}

/// The server's CRUD API over a database of the test's own, on a local port.
pub struct RealServer {
    /// The database the server reads and writes, for the test to look into.
    pub pool: PgPool,
    /// Where the server answers: `http://127.0.0.1:<port>`.
    pub url: String,
    /// The home folder the CLI keeps its config in.
    pub home: TempDir,
    _db: TestPgDatabase,
    _server: JoinHandle<()>,
}

/// The platform's routes over `pool` (`ou_app::platform::router`), callers told apart by
/// `resolver`, and records saved through the hooks of the tables the routes write: the models'
/// own (`ou-model-hooks`) and Data Observability's (`ou-domain-platform`).
fn platform_router(pool: &PgPool, resolver: Arc<dyn AuthResolver>) -> TestResult<axum::Router> {
    let mut hooks = PgHookRegistry::new();
    ou_model_hooks::register_model_hooks(
        &mut hooks,
        &ModelHookDeps::new().with_postgres(pool.clone()),
    )?;
    security_data_hooks::register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let env = EnvSource::from_pairs(Vec::<(String, String)>::new());
    let mut warnings = Vec::new();
    let config = PlatformConfig::for_server(
        ServerSettings {
            host: "localhost".to_string(),
            http_protocol: "http".to_string(),
            encryption_secret: SECRET.to_string(),
            token_signing_key: SIGNING_KEY.to_string(),
            issues_free_custom_domain_certificates: false,
        },
        &env,
        &mut warnings,
    );
    let store = PgPlatformStore::new(pool.clone(), &config);
    let state = PlatformDomainState::for_server(
        config,
        Arc::new(store),
        Arc::new(InMemoryRateLimitStore::new()),
        Arc::new(LocalCacheBackend::new(1024)),
        ModelEventEmitters::recording(),
        &env,
    )
    .with_hooked_service(service);
    Ok(build_api_router(
        Arc::new(state),
        PlatformAuth::new(resolver),
    ))
}

impl RealServer {
    /// A fresh database with the seed rows, and the server over it; `None` to skip.
    pub async fn start() -> TestResult<Option<Self>> {
        Self::serve(false).await
    }

    /// The same, with the Data Observability routes served beside the CRUD.
    pub async fn start_with_data_observability() -> TestResult<Option<Self>> {
        Self::serve(true).await
    }

    async fn serve(with_data_observability: bool) -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        sqlx::raw_sql(sqlx::AssertSqlSafe(seed_sql()))
            .execute(&pool)
            .await?;
        let settings = PgAuthSettings {
            encryption_secret: Some(SECRET.to_string()),
            previous_encryption_secret: None,
            billing_enabled: false,
            subscription_plans: Vec::new(),
            mcp_oauth_enabled: false,
            enterprise_edition: false,
        };
        let service_config = PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        };
        let resolver: Arc<dyn AuthResolver> = Arc::new(PgAuthResolver::with_signing_key(
            pool.clone(),
            settings,
            SIGNING_KEY.to_string(),
        ));
        let platform = if with_data_observability {
            Some(platform_router(&pool, resolver.clone())?)
        } else {
            None
        };
        let router = BaseApiRouter::build(BaseApiConfig {
            executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            auth_resolver: resolver,
            service_config,
            hooks: HashMap::new(),
            markdown_files_resolver: None,
            mount_prefix: "/api".to_string(),
        });
        // The app trims a trailing slash before it routes (`ou_app::features::
        // normalize_trailing_slash`), so `DELETE /api/incident/<id>/` reaches the delete route.
        let app = axum::Router::new().fallback(move |request: Request| {
            let request = without_trailing_slash(request);
            let router = match &platform {
                Some(platform) if request.uri().path().starts_with("/api/data-observability/") => {
                    platform.clone()
                }
                _ => router.clone(),
            };
            async move {
                match router.oneshot(request).await {
                    Ok(response) => response,
                    Err(never) => match never {},
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Some(Self {
            pool,
            url,
            home: tempfile::tempdir()?,
            _db: db,
            _server: server,
        }))
    }

    /// The telemetry ingest over this server's database, the project's ingestion key
    /// [`INGESTION_KEY`] accepted; `None` to skip without `OU_TEST_CLICKHOUSE_URL`.
    pub async fn start_ingest(&self) -> TestResult<Option<RealIngest>> {
        let Some((clickhouse_db, clickhouse)) = ou_db_ch::testing::fresh_clickhouse().await? else {
            return Ok(None);
        };
        let wal = tempfile::tempdir()?;
        let resolver = Arc::new(TelemetryServiceResolver::new(
            Arc::new(PgTelemetryServiceStore::new(self.pool.clone())),
            Arc::new(LocalCacheBackend::new(1_000)),
        ));
        let otlp = Arc::new(OtlpIngestService {
            switch: Arc::new(TelemetryIngestionSwitch::new(false)),
            key_lookup: Arc::new(InMemoryKeyStore::new()),
            rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
            shedder: Arc::new(InMemoryQueueShedder::new()),
            budget_gate: Arc::new(InMemoryBudgetGate::new()),
            scrub_store: Arc::new(InMemoryScrubRuleStore::new()),
            pipeline_config: Arc::new(InMemoryPipelineConfigProvider::new()),
            wal_writer: Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
                WalConfig::new(wal.path().join("wal")),
            ))?),
            encryption_secret: SECRET.to_string(),
            max_wire_bytes: 1024 * 1024,
            max_decompressed_bytes: 2 * 1024 * 1024,
            service_resolver: resolver,
        });
        let (state, keys, _, _, _) = TelemetryState::in_memory();
        let mut state = state.with_otlp_service(otlp);
        state.ingest_buffer = Arc::new(ClickHouseInserts(clickhouse.clone()));
        // The feeds Data Observability keeps (OpenLineage, dbt, ...) in the server's database.
        state.feed_store = Some(Arc::new(PgSecondaryFeedStore::new(self.pool.clone())));
        keys.upsert_key(TelemetryKeyPolicy::server(
            INGESTION_KEY_ID,
            PROJECT_ID,
            INGESTION_KEY,
        ));
        let app = axum::Router::new().nest("/telemetry", ou_ingest::secondary::router(state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Some(RealIngest {
            url,
            clickhouse,
            _clickhouse_db: clickhouse_db,
            _wal: wal,
            _server: server,
        }))
    }

    /// Runs `oneuptime <args>` against the server with the project's API key, as a script
    /// does: standard output is not a terminal.
    pub async fn cli(&self, args: &[&str]) -> CliOutput {
        let mut line: Vec<String> = vec!["oneuptime".to_string()];
        line.extend(args.iter().map(|arg| (*arg).to_string()));
        line.extend([
            "--url".to_string(),
            self.url.clone(),
            "--api-key".to_string(),
            API_KEY.to_string(),
        ]);
        run_cli(&line, &self.runtime()).await
    }

    /// Runs `oneuptime <args>` as given, with `runtime`: no URL or key added.
    pub async fn cli_with(&self, args: &[&str], runtime: &CliRuntime) -> CliOutput {
        let mut line: Vec<String> = vec!["oneuptime".to_string()];
        line.extend(args.iter().map(|arg| (*arg).to_string()));
        run_cli(&line, runtime).await
    }

    /// The runtime of a person at a terminal, who answers each question with `answers`,
    /// and the prompter that keeps the questions asked.
    pub fn at_terminal(&self, answers: &[&str]) -> (CliRuntime, Arc<ScriptedPrompter>) {
        let mut runtime = self.runtime();
        runtime.stdin_is_tty = true;
        runtime.stdout_is_tty = true;
        let prompter = ScriptedPrompter::new(answers);
        runtime.prompter = SharedPrompter(prompter.clone());
        (runtime, prompter)
    }

    /// The CLI's runtime: its config under the test's home folder, nothing else set.
    pub fn runtime(&self) -> CliRuntime {
        let env =
            EnvSource::from_pairs([("HOME".to_string(), self.home.path().display().to_string())]);
        CliRuntime::from_process(env, false)
    }

    /// The text in the first column of each row `sql` reads, in order.
    pub async fn texts(&self, sql: &str, bind: &str) -> TestResult<Vec<String>> {
        let rows: Vec<(String,)> = sqlx::query_as(sqlx::AssertSqlSafe(sql.to_string()))
            .bind(bind)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.into_iter().map(|(text,)| text).collect())
    }
}
