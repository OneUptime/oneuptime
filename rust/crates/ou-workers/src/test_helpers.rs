//! Shared test helpers for `ou-workers` unit tests (`#[cfg(test)]`).

use crate::executors::support::ExecutorDeps;
use async_trait::async_trait;
use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::Response;
use axum::Router;
use ou_cache::{CacheError, LocalCacheBackend};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig, ClickHouseError};
use ou_db_pg::{find_column, find_table, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, EmailServerType, SendGridConfig, ServerEmailEnvironmentReading,
    ServerEmailSettings,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::future::{ready, Future};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, TcpSocket};
use tokio::sync::Mutex as TokioMutex;
use uuid::Uuid;

/// Seeds a row into `table` using `json_populate_record`, filling `_id`,
/// `version`, `projectId`, and `slug` automatically when the table has them.
pub(crate) async fn seed_row(
    pool: &PgPool,
    project: &str,
    table: &str,
    value: Value,
) -> Result<String, sqlx::Error> {
    let descriptor = find_table(table);
    let has = |column: &str| {
        descriptor.is_some_and(|descriptor| find_column(descriptor, column).is_some())
    };
    let mut row = value.as_object().cloned().unwrap_or_default();
    let mut id = String::new();
    if has("_id") {
        id = row
            .entry("_id")
            .or_insert_with(|| json!(Uuid::new_v4().to_string()))
            .as_str()
            .unwrap_or_default()
            .to_string();
        row.entry("version").or_insert(json!(1));
    }
    if has("projectId") {
        row.entry("projectId").or_insert(json!(project));
    }
    if has("slug") && !row.contains_key("slug") {
        let name = row.get("name").and_then(Value::as_str).unwrap_or("row");
        let slug = format!(
            "{}-{}",
            name.to_lowercase().replace(' ', "-"),
            Uuid::new_v4().simple()
        );
        row.insert("slug".to_string(), json!(slug));
    }
    let columns: Vec<String> = row.keys().map(|column| format!("\"{column}\"")).collect();
    let columns = columns.join(", ");
    let sql = format!(
        r#"INSERT INTO "{table}" ({columns})
           SELECT {columns} FROM json_populate_record(NULL::"{table}", $1::json)"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(Value::Object(row))
        .execute(pool)
        .await?;
    Ok(id)
}

/// Somebody with the verified address `{name}@example.com`, on a team of their own that holds
/// `permissions`, each for all the project unless it is limited to the label beside it.
pub(crate) async fn seed_person(
    pool: &PgPool,
    project: &str,
    name: &str,
    permissions: &[(Value, Option<&str>)],
) -> Result<String, sqlx::Error> {
    let email = format!("{name}@example.com");
    let person = json!({ "name": name, "email": email });
    let person = seed_row(pool, project, "User", person).await?;
    let address = json!({
        "userId": person, "email": email, "isVerified": true, "verificationCode": "123456",
    });
    seed_row(pool, project, "UserEmail", address).await?;
    let team = seed_row(pool, project, "Team", json!({ "name": name })).await?;
    let member = json!({ "teamId": team, "userId": person, "hasAcceptedInvitation": true });
    seed_row(pool, project, "TeamMember", member).await?;
    for (permission, label) in permissions {
        let mut permission = permission.clone();
        permission["teamId"] = json!(team);
        let held = seed_row(pool, project, "TeamPermission", permission).await?;
        if let Some(label) = label {
            let limit = json!({ "teamPermissionId": held, "labelId": label });
            seed_row(pool, project, "TeamPermissionLabel", limit).await?;
        }
    }
    Ok(person)
}

/// An email to this address ends on an error in OneUptime's own code.
pub(crate) const PANICS: &str = "panics@example.com";

/// Capturing mail transport that records `(to, subject, html)` in memory.
#[derive(Debug, Default)]
pub(crate) struct CaptureMailTransport {
    pub(crate) sent: Arc<TokioMutex<Vec<(String, String, String)>>>,
    pub(crate) fail: bool,
}

#[async_trait]
impl MailTransport for CaptureMailTransport {
    fn provider_name(&self) -> &'static str {
        "worker-test-capture"
    }

    async fn send_mail(&self, msg: &EmailMessage) -> Result<Option<String>, EmailError> {
        if self.fail {
            return Err(EmailError::Validation("simulated send failure".to_string()));
        }
        assert_ne!(msg.to, PANICS, "no such sum");
        self.sent
            .lock()
            .await
            .push((msg.to.clone(), msg.subject.clone(), msg.html.clone()));
        Ok(Some("captured-msg-id".to_string()))
    }
}

