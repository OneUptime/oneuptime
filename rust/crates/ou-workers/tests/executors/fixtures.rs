//! What the executor tests share: the stores a job is given, and running a job
//! as the worker runs it.

use async_trait::async_trait;
use ou_cache::LocalCacheBackend;
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::{
    CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgHookRegistry, PgService,
    PgServiceConfig, SqlxPgExecutor, UpdateBy,
};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_workers::catalog::{find_job_spec, JobExecutionResult};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::{DeadlineReason, JobDeadline};
use ou_workers::{notices_on_their_way, register_executors, ExecutorDeps, WorkerRuntime};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The stores a job is given: `pool`, a service with `hooks` registered, and an
/// in-process cache that is also the publisher.
pub fn deps(
    pool: &PgPool,
    hooks: Vec<(&'static str, Arc<dyn ModelHooks>)>,
) -> (ExecutorDeps, Arc<LocalCacheBackend>) {
    let mut registry = PgHookRegistry::new();
    for (table, hook) in hooks {
        assert_eq!(registry.register(table, hook), Ok(()));
    }
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            ..PgServiceConfig::default()
        },
    );
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let deps = ExecutorDeps::new(pool.clone(), Arc::new(service), cache.clone())
        .with_pubsub(cache.clone());
    (deps, cache)
}

/// The server has been up for a while: the jobs that look for what went silent ran a minute ago
/// too. In the first minutes after a downtime they call nothing offline.
pub async fn has_been_up(deps: &ExecutorDeps) -> TestResult {
    for job in ["probe-connection-status", "runner-connection-status"] {
        let ran = format!("{job}-ticked-recently");
        let minute = StdDuration::from_secs(60);
        deps.cache.set(&ran, "1".to_string(), minute).await?;
    }
    Ok(())
}

/// Runs `job_name` as the worker does: the executor the registry resolves for
/// its catalog entry, never the stub. What it tells people goes out behind it,
/// and is waited for.
pub async fn run_job(
    deps: &ExecutorDeps,
    job_name: &str,
    deadline: JobDeadline,
) -> Result<JobExecutionResult, Box<dyn std::error::Error>> {
    let result = start_job(deps, job_name, deadline).await;
    notices_on_their_way::finish().await;
    result
}

/// [`run_job`], with what it tells people still on its way.
pub async fn start_job(
    deps: &ExecutorDeps,
    job_name: &str,
    deadline: JobDeadline,
) -> Result<JobExecutionResult, Box<dyn std::error::Error>> {
    let (stub, mut registry) = WorkerRuntime::default_in_memory_executors();
    register_executors(&mut registry, deps);
    let spec = find_job_spec(job_name, false).ok_or("the catalog has the job")?;
    let ctx = WorkerJobContext::new(job_name, spec.queue, json!({}), deadline);
    let result = registry.resolve(spec).execute(spec, &ctx).await;
    assert_eq!(stub.execution_count(job_name), 0, "{job_name} ran the stub");
    Ok(result?)
}

/// Runs `job_name` with no deadline, expecting it to fail.
pub async fn run_job_failing(
    deps: &ExecutorDeps,
    job_name: &str,
) -> Result<HandlerError, Box<dyn std::error::Error>> {
    match run_job(deps, job_name, JobDeadline::none()).await {
        Ok(result) => Err(format!("{job_name} did not fail: {}", result.summary).into()),
        Err(err) => Ok(*err.downcast::<HandlerError>()?),
    }
}

