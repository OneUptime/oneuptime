//! A real OneUptime server for the CLI's tests.
//!
//! The app the `oneuptime` binary serves (`ou_app::compose`), with the base API and the
//! telemetry ingest enabled (`ENABLED_FEATURES=base-api,telemetry`): every route those serve,
//! behind the app's own middleware, saving through the models' hooks, refusing what this server
//! does not serve yet, over a fresh database holding the baseline schema (`ou-db-pg`'s
//! `testing::fresh_pool`, on `OU_TEST_PG_URL`). The tests that read what was ingested give it a
//! ClickHouse database of their own ([`RealServer::start_with_clickhouse`], on
//! `OU_TEST_CLICKHOUSE_URL`); the others give it none, and what needs one fails as it would. The
//! cache and its pub/sub are the app's in-process ones, as a single-node server runs (no Valkey).
//!
//! Nothing here answers in the server's place: a select the server refuses is refused, a route
//! it does not serve says so, and what the CLI writes is in the database for the test to read
//! back. Each request is recorded with the server's answer to it ([`RealServer::sent`]), so a
//! test can check what the CLI asked as well as what the server answered and kept.
//!
//! Without the datastores a server needs, it is not started and the test skips, unless
//! `OU_TEST_REQUIRE_SERVICES=1`.

use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use ou_app::{AppFiles, ServerInputs};
use ou_cli::prompt::{ScriptedPrompter, SharedPrompter};
use ou_cli::{run_cli, CliOutput, CliRuntime};
use ou_config::{AppConfig, EnvSource};
use ou_db_ch::ClickHouseClient;
use ou_http_kit::trusting_process_roots;
use ou_runtime::{RuntimeState, StartupGate};
use ou_testkit::{TestClickHouseDatabase, TestPgDatabase};
use serde_json::value::RawValue;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::HashMap;
use std::error::Error;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tempfile::TempDir;
use tokio::task::JoinHandle;

pub type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

/// `ENCRYPTION_SECRET` of the server: API keys are stored as their hash under it.
const SECRET: &str = concat!("cli-", "real-", "server-", "secret");

/// The release the server says it runs (`APP_VERSION`, what `/api/version` answers): the
/// CLI's own, as when both come from one release. A test of a CLI of another release sets
/// the runtime's `cli_version`.
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The project the API key belongs to.
pub const PROJECT_ID: &str = "b0000000-0000-4000-8000-0000000000c1";
/// The API key the CLI is given, as a person would paste it.
pub const API_KEY: &str = "5e000000-0000-4000-8000-0000000000c1";
/// The project's telemetry ingestion key, as a pipeline is given it.
pub const INGESTION_KEY: &str = "6e000000-0000-4000-8000-0000000000c1";
const INGESTION_KEY_ID: &str = "6f000000-0000-4000-8000-0000000000c1";
const API_KEY_ID: &str = "90000000-0000-4000-8000-0000000000c1";
/// The installation's master API key (Admin Dashboard > Settings > API Key), switched on.
pub const MASTER_API_KEY: &str = "4d000000-0000-4000-8000-0000000000c1";
/// The master admin the master API key acts as.
const MASTER_ADMIN_ID: &str = "4e000000-0000-4000-8000-0000000000c1";

/// The project's team, and the people in it.
pub const TEAM_ID: &str = "c0000000-0000-4000-8000-000000000001";
/// Ada, ada@example.com, a member of the team.
pub const ADA_ID: &str = "c1000000-0000-4000-8000-000000000001";
/// Bob, bob@example.com, a member of the team.
pub const BOB_ID: &str = "c1000000-0000-4000-8000-000000000002";
/// Ada's membership of the team.
pub const ADA_MEMBERSHIP: &str = "c2000000-0000-4000-8000-000000000001";
/// Bob's membership of the team.
pub const BOB_MEMBERSHIP: &str = "c2000000-0000-4000-8000-000000000002";

