//! A server that starts while PostgreSQL is there and ClickHouse and Valkey are not (#17777).
//!
//! Checks are judged, incidents page people and go on to their next level, and acknowledgements
//! are taken. Once ClickHouse answers, its tables are made, and hold what was sent meanwhile.

#![cfg(unix)]

use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use hyper_util::rt::TokioIo;
use ou_testkit::{
    or_skip, service_url, LateServer, TestClickHouseDatabase, TestMailServer, VALKEY_URL_VAR,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::future::Future;
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use url::Url;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

const ENCRYPTION_SECRET: &str = concat!("postgresql-alone-", "encryption-0123456789");
const CLUSTER_KEY: &str = concat!("postgresql-alone-", "cluster-0123456789");

/// The project, and what the test names of it.
const PROJECT: &str = "10000000-0000-4000-8000-000000000001";
const OFFLINE: &str = "20000000-0000-4000-8000-000000000001";
const ACKNOWLEDGED: &str = "30000000-0000-4000-8000-000000000001";
const SEVERITY: &str = "40000000-0000-4000-8000-000000000001";
const POLICY: &str = "50000000-0000-4000-8000-000000000001";
const TEAM: &str = "60000000-0000-4000-8000-000000000001";
const PHONE: &str = "70000000-0000-4000-8000-000000000001";

/// Its API key, its telemetry ingestion key and the key of its monitor's address.
const API_KEY: &str = "80000000-0000-4000-8000-000000000001";
const INGESTION_KEY: &str = "80000000-0000-4000-8000-000000000002";
const MONITOR_KEY: &str = "80000000-0000-4000-8000-000000000003";

/// How soon anything the server does has happened.
const SOON: Duration = Duration::from_secs(120);

/// The scheduled job that pages the next level of an incident nobody acknowledged.
const NEXT_LEVELS: &str = "OnCallDutyPolicyExecutionLog:ExecutePendingExecutions";

/// What `ask` answers, asked again until it is something.
async fn once<T, F: Future<Output = TestResult<Option<T>>>>(
    what: &str,
    mut ask: impl FnMut() -> F,
) -> TestResult<T> {
    let deadline = Instant::now() + SOON;
    loop {
        if let Some(answer) = ask().await? {
            return Ok(answer);
        }
        if Instant::now() > deadline {
            return Err(format!("{what} did not happen within {} s", SOON.as_secs()).into());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// The server's own program, as a container runs it.
struct Server {
    process: Child,
    port: u16,
    log: Arc<Mutex<String>>,
}

impl Server {
    fn start(settings: &[(&str, String)]) -> TestResult<Self> {
        let free = std::net::TcpListener::bind("127.0.0.1:0")?;
        let port = free.local_addr()?.port();
        drop(free);
        let mut process = Command::new(env!("CARGO_BIN_EXE_oneuptime"))
            .args(["--role", "all", "--port", &port.to_string()])
            .envs(settings.iter().map(|(name, value)| (*name, value)))
            // The whole server's futures, in a build without optimizations.
            .env("RUST_MIN_STACK", (16 * 1024 * 1024).to_string())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let said = process.stdout.take().ok_or("no standard output")?;
        let log = Arc::<Mutex<String>>::default();
        let kept = Arc::clone(&log);
        tokio::spawn(async move {
            let mut lines = BufReader::new(said).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                println!("{line}");
                let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
                kept.push_str(&line);
                kept.push('\n');
            }
        });
        Ok(Self { process, port, log })
    }

    fn has_said(&self, words: &str) -> bool {
        self.log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(words)
    }

    /// `GET path`, or `POST path` with a body: the status and what is said with it.
    async fn ask(
        &self,
        path: &str,
        key: (&str, &str),
        body: Option<&Value>,
    ) -> TestResult<(u16, Value)> {
        let stream = TcpStream::connect(("127.0.0.1", self.port)).await?;
        let (mut sender, connection) =
            hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
        let connection = tokio::spawn(connection);
        let request = Request::builder()
            .method(if body.is_some() { "POST" } else { "GET" })
            .uri(path)
            .header("host", "127.0.0.1")
            .header("content-type", "application/json")
            .header(key.0, key.1)
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))?;
        let answer = sender.send_request(request).await?;
        let status = answer.status().as_u16();
        let said = answer.into_body().collect().await?.to_bytes();
        connection.abort();
        Ok((status, serde_json::from_slice(&said).unwrap_or_default()))
    }

    /// What `/status/ready` says, when it says that the server is ready.
    async fn ready(&self) -> Option<Value> {
        let answer = self.ask("/status/ready", ("accept", "*/*"), None).await;
        answer
            .ok()
            .filter(|(status, _)| *status == 200)
            .map(|(_, said)| said)
    }

    /// The server is ready, and says that it goes on without ClickHouse and Valkey.
    async fn is_ready_without_them(&self) -> TestResult {
        let said = once("a server that is ready", || async {
            Ok(self.ready().await)
        })
        .await?;
        let without: Vec<&str> = said["degraded"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(without.len(), 2, "{said}");
        for (name, says) in ["ClickHouse", "Valkey"].iter().zip(without) {
            assert!(
                says.starts_with(&format!("{name} does not answer")),
                "{says}"
            );
            assert!(
                says.ends_with("Checks, incidents and paging go on without it."),
                "{says}"
            );
        }
        for words in [
            "OneUptime starts without ClickHouse. Checks, incidents and paging go on",
            "Valkey does not answer, and OneUptime goes on without it",
        ] {
            once(words, || async { Ok(self.has_said(words).then_some(())) }).await?;
        }
        Ok(())
    }

    /// Stops it as Docker and Kubernetes do.
    async fn stop(mut self) -> TestResult {
        let id = self.process.id().ok_or("it has ended")?.to_string();
        let told = Command::new("kill").args(["-TERM", &id]).status().await?;
        assert!(told.success());
        let ended = tokio::time::timeout(SOON, self.process.wait()).await??;
        assert!(ended.success(), "{ended}");
        Ok(())
    }
}

/// The settings of a server on the database at `url`, but for its ClickHouse and its Valkey.
fn settings(
    url: &str,
    mail: &TestMailServer,
    files: &std::path::Path,
) -> TestResult<Vec<(&'static str, String)>> {
    let url = Url::parse(url)?;
    let files = files.display();
    Ok(vec![
        (
            "DATABASE_HOST",
            url.host_str().unwrap_or_default().to_string(),
        ),
        ("DATABASE_PORT", url.port().unwrap_or(5432).to_string()),
        ("DATABASE_USERNAME", url.username().to_string()),
        (
            "DATABASE_PASSWORD",
            url.password().unwrap_or_default().to_string(),
        ),
        (
            "DATABASE_NAME",
            url.path().trim_start_matches('/').to_string(),
        ),
        ("DATABASE_MAX_OPEN_CONNECTIONS", "10".to_string()),
        // ClickHouse has what is left of it.
        ("DATASTORE_BOOT_WAIT_TIMEOUT_MS", "8000".to_string()),
        ("ENCRYPTION_SECRET", ENCRYPTION_SECRET.to_string()),
        ("ONEUPTIME_SECRET", CLUSTER_KEY.to_string()),
        (
            "ENABLED_FEATURES",
            "identity,notification,base-api,workers,telemetry".to_string(),
        ),
        ("ONEUPTIME_FILES_ROOT", format!("{files}/image")),
        ("TELEMETRY_WAL_DIR", format!("{files}/wal")),
        ("BLOB_STORE_BACKEND", "memory".to_string()),
        ("DISABLE_UPDATE_CHECK", "true".to_string()),
        ("BIND_HOST", "127.0.0.1".to_string()),
        ("OPENTELEMETRY_PROMETHEUS_PORT", "off".to_string()),
        ("OTLP_GRPC_PORT", "off".to_string()),
        ("MQTT_INGEST_ENABLED", "false".to_string()),
        ("GLOBAL_EMAIL_SERVER_TYPE", "smtp".to_string()),
        ("GLOBAL_EMAIL_FROM_EMAIL", "alerts@example.com".to_string()),
        ("GLOBAL_EMAIL_FROM_NAME", "OneUptime".to_string()),
        ("GLOBAL_EMAIL_SMTP_HOST", "127.0.0.1".to_string()),
        ("GLOBAL_EMAIL_SMTP_PORT", mail.port().to_string()),
        ("GLOBAL_EMAIL_SMTP_REQUIRE_TLS", "false".to_string()),
        ("GLOBAL_EMAIL_SMTP_AUTH_TYPE", "none".to_string()),
    ])
}

/// A project whose monitor opens an incident when it is sent that a host is down. It pages Ada,
/// and Bob five minutes later.
async fn seed(db: &PgPool) -> TestResult {
    let hash = |key: &str| ou_crypto::legacy_hash_bare(key, ENCRYPTION_SECRET);
    let sealed = |key: &str| ou_crypto::encrypt(key, ENCRYPTION_SECRET);
    let mut sql = format!(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ('{PROJECT}', 1, 'Shop', 'shop');
           INSERT INTO "ApiKey" ("_id", "version", "projectId", "name", "slug", "expiresAt", "apiKey", "isEnabled")
           VALUES ('{PHONE}', 1, '{PROJECT}', 'Phone', 'phone', now() + INTERVAL '1 year', '{}', true);
           INSERT INTO "ApiKeyPermission" ("version", "apiKeyId", "projectId", "permission", "isBlockPermission")
           VALUES (1, '{PHONE}', '{PROJECT}', 'ProjectOwner', false);
           INSERT INTO "TelemetryIngestionKey" ("version", "projectId", "name", "secretKey", "secretKeyHash", "keyType", "isEnabled")
           VALUES (1, '{PROJECT}', 'Servers', '{}', '{}', 'Server', true);
           INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState")
           VALUES (gen_random_uuid(), 1, '{PROJECT}', 'Operational', 'operational', '#22c55e', 1, true, false),
                  ('{OFFLINE}', 1, '{PROJECT}', 'Offline', 'offline', '#ef4444', 2, false, true);
           INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
           VALUES (gen_random_uuid(), 1, '{PROJECT}', 'Created', 'created', '#ef4444', 1, true, false, false),
                  ('{ACKNOWLEDGED}', 1, '{PROJECT}', 'Acknowledged', 'acknowledged', '#f59e0b', 2, false, true, false),
                  (gen_random_uuid(), 1, '{PROJECT}', 'Resolved', 'resolved', '#22c55e', 3, false, false, true);
           INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ('{SEVERITY}', 1, '{PROJECT}', 'Critical', 'critical', '#ef4444', 1);
           INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{POLICY}', 1, '{PROJECT}', 'Checkout', 'checkout');
           INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{TEAM}', 1, '{PROJECT}', 'SRE', 'sre');"#,
        hash(API_KEY),
        sealed(INGESTION_KEY),
        hash(INGESTION_KEY),
    );
    for (order, person) in (1..).zip(["Ada", "Bob"]) {
        let [user, email, level] =
            ["a", "b", "c"].map(|kind| format!("{kind}0000000-0000-4000-8000-00000000000{order}"));
        sql.push_str(&format!(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
               VALUES ('{user}', 1, '{person}', '{person}@example.com', '{person}');
               INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES (1, '{PROJECT}', '{TEAM}', '{user}', true);
               INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "verificationCode", "isVerified")
               VALUES ('{email}', 1, '{PROJECT}', '{user}', '{person}@oncall.example.com', '123456', true);
               INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType", "incidentSeverityId", "userEmailId", "notifyAfterMinutes", "isOptOut")
               VALUES (1, '{PROJECT}', '{user}', 'When incident on-call policy is executed', '{SEVERITY}', '{email}', 0, false);
               INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes")
               VALUES ('{level}', 1, '{PROJECT}', '{POLICY}', 'Level {order}', {order}, 5);
               INSERT INTO "OnCallDutyPolicyEscalationRuleUser" ("version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId")
               VALUES (1, '{PROJECT}', '{POLICY}', '{level}', '{user}');"#
        ));
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(db).await?;
    let steps = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{
            "_type": "MonitorStep",
            "value": { "id": "step", "monitorCriteria": {
                "_type": "MonitorCriteria",
                "value": { "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "down",
                        "name": "Down",
                        "filterCondition": "All",
                        "filters": [
                            { "checkOn": "Request Body", "filterType": "Contains", "value": "down" },
                        ],
                        "changeMonitorStatus": true,
                        "monitorStatusId": OFFLINE,
                        "createIncidents": true,
                        "incidents": [{
                            "id": "opened",
                            "title": "{{requestBody.host}} is down",
                            "description": "",
                            "incidentSeverityId": SEVERITY,
                            "onCallPolicyIds": [POLICY],
                        }],
                    },
                }] },
            } },
        }] },
    });
    sqlx::query(
        r#"INSERT INTO "Monitor" ("version", "projectId", "name", "slug", "monitorType", "monitorSteps",
               "incomingRequestSecretKey", "incomingRequestSecretKeyHash", "currentMonitorStatusId")
           SELECT 1, "projectId", 'Hosts', 'hosts', 'Incoming Request', $2, $3, $4, "_id"
           FROM "MonitorStatus" WHERE "projectId" = $1::uuid AND "isOperationalState""#,
    )
    .bind(PROJECT)
    .bind(&steps)
    .bind(sealed(MONITOR_KEY))
    .bind(hash(MONITOR_KEY))
    .execute(db)
    .await?;
    Ok(())
}