/// Hooks that refuse a write of one record, end on a panic with it, or end a run's deadline
/// when a record is written.
#[derive(Debug, Default)]
pub struct WriteHooks {
    /// Creates whose `field` is `value` are refused.
    pub refuse_create: Option<(&'static str, String)>,
    /// Creates whose `field` is `value` end on an error in OneUptime's own code.
    pub panic_on_create: Option<(&'static str, String)>,
    /// Updates setting `status` to this are refused.
    pub refuse_update_to_status: Option<&'static str>,
    /// Updates of this record fail once written.
    pub fail_after_update_of: Option<Uuid>,
    /// Ended on the first create.
    pub end_on_create: Option<JobDeadline>,
}

#[async_trait]
impl ModelHooks for WriteHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if let Some(deadline) = &self.end_on_create {
            deadline.end(DeadlineReason::Timeout("time is up".to_string()));
        }
        if let Some((field, value)) = &self.refuse_create {
            if create_by.data.get(*field) == Some(&json!(value)) {
                return Err(DbError::BadData("the test refuses this record".to_string()));
            }
        }
        if let Some((field, value)) = &self.panic_on_create {
            let written = create_by.data.get(*field);
            assert_ne!(written, Some(&json!(value)), "no such sum");
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(status) = self.refuse_update_to_status {
            if update_by.data.get("status") == Some(&json!(status)) {
                return Err(DbError::BadData("the test refuses this status".to_string()));
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        _on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if (self.fail_after_update_of).is_some_and(|id| updated_ids.contains(&id)) {
            return Err(DbError::BadData("the test fails this record".to_string()));
        }
        Ok(())
    }
}

/// Runs each job named `job_name` that waits in the queue once, as the worker does, until what
/// it tells people is sent: one that fails stays there for its next try. How many went well, and
/// why the others did not.
pub async fn run_waiting_jobs(
    deps: &ExecutorDeps,
    job_name: &str,
) -> Result<(usize, Vec<String>), Box<dyn std::error::Error>> {
    let (_, mut registry) = WorkerRuntime::default_in_memory_executors();
    register_executors(&mut registry, deps);
    let spec = (registry.extra_jobs().iter().copied())
        .find(|spec| spec.name == job_name)
        .ok_or("the worker knows the job")?;
    let waiting: Vec<(i64, Value)> = sqlx::query_as(
        r#"SELECT "id", "payload" FROM "ou_jobs"
           WHERE "payload" ->> 'jobName' = $1 AND "status" = 'queued' ORDER BY "id""#,
    )
    .bind(job_name)
    .fetch_all(&deps.pool)
    .await?;
    let (mut went_well, mut failed) = (0, Vec::new());
    for (id, payload) in waiting {
        let ctx = WorkerJobContext::new(spec.name, spec.queue, payload, JobDeadline::none());
        match registry.resolve(spec).execute(spec, &ctx).await {
            Ok(_) => {
                sqlx::query(r#"DELETE FROM "ou_jobs" WHERE "id" = $1"#)
                    .bind(id)
                    .execute(&deps.pool)
                    .await?;
                went_well += 1;
            }
            Err(error) => failed.push(error.to_string()),
        }
    }
    notices_on_their_way::finish().await;
    Ok((went_well, failed))
}

/// A mail server that keeps what it is handed.
#[derive(Debug, Default)]
pub struct Mailbox {
    /// Every email, oldest first.
    pub sent: Mutex<Vec<EmailMessage>>,
    /// Whether nobody reaches it.
    pub is_away: AtomicBool,
}

#[derive(Debug)]
struct Transports(Arc<Mailbox>);

#[async_trait]
impl MailTransport for Transports {
    fn provider_name(&self) -> &'static str {
        "TestMailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        if self.0.is_away.load(Ordering::Relaxed) {
            return Err(EmailError::Transport("connection refused".to_string()));
        }
        self.0.sent.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for Transports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<StdDuration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(Transports(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(Transports(Arc::clone(&self.0)))
    }
}

/// The server's mail service, every email of it kept by `mailbox`.
pub fn mail_to(pool: &PgPool, mailbox: &Arc<Mailbox>) -> Arc<MailService> {
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(service)),
        Arc::new(Transports(Arc::clone(mailbox))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://status.example.com/admin".to_owned(),
    ))
}

/// The server's settings row, its email going out through an SMTP server of its own: the mail
/// service of [`mail_to`] hands every email to its mailbox only once the server has one, as a
/// server with no email set up sends none.
pub async fn server_email(pool: &PgPool) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version") VALUES ($1, 1)
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "emailServerType" = 'Custom SMTP', "smtpHost" = 'smtp.test.local',
               "smtpPort" = 587, "smtpFromEmail" = 'alerts@oneuptime.com',
               "smtpFromName" = 'OneUptime'
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    Ok(())
}

/// A server whose license covers every Enterprise feature.
#[derive(Debug)]
pub struct EveryFeature;

impl EnterpriseFeatures for EveryFeature {
    fn is_enterprise_edition(&self) -> bool {
        true
    }

    fn is_feature_active(&self, _feature: &str) -> bool {
        true
    }
}