/// The project's incident states, top of the list first.
pub const INCIDENT_IDENTIFIED: &str = "a1000000-0000-4000-8000-000000000001";
pub const INCIDENT_ACKNOWLEDGED: &str = "a1000000-0000-4000-8000-000000000002";
pub const INCIDENT_MITIGATED: &str = "a1000000-0000-4000-8000-000000000003";
pub const INCIDENT_RESOLVED: &str = "a1000000-0000-4000-8000-000000000004";
/// The project's incident severity.
pub const INCIDENT_HIGH: &str = "a0000000-0000-4000-8000-000000000001";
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

/// A project with an API key that owns it and a telemetry ingestion key, a team of two people,
/// its incident, alert and scheduled maintenance states as a new project has them (with a state
/// of its own, Mitigated, after Acknowledged), and records in them; and the installation's
/// master API key, switched on, with the master admin it acts as.
fn seed_sql() -> String {
    format!(
        r#"
INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ('{PROJECT_ID}', 1, 'Acme', 'acme');

INSERT INTO "ApiKey" ("_id", "version", "projectId", "name", "slug", "expiresAt", "apiKey", "isEnabled") VALUES
  ('{API_KEY_ID}', 1, '{PROJECT_ID}', 'CLI tests', 'cli-tests', now() + interval '1 year',
   encode(sha256(convert_to('{SECRET}' || '{API_KEY}', 'UTF8')), 'hex'), true);

INSERT INTO "ApiKeyPermission" ("version", "apiKeyId", "projectId", "permission", "isBlockPermission") VALUES
  (1, '{API_KEY_ID}', '{PROJECT_ID}', 'ProjectOwner', false);

INSERT INTO "TelemetryIngestionKey" ("_id", "version", "projectId", "name", "secretKey", "secretKeyHash") VALUES
  ('{INGESTION_KEY_ID}', 1, '{PROJECT_ID}', 'CI', '{INGESTION_KEY}',
   encode(sha256(convert_to('{SECRET}' || '{INGESTION_KEY}', 'UTF8')), 'hex'));

INSERT INTO "User" ("_id", "version", "email", "slug", "name", "isEmailVerified", "isMasterAdmin") VALUES
  ('{ADA_ID}', 1, 'ada@example.com', 'ada', 'Ada', true, false),
  ('{BOB_ID}', 1, 'bob@example.com', 'bob', 'Bob', true, false),
  ('{MASTER_ADMIN_ID}', 1, 'admin@example.com', 'admin', 'Admin', true, true);

INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES
  ('{TEAM_ID}', 1, '{PROJECT_ID}', 'Operations', 'operations');

INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt") VALUES
  ('{ADA_MEMBERSHIP}', 1, '{PROJECT_ID}', '{TEAM_ID}', '{ADA_ID}', true, now() - interval '2 days'),
  ('{BOB_MEMBERSHIP}', 1, '{PROJECT_ID}', '{TEAM_ID}', '{BOB_ID}', true, now() - interval '1 day');

UPDATE "GlobalConfig" SET "isMasterApiKeyEnabled" = true, "masterApiKey" = '{MASTER_API_KEY}'
  WHERE "_id" = '00000000-0000-0000-0000-000000000000';

INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES
  ('{INCIDENT_HIGH}', 1, '{PROJECT_ID}', 'High', 'high', '#ff0000', 1);

INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState") VALUES
  ('{INCIDENT_IDENTIFIED}', 1, '{PROJECT_ID}', 'Identified', 'identified', '#ff0000', 1, true, false, false),
  ('{INCIDENT_ACKNOWLEDGED}', 1, '{PROJECT_ID}', 'Acknowledged', 'acknowledged', '#ffff00', 2, false, true, false),
  ('{INCIDENT_MITIGATED}', 1, '{PROJECT_ID}', 'Mitigated', 'mitigated', '#00ffff', 3, false, false, false),
  ('{INCIDENT_RESOLVED}', 1, '{PROJECT_ID}', 'Resolved', 'resolved', '#00ff00', 4, false, false, true);

INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix") VALUES
  ('{INCIDENT_1}', 1, '{PROJECT_ID}', 'Checkout is down', 'checkout-is-down', '{INCIDENT_IDENTIFIED}', '{INCIDENT_HIGH}', 1, 'INC-1'),
  ('{INCIDENT_2}', 1, '{PROJECT_ID}', 'Search is slow', 'search-is-slow', '{INCIDENT_MITIGATED}', '{INCIDENT_HIGH}', 2, 'INC-2'),
  ('{INCIDENT_3}', 1, '{PROJECT_ID}', 'Login failed', 'login-failed', '{INCIDENT_RESOLVED}', '{INCIDENT_HIGH}', 3, 'INC-3');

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

/// `text` with each `%XX` read as the byte it stands for, as a URL's user and password are.
fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = bytes
            .get(at + 1..at + 3)
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match (bytes[at], hex) {
            (b'%', Some(byte)) => {
                decoded.push(byte);
                at += 3;
            }
            (byte, _) => {
                decoded.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// `DATABASE_*` for the database at `url`, as the app reads them.
fn postgres_env(url: &str) -> TestResult<Vec<(String, String)>> {
    let url = url::Url::parse(url)?;
    Ok(vec![
        (
            "DATABASE_HOST".into(),
            url.host_str().unwrap_or_default().to_string(),
        ),
        (
            "DATABASE_PORT".into(),
            url.port().unwrap_or(5432).to_string(),
        ),
        ("DATABASE_USERNAME".into(), percent_decoded(url.username())),
        (
            "DATABASE_PASSWORD".into(),
            percent_decoded(url.password().unwrap_or_default()),
        ),
        (
            "DATABASE_NAME".into(),
            url.path().trim_start_matches('/').to_string(),
        ),
    ])
}

/// `CLICKHOUSE_*` for `db`, or, without one, for a port nothing listens on: a server whose
/// ClickHouse does not answer.
fn clickhouse_env(db: Option<&TestClickHouseDatabase>) -> TestResult<Vec<(String, String)>> {
    let Some(db) = db else {
        let closed = std::net::TcpListener::bind(("127.0.0.1", 0))?
            .local_addr()?
            .port();
        return Ok(vec![
            ("CLICKHOUSE_HOST".into(), "127.0.0.1".into()),
            ("CLICKHOUSE_PORT".into(), closed.to_string()),
            ("CLICKHOUSE_DATABASE".into(), "none".into()),
        ]);
    };
    let server = db.server();
    let url = url::Url::parse(&server.base_url)?;
    Ok(vec![
        (
            "CLICKHOUSE_HOST".into(),
            url.host_str().unwrap_or_default().to_string(),
        ),
        (
            "CLICKHOUSE_PORT".into(),
            url.port_or_known_default().unwrap_or(8123).to_string(),
        ),
        ("CLICKHOUSE_DATABASE".into(), db.database().to_string()),
        (
            "CLICKHOUSE_IS_HOST_HTTPS".into(),
            (url.scheme() == "https").to_string(),
        ),
        ("CLICKHOUSE_USER".into(), server.username.clone()),
        ("CLICKHOUSE_PASSWORD".into(), server.password.clone()),
    ])
}

/// A request the server was sent, as it arrived.
#[derive(Clone, Debug)]
pub struct Sent {
    pub method: String,
    /// Its path, without the query.
    pub path: String,
    /// Its `APIKey` header, if it had one.
    pub api_key: Option<String>,
    /// Its `x-oneuptime-token` header (a telemetry ingestion key), if it had one.
    pub token: Option<String>,
    /// Its body: the JSON it holds, else its text, or null when it had none.
    pub body: Value,
    /// The body of the server's answer to it, as the server wrote it.
    pub answer: String,
}

type Recorded = Arc<Mutex<Vec<Sent>>>;

/// The text of header `name`, if the request had it.
fn header_text(headers: &axum::http::HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned)
}

/// Hands `request` to the app as it came, then records it with the app's answer, which goes
/// back as it came.
async fn record(State(recorded): State<Recorded>, request: Request, next: Next) -> Response {
    let (parts, body) = request.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX)
        .await
        .unwrap_or_else(|_| Bytes::new());
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    let mut sent = Sent {
        method: parts.method.to_string(),
        path: parts.uri.path().to_string(),
        api_key: header_text(&parts.headers, "apikey"),
        token: header_text(&parts.headers, "x-oneuptime-token"),
        body,
        answer: String::new(),
    };
    let (answered, answer) = next
        .run(Request::from_parts(parts, Body::from(bytes)))
        .await
        .into_parts();
    let answer = axum::body::to_bytes(answer, usize::MAX)
        .await
        .unwrap_or_else(|_| Bytes::new());
    sent.answer = String::from_utf8_lossy(&answer).into_owned();
    recorded
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(sent);
    Response::from_parts(answered, Body::from(answer))
}

/// `JSON.stringify(JSON.parse(compact), null, 2)` of JSON written on one line, whose keys are
/// each written once and none an array index: the text it holds, with each key where it was
/// written. Written apart from the CLI's own printer, so that a test compares what the CLI
/// printed with what it was sent.
pub fn pretty_json(compact: &str) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    let mut in_string = false;
    let mut chars = compact.chars().peekable();
    let new_line = |out: &mut String, depth: usize| {
        out.push('\n');
        out.push_str(&"  ".repeat(depth));
    };
    while let Some(ch) = chars.next() {
        if in_string {
            out.push(ch);
            match ch {
                '\\' => out.extend(chars.next()),
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match ch {
            '"' => {
                in_string = true;
                out.push(ch);
            }
            '{' | '[' => {
                out.push(ch);
                let close = if ch == '{' { '}' } else { ']' };
                if chars.peek() == Some(&close) {
                    out.extend(chars.next());
                } else {
                    depth += 1;
                    new_line(&mut out, depth);
                }
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                new_line(&mut out, depth);
                out.push(ch);
            }
            ',' => {
                out.push(ch);
                new_line(&mut out, depth);
            }
            ':' => out.push_str(": "),
            ' ' | '\t' | '\n' | '\r' => {}
            _ => out.push(ch),
        }
    }
    out
}

/// The JSON text of `key` of the object `json` is, as it was written.
pub fn raw_field<'a>(json: &'a str, key: &str) -> TestResult<&'a str> {
    let fields: HashMap<String, &RawValue> = serde_json::borrowed_from_str(json)?;
    let field = fields
        .get(key)
        .copied()
        .ok_or_else(|| format!("no {key} in {json}"))?;
    Ok(field.get())
}

/// The JSON texts of the items of the list `json` is, as they were written.
pub fn raw_items(json: &str) -> TestResult<Vec<&str>> {
    let items: Vec<&RawValue> = serde_json::borrowed_from_str(json)?;
    Ok(items.into_iter().map(RawValue::get).collect())
}

/// The app the `oneuptime` binary serves, over a database of the test's own, on a local port.
pub struct RealServer {
    /// The database the server reads and writes, for the test to look into.
    pub pool: PgPool,
    /// Where the server answers: `http://127.0.0.1:<port>`.
    pub url: String,
    /// The home folder the CLI keeps its config in.
    pub home: TempDir,
    clickhouse: Option<ClickHouseClient>,
    recorded: Recorded,
    gate: StartupGate,
    _clickhouse_db: Option<TestClickHouseDatabase>,
    _files: TempDir,
    _wal: TempDir,
    _db: TestPgDatabase,
    _server: JoinHandle<()>,
}

impl Drop for RealServer {
    fn drop(&mut self) {
        self.gate.begin_shutdown();
        self._server.abort();
    }
}

impl RealServer {
    /// A fresh database with the seed rows, and the server over it, without ClickHouse;
    /// `None` to skip.
    pub async fn start() -> TestResult<Option<Self>> {
        Self::serve(None).await
    }

    /// The same, with a ClickHouse database of the test's own; `None` to skip.
    pub async fn start_with_clickhouse() -> TestResult<Option<Self>> {
        let Some(clickhouse) = ou_db_ch::testing::fresh_clickhouse().await? else {
            return Ok(None);
        };
        Self::serve(Some(clickhouse)).await
    }

    async fn serve(
        clickhouse: Option<(TestClickHouseDatabase, ClickHouseClient)>,
    ) -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        sqlx::raw_sql(sqlx::AssertSqlSafe(seed_sql()))
            .execute(&pool)
            .await?;
        let (clickhouse_db, clickhouse) = clickhouse.unzip();
        let files = tempfile::tempdir()?;
        let wal = tempfile::tempdir()?;
        let mut pairs = postgres_env(db.url())?;
        pairs.extend(clickhouse_env(clickhouse_db.as_ref())?);
        pairs.extend(
            [
                ("ENCRYPTION_SECRET", SECRET),
                ("APP_VERSION", SERVER_VERSION),
                ("ENABLED_FEATURES", "base-api,telemetry"),
                ("BLOB_STORE_BACKEND", "memory"),
                // A test's requests come one at a time: a few connections serve them, and
                // the tests running at once stay within the database's connections.
                ("DATABASE_MAX_OPEN_CONNECTIONS", "5"),
                // Give CI runners room for brief PostgreSQL checkpoint pauses while other
                // nextest workers clone template databases in parallel.
                ("DATABASE_CONNECTION_TIMEOUT_MS", "30000"),
                // The update check asks GitHub; no test does.
                ("DISABLE_UPDATE_CHECK", "true"),
            ]
            .map(|(name, value)| (name.to_string(), value.to_string())),
        );
        pairs.push(("TELEMETRY_WAL_DIR".into(), wal.path().display().to_string()));
        let env = EnvSource::from_pairs(pairs);
        let config = AppConfig::from_env(&env, None, None)?;
        // The binary opens the runtime's gate once it listens.
        let runtime = RuntimeState::new("api", "OneUptime", SERVER_VERSION, "test");
        let gate = runtime.gate().clone();
        gate.open();
        let app = ou_app::compose(ServerInputs {
            config: &config,
            env: &env,
            env_names: Vec::new(),
            runtime,
            files: AppFiles {
                root: files.path().to_path_buf(),
            },
            // The database holds the baseline already: there is nothing to migrate.
            boot_steps: Vec::new(),
            boot_policy: ou_app::BootPolicy {
                first_retry: Duration::from_millis(10),
                longest_retry: Duration::from_millis(100),
            },
            datastore_wait: Duration::from_secs(5),
            clickhouse_tables: Default::default(),
            health_interval: Duration::from_secs(5),
            enterprise: None,
            // Nothing to migrate, as above.
            migrations: None,
        })
        .await?;
        app.routes
            .mounted_within(Duration::from_secs(120))
            .await
            .ok_or("the server did not mount its routes in time")?;
        let recorded = Recorded::default();
        let router = app.router.layer(axum::middleware::from_fn_with_state(
            recorded.clone(),
            record,
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let server = Self {
            pool,
            url,
            home: tempfile::tempdir()?,
            clickhouse,
            recorded,
            gate,
            _clickhouse_db: clickhouse_db,
            _files: files,
            _wal: wal,
            _db: db,
            _server: tokio::spawn(async move {
                let _ = axum::serve(listener, router).await;
            }),
        };
        tokio::time::timeout(Duration::from_secs(120), server.has_opened()).await??;
        Ok(Some(server))
    }

    /// Waits until the boot has opened the routes, a moment after it has mounted them.
    async fn has_opened(&self) -> TestResult {
        let ready = "/status/ready";
        while self
            .ask(reqwest::Method::GET, ready, API_KEY, None)
            .await?
            .0
            == 503
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        self.forget_sent();
        Ok(())
    }

    /// The ClickHouse database the server writes what it ingests to, for the test to read.
    pub fn clickhouse(&self) -> TestResult<&ClickHouseClient> {
        self.clickhouse
            .as_ref()
            .ok_or_else(|| "this server has no ClickHouse: start it with one".into())
    }

    /// The requests the server was sent so far, in the order they arrived.
    pub fn sent(&self) -> Vec<Sent> {
        self.recorded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The bodies of the `method` requests to `path` the server was sent, in order.
    pub fn bodies(&self, method: &str, path: &str) -> Vec<Value> {
        self.sent()
            .into_iter()
            .filter(|sent| sent.method == method && sent.path == path)
            .map(|sent| sent.body)
            .collect()
    }

    /// What the server answered each `method` request to `path` it was sent, in order, as it
    /// wrote it.
    pub fn answers(&self, method: &str, path: &str) -> Vec<String> {
        self.sent()
            .into_iter()
            .filter(|sent| sent.method == method && sent.path == path)
            .map(|sent| sent.answer)
            .collect()
    }

    /// Forgets the requests recorded so far.
    pub fn forget_sent(&self) {
        self.recorded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// Asks the server itself: `method path` with `body`, as `api_key`, and what it answered,
    /// its status and its body (JSON, else its text).
    pub async fn ask(
        &self,
        method: reqwest::Method,
        path: &str,
        api_key: &str,
        body: Option<Value>,
    ) -> TestResult<(u16, Value)> {
        let mut request = trusting_process_roots(reqwest::Client::builder())
            .build()?
            .request(method, format!("{}{path}", self.url))
            .header("APIKey", api_key);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await?;
        let status = response.status().as_u16();
        let text = response.text().await?;
        let body = serde_json::from_str(&text).unwrap_or(Value::String(text));
        Ok((status, body))
    }

    /// Runs `oneuptime <args>` against the server with the project's API key, as a script
    /// does: standard output is not a terminal.
    pub async fn cli(&self, args: &[&str]) -> CliOutput {
        let mut line: Vec<&str> = args.to_vec();
        line.extend(["--url", &self.url, "--api-key", API_KEY]);
        self.cli_with(&line, &self.runtime()).await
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
        self.runtime_with(&[])
    }

    /// The CLI's runtime with `vars` in its environment too.
    pub fn runtime_with(&self, vars: &[(&str, &str)]) -> CliRuntime {
        let mut pairs = vec![("HOME".to_string(), self.home.path().display().to_string())];
        pairs.extend(
            vars.iter()
                .map(|(name, value)| ((*name).to_string(), (*value).to_string())),
        );
        CliRuntime::from_process(EnvSource::from_pairs(pairs), false)
    }

    /// Runs `sql` on the server's database: rows a test needs besides the seed.
    pub async fn run_sql(&self, sql: &str) -> TestResult {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_string()))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Adds API key `key` to the project, with `permissions` alone.
    pub async fn add_api_key(&self, key: &str, permissions: &[&str]) -> TestResult {
        let permissions = permissions
            .iter()
            .map(|permission| format!("'{permission}'"))
            .collect::<Vec<_>>()
            .join(", ");
        self.run_sql(&format!(
            r#"WITH key AS (
  INSERT INTO "ApiKey" ("_id", "version", "projectId", "name", "slug", "expiresAt", "apiKey", "isEnabled")
  VALUES (gen_random_uuid(), 1, '{PROJECT_ID}', 'Key {key}', 'key-{key}', now() + interval '1 year',
          encode(sha256(convert_to('{SECRET}' || '{key}', 'UTF8')), 'hex'), true)
  RETURNING "_id"
)
INSERT INTO "ApiKeyPermission" ("version", "apiKeyId", "projectId", "permission", "isBlockPermission")
SELECT 1, key."_id", '{PROJECT_ID}', permission, false
FROM key, unnest(ARRAY[{permissions}]::text[]) AS permission;"#
        ))
        .await
    }

    /// The runtime of a pipeline: the project's telemetry ingestion key in its environment.
    pub fn pipeline(&self) -> CliRuntime {
        self.runtime_with(&[("ONEUPTIME_TELEMETRY_INGESTION_KEY", INGESTION_KEY)])
    }

    /// Runs `oneuptime <args>` against the server as API key `api_key`.
    pub async fn cli_as(&self, api_key: &str, args: &[&str]) -> CliOutput {
        let mut line: Vec<&str> = args.to_vec();
        line.extend(["--url", &self.url, "--api-key", api_key]);
        self.cli_with(&line, &self.runtime()).await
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