/// Who was paged about the incident, in that order.
async fn paged(db: &PgPool, incident: &str) -> TestResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        r#"SELECT person."name" FROM "UserOnCallLogTimeline" sent
           JOIN "User" person ON person."_id" = sent."userId"
           WHERE sent."triggeredByIncidentId" = $1::uuid AND sent."status" = 'Sent'
           ORDER BY sent."createdAt""#,
    )
    .bind(incident)
    .fetch_all(db)
    .await?)
}

async fn paged_are(db: &PgPool, incident: &str, people: &[&str]) -> TestResult<Option<()>> {
    Ok((paged(db, incident).await? == people).then_some(()))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_checks_and_pages_with_postgresql_alone() -> TestResult {
    let (pg, db) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = or_skip!(TestClickHouseDatabase::reserve()?);
    let real_valkey = Url::parse(&or_skip!(service_url(VALKEY_URL_VAR)?))?;
    let real_clickhouse = Url::parse(&tables.server().base_url)?;
    ou_db_pg::run_release_migrations(&db).await?;
    seed(&db).await?;
    let mail = TestMailServer::start().await?;
    let (clickhouse, valkey) = (LateServer::new()?, LateServer::new()?);
    let files = tempfile::tempdir()?;
    let mut settings = settings(pg.url(), &mail, files.path())?;
    settings.extend([
        ("CLICKHOUSE_HOST", "127.0.0.1".to_string()),
        ("CLICKHOUSE_PORT", clickhouse.port().to_string()),
        ("CLICKHOUSE_USER", tables.server().username.clone()),
        ("CLICKHOUSE_PASSWORD", tables.server().password.clone()),
        ("CLICKHOUSE_DATABASE", tables.database().to_string()),
        ("VALKEY_HOST", "127.0.0.1".to_string()),
        ("VALKEY_PORT", valkey.port().to_string()),
        (
            "VALKEY_PASSWORD",
            real_valkey.password().unwrap_or_default().to_string(),
        ),
    ]);

    // A check opens an incident, which pages Ada.
    let first = Server::start(&settings)?;
    first.is_ready_without_them().await?;
    let down = json!({ "host": "web-1", "status": "down" });
    let path = format!("/incoming-request/{MONITOR_KEY}");
    let (status, said) = first.ask(&path, ("accept", "*/*"), Some(&down)).await?;
    assert_eq!(status, 200, "{said}");
    let incident: String = once("the incident", || async {
        let opened = sqlx::query_scalar(
            r#"SELECT "_id"::text FROM "Incident" WHERE "title" = 'web-1 is down'"#,
        );
        Ok(opened.fetch_optional(&db).await?)
    })
    .await?;
    once("the page of Ada", || paged_are(&db, &incident, &["Ada"])).await?;

    // The next server finds it open, six minutes later, and pages Bob.
    first.stop().await?;
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "lastEscalationRuleExecutedAt" = now() - INTERVAL '6 minutes'"#,
    )
    .execute(&db)
    .await?;
    let second = Server::start(&settings)?;
    second.is_ready_without_them().await?;
    once("the page of Bob", || async {
        // Its job runs every minute: now.
        sqlx::query(
            r#"UPDATE "ou_jobs" SET "available_at" = now()
               WHERE "payload"->>'jobName' = $1 AND "status" = 'queued'"#,
        )
        .bind(NEXT_LEVELS)
        .execute(&db)
        .await?;
        paged_are(&db, &incident, &["Ada", "Bob"]).await
    })
    .await?;

    // Bob acknowledges it.
    let acknowledges = json!({ "data": {
        "incidentId": incident,
        "incidentStateId": ACKNOWLEDGED,
    }});
    let (path, key) = ("/api/incident-state-timeline", ("apikey", API_KEY));
    let (status, said) = second.ask(path, key, Some(&acknowledges)).await?;
    assert_eq!(status, 200, "{said}");
    let state: String = sqlx::query_scalar(
        r#"SELECT "currentIncidentStateId"::text FROM "Incident" WHERE "_id" = $1::uuid"#,
    )
    .bind(&incident)
    .fetch_one(&db)
    .await?;
    assert_eq!(state, ACKNOWLEDGED);

    // What is sent meanwhile is kept, or the sender is told to send it again.
    let log = json!({ "resourceLogs": [{ "scopeLogs": [{ "logRecords": [
        { "body": { "stringValue": "sent while ClickHouse was away" } },
    ] }] }] });
    let (path, key) = ("/otlp/v1/logs", ("x-oneuptime-token", INGESTION_KEY));
    let (sent, said) = second.ask(path, key, Some(&log)).await?;
    assert!([200, 503].contains(&sent), "{sent} {said}");

    // They are there: nothing has to be started again.
    let address = |url: &Url| {
        let port = url.port_or_known_default().unwrap_or(6379);
        format!("{}:{port}", url.host_str().unwrap_or_default())
    };
    clickhouse.arrives(address(&real_clickhouse))?;
    valkey.arrives(address(&real_valkey))?;
    once("a server that goes on without nothing", || async {
        let said = second.ready().await;
        Ok(said.filter(|said| said.get("degraded").is_none()))
    })
    .await?;
    if sent == 503 {
        let (status, said) = second.ask(path, key, Some(&log)).await?;
        assert_eq!(status, 200, "{said}");
    }
    let select = format!(
        "SELECT count() FROM `{}`.LogItemV3 WHERE body = 'sent while ClickHouse was away'",
        tables.database()
    );
    once("the log in ClickHouse", || async {
        let stored = tables.server().execute(&select).await?;
        Ok((stored.trim() == "1").then_some(()))
    })
    .await?;

    assert_eq!(paged(&db, &incident).await?, ["Ada", "Bob"]);
    assert_eq!(mail.people(), ["Ada", "Bob"], "nobody is paged twice");
    second.stop().await?;
    db.close().await;
    Ok(())
}