/// [`MailTransports`] factory returning [`CaptureMailTransport`].
#[derive(Debug, Default)]
pub(crate) struct CaptureMailTransports {
    pub(crate) sent: Arc<TokioMutex<Vec<(String, String, String)>>>,
    pub(crate) fail: bool,
}

#[async_trait]
impl MailTransports for CaptureMailTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(CaptureMailTransport {
            sent: Arc::clone(&self.sent),
            fail: self.fail,
        }))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(CaptureMailTransport {
            sent: Arc::clone(&self.sent),
            fail: self.fail,
        })
    }
}

pub(crate) type CapturedEmails = Arc<TokioMutex<Vec<(String, String, String)>>>;

/// Builds a SendGrid-configured [`MailService`] backed by [`CaptureMailTransports`].
pub(crate) fn capture_mail_service(
    pool: &PgPool,
    fail: bool,
) -> (Arc<MailService>, CapturedEmails) {
    let sent = Arc::new(TokioMutex::new(Vec::new()));
    let transports = CaptureMailTransports {
        sent: Arc::clone(&sent),
        fail,
    };
    (mail_service_over(pool, Arc::new(transports)), sent)
}

/// A SendGrid-configured [`MailService`] that hands its emails to `transports`.
pub(crate) fn mail_service_over(
    pool: &PgPool,
    transports: Arc<dyn MailTransports>,
) -> Arc<MailService> {
    let pg = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(pg)),
        transports,
        ServerEmailEnvironmentReading {
            is_set: true,
            server_type: Some(EmailServerType::Sendgrid),
            settings: Some(ServerEmailSettings {
                email_server_type: Some("Sendgrid".to_string()),
                sendgrid_api_key: Some("SG.worker-test".to_string()),
                sendgrid_from_email: Some("alerts@oneuptime.test".to_string()),
                sendgrid_from_name: Some("OneUptime".to_string()),
                ..ServerEmailSettings::default()
            }),
            problems: Vec::new(),
            ignored: Vec::new(),
        },
        EmailRenderSettings::default(),
        "https://oneuptime.test".to_string(),
    ))
}

/// Returns a lazy unreachable PostgreSQL pool with a fast acquire timeout.
pub(crate) fn unreachable_pg_pool() -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(150))
        .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")
}

/// Returns an unreachable ClickHouse client with a short request timeout.
pub(crate) fn unreachable_ch_client() -> Result<ClickHouseClient, ClickHouseError> {
    let mut cfg = ClickHouseConfig::new("http://127.0.0.1:1");
    cfg.request_timeout = Duration::from_millis(250);
    ClickHouseClient::new(cfg)
}

/// A ClickHouse cluster of three replicas, each with a disk of 100 GB of which `free` GB are free:
/// none while the replica does not answer. The first of them is the server asked.
pub(crate) async fn clickhouse_cluster(
    free: [Option<u64>; 3],
) -> Result<ClickHouseClient, Box<dyn std::error::Error>> {
    let answer = move |uri: Uri, sql: String| async move {
        let host = |number: usize| format!("clickhouse-{number}");
        let disk = |(number, free): (usize, &Option<u64>)| {
            let free = (*free)? * 1_000_000_000;
            Some(json!({
                "shard_num": number + 1, "host": host(number), "disk_name": "default",
                "path": "/var/lib/clickhouse/", "free_space": free, "unreserved_space": free,
                "total_space": 100_000_000_000_u64, "is_local_writable": 1,
            }))
        };
        let mut rows: Vec<Value> = free.iter().enumerate().filter_map(disk).collect();
        let skips = uri
            .query()
            .is_some_and(|query| query.contains("skip_unavailable_shards=1"));
        if sql.contains("system.clusters") {
            let hosts = (0..free.len()).map(|number| json!({ "host_name": host(number) }));
            rows = hosts.collect();
        } else if !sql.contains("system.disks") {
            rows.clear();
        } else if !sql.contains("clusterAllReplicas(") {
            rows.truncate(1);
        } else if rows.len() < free.len() && !skips {
            let refused = "Code: 279. DB::NetException: All connection tries failed.";
            return (StatusCode::INTERNAL_SERVER_ERROR, refused.to_string());
        }
        let lines = rows.iter().map(|row| format!("{row}\n")).collect();
        (StatusCode::OK, lines)
    };
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, Router::new().fallback(answer)).await;
    });
    Ok(ClickHouseClient::new(ClickHouseConfig::new(url))?)
}

