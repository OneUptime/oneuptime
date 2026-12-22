//! Shared test helpers for `ou-workers` unit tests (`#[cfg(test)]`).

use crate::executors::support::ExecutorDeps;
use async_trait::async_trait;
use ou_cache::LocalCacheBackend;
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
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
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
    let pg = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let mail = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(pg)),
        Arc::new(CaptureMailTransports {
            sent: Arc::clone(&sent),
            fail,
        }),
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
    ));
    (mail, sent)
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

/// Builds an [`ExecutorDeps`] backed by `pool`, a fresh `PgService`, and an in-memory cache.
pub(crate) fn test_deps(pool: PgPool) -> ExecutorDeps {
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let cache = Arc::new(LocalCacheBackend::new(4096));
    ExecutorDeps::new(pool, service, cache)
}