/// The server has been up for a while: the jobs that look for what went silent ran a minute ago
/// too. In the first minutes after a downtime they call nothing offline.
pub(crate) async fn has_been_up(deps: &ExecutorDeps) -> Result<(), CacheError> {
    for job in ["probe-connection-status", "runner-connection-status"] {
        let ran = format!("{job}-ticked-recently");
        let minute = Duration::from_secs(60);
        deps.cache.set(&ran, "1".to_string(), minute).await?;
    }
    Ok(())
}

/// Builds an [`ExecutorDeps`] backed by `pool`, a fresh `PgService`, and an in-memory cache.
pub(crate) fn test_deps(pool: PgPool) -> ExecutorDeps {
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let cache = Arc::new(LocalCacheBackend::new(4096));
    ExecutorDeps::new(pool, service, cache)
}

/// One request to an [`Endpoint`], and what it was answered.
#[derive(Debug, Clone)]
pub(crate) struct Asked {
    pub(crate) path: String,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Value,
    pub(crate) at: Instant,
    pub(crate) status: StatusCode,
}

/// A server of the test's own at `http://127.0.0.1:12345`, which keeps what it is asked.
#[derive(Debug, Clone)]
pub(crate) struct Endpoint {
    pub(crate) url: String,
    asked: Arc<Mutex<Vec<Asked>>>,
}

impl Endpoint {
    /// Answers a request as `answer` says for its path and how many asked for this path before.
    pub(crate) async fn answering(
        answer: impl Fn(&str, usize) -> Response + Clone + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        Ok(Self::at(url, ready(Ok(listener)), answer))
    }

    /// The same, but it refuses every connection until `away` has gone by.
    pub(crate) fn starting_for(
        away: Duration,
        answer: impl Fn(&str, usize) -> Response + Clone + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let socket = TcpSocket::new_v4()?;
        socket.bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
        let url = format!("http://{}", socket.local_addr()?);
        let listener = async move {
            tokio::time::sleep(away).await;
            socket.listen(16)
        };
        Ok(Self::at(url, listener, answer))
    }

    fn at(
        url: String,
        listener: impl Future<Output = std::io::Result<TcpListener>> + Send + 'static,
        answer: impl Fn(&str, usize) -> Response + Clone + Send + Sync + 'static,
    ) -> Self {
        let asked: Arc<Mutex<Vec<Asked>>> = Arc::default();
        let keep = {
            let asked = Arc::clone(&asked);
            move |uri: Uri, headers: HeaderMap, body: Bytes| async move {
                let path = uri.path().to_string();
                let mut asked = asked.lock();
                let before = asked.iter().filter(|request| request.path == path).count();
                let answered = answer(&path, before);
                asked.push(Asked {
                    path,
                    headers,
                    body: serde_json::from_slice(&body).unwrap_or_default(),
                    at: Instant::now(),
                    status: answered.status(),
                });
                answered
            }
        };
        tokio::spawn(async move {
            if let Ok(listener) = listener.await {
                let _ = axum::serve(listener, Router::new().fallback(keep)).await;
            }
        });
        Self { url, asked }
    }

    /// Answers 503 until `away` has gone by, as an endpoint that restarts, and then 200.
    pub(crate) async fn away_for(away: Duration) -> std::io::Result<Self> {
        let begun = Instant::now();
        Self::answering(move |_, _| answered(if begun.elapsed() < away { 503 } else { 200 })).await
    }

    /// Every request so far, in the order they came.
    pub(crate) fn asked(&self) -> Vec<Asked> {
        self.asked.lock().clone()
    }

    /// What was sent to `path` and taken.
    pub(crate) fn taken(&self, path: &str) -> Vec<Value> {
        let taken = self.asked().into_iter();
        let taken = taken.filter(|asked| asked.path == path && asked.status.is_success());
        taken.map(|asked| asked.body).collect()
    }
}

/// An empty answer.
pub(crate) fn answered(status: u16) -> Response {
    let mut response = Response::default();
    *response.status_mut() =
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    response
}
