//! Live PostgreSQL tests of `OpenStack:SendProjectNotices` (#14440), run as the server runs it,
//! through the job's executor:
//! - an incident's notices go out by email and by webhook, once each; one turned off is skipped
//!   and says why; once the incident is resolved, what was opened is closed and whoever was told
//!   it began is told it is over, in the same run, and nobody who never was;
//! - a webhook that answers that it took nothing is tried again five minutes later, three times
//!   in all; a send a worker lost mid-way is given up on, never sent twice; a project the cloud
//!   no longer holds is told nothing;
//! - a project's own status page is told by an announcement, its row for the service and region
//!   turns red while the incident is open, and back once it is resolved.
//!
//! What a notice says is held to Node's own words in `ou-openstack`'s
//! `tests/node_notice_text_parity.rs`.

use async_trait::async_trait;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_crypto::encrypt;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::infra_jobs::openstack_notices_send::{
    NOTICES_PER_RUN, OPENSTACK_SEND_NOTICES_JOB,
};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_testkit::or_skip;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "openstack-notices-send-secret";
const PART: &str = "Hypervisor:RegionOne/compute-1";

// ---------------------------------------------------------------------------------------
// What is sent
// ---------------------------------------------------------------------------------------

/// The emails the mail service was handed.
#[derive(Debug, Default)]
struct Outbox(Mutex<Vec<EmailMessage>>);

#[derive(Debug)]
struct Keeping(Arc<Outbox>);

#[async_trait]
impl MailTransport for Keeping {
    fn provider_name(&self) -> &'static str {
        "Keeping"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0 .0.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for Keeping {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<std::time::Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(Keeping(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(Keeping(Arc::clone(&self.0)))
    }
}

/// What a webhook receiver was posted, and the status it answers with.
#[derive(Debug, Default)]
struct Receiver {
    posted: Mutex<Vec<(Option<String>, Value)>>,
    answer: Mutex<u16>,
}

async fn receive(
    State(receiver): State<Arc<Receiver>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> StatusCode {
    let key = headers
        .get("idempotency-key")
        .and_then(|key| key.to_str().ok())
        .map(str::to_string);
    receiver.posted.lock().push((key, body));
    StatusCode::from_u16(*receiver.answer.lock()).unwrap_or(StatusCode::OK)
}

/// A receiver on this computer, and its address.
async fn start_receiver() -> TestResult<(Arc<Receiver>, String)> {
    let receiver = Arc::new(Receiver::default());
    *receiver.answer.lock() = 200;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = Router::new()
        .route("/hooks/secret-path", post(receive))
        .with_state(Arc::clone(&receiver));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((receiver, format!("http://{address}/hooks/secret-path")))
}

// ---------------------------------------------------------------------------------------
// The world
// ---------------------------------------------------------------------------------------

struct World {
    pool: PgPool,
    deps: ExecutorDeps,
    outbox: Arc<Outbox>,
    receiver: Arc<Receiver>,
    webhook: String,
    project_id: Uuid,
    cloud_id: Uuid,
    created: Uuid,
    resolved: Uuid,
    severity: Uuid,
}

async fn insert_state(
    pool: &PgPool,
    table: &str,
    project_id: Uuid,
    name: &str,
    flag: &str,
    order: i32,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let (column, value) = if flag.is_empty() {
        (String::new(), "")
    } else {
        (format!(r#", "{flag}""#), ", TRUE")
    };
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "slug", "color", "order"{column})
           VALUES ($1, 1, $2, $3, $4, '#3b82f6', $5{value})"#
    )))
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("s-{}", id.simple()))
    .bind(order)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn world(pool: PgPool) -> TestResult<World> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Clouds', $2)"#,
    )
    .bind(project_id)
    .bind(format!("p-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let created = insert_state(
        &pool,
        "IncidentState",
        project_id,
        "Created",
        "isCreatedState",
        1,
    )
    .await?;
    insert_state(
        &pool,
        "IncidentState",
        project_id,
        "Acknowledged",
        "isAcknowledgedState",
        2,
    )
    .await?;
    let resolved = insert_state(
        &pool,
        "IncidentState",
        project_id,
        "Resolved",
        "isResolvedState",
        3,
    )
    .await?;
    let severity = insert_state(&pool, "IncidentSeverity", project_id, "Sev 1", "", 1).await?;
    let cloud_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OpenStackCloud" ("_id", "projectId", "name", "slug", "otelCollectorStatus", "version")
           VALUES ($1, $2, 'east', $3, 'connected', 1)"#,
    )
    .bind(cloud_id)
    .bind(project_id)
    .bind(format!("c-{}", cloud_id.simple()))
    .execute(&pool)
    .await?;
    for (project, name) in [("p1", "web"), ("p2", "batch")] {
        sqlx::query(
            r#"INSERT INTO "OpenStackResource"
               ("_id", "version", "projectId", "openStackCloudId", "kind", "externalId", "name",
                "regionName", "facts", "lastSeenAt")
               VALUES ($1, 1, $2, $3, 'Project', $4, $5, 'RegionOne', '{}', NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(cloud_id)
        .bind(project)
        .bind(name)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version",
               "emailServerType", "smtpHost", "smtpPort", "smtpFromEmail", "smtpFromName")
           VALUES ($1, NOW(), NOW(), 1, 'Custom SMTP', 'smtp.example.com', 587,
                   'alerts@example.com', 'OneUptime')
           ON CONFLICT ("_id") DO UPDATE SET
               "emailServerType" = EXCLUDED."emailServerType", "smtpHost" = EXCLUDED."smtpHost",
               "smtpPort" = EXCLUDED."smtpPort", "smtpFromEmail" = EXCLUDED."smtpFromEmail",
               "smtpFromName" = EXCLUDED."smtpFromName""#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let outbox = Arc::new(Outbox::default());
    let mail = MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(&service))),
        Arc::new(Keeping(Arc::clone(&outbox))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://oneuptime.example.com/admin".to_string(),
    );
    let mut env = EnvSource::new();
    env.set("ENCRYPTION_SECRET", SECRET);
    // The receiver is on this computer, which a webhook reaches only where the instance says so.
    env.set("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1");
    let deps = ExecutorDeps::new(pool.clone(), service, Arc::new(LocalCacheBackend::new(64)))
        .with_env(env)
        .with_mail_service(Arc::new(mail));
    let (receiver, webhook) = start_receiver().await?;
    Ok(World {
        pool,
        deps,
        outbox,
        receiver,
        webhook,
        project_id,
        cloud_id,
        created,
        resolved,
        severity,
    })
}

impl World {
    /// A notice of `project`, turned on by an operator who saw its recipient, or off.
    async fn notice(&self, project: &str, tells: Value, is_armed: bool) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let text = |name: &str| tells.get(name).and_then(Value::as_str).map(str::to_string);
        let (email, webhook, page) = (text("email"), text("webhookUrl"), text("statusPageId"));
        let recipient = match (&email, &webhook, &page) {
            (Some(email), _, _) => format!("email:{}", email.to_lowercase()),
            (_, Some(webhook), _) => format!("webhook:{webhook}"),
            (_, _, Some(page)) => format!("statusPage:{page}"),
            _ => String::new(),
        };
        sqlx::query(
            r#"INSERT INTO "OpenStackProjectNotice"
               ("_id", "version", "projectId", "openStackCloudId", "openStackProjectId", "email",
                "webhookUrl", "statusPageId", "statusPageRows", "isEnabled", "previewedRecipient",
                "previewSeenAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(self.cloud_id)
        .bind(project)
        .bind(email)
        .bind(webhook.map(|url| encrypt(&url, SECRET)))
        .bind(page.and_then(|page| Uuid::parse_str(&page).ok()))
        .bind(tells.get("statusPageRows").cloned())
        .bind(is_armed)
        .bind(is_armed.then(|| encrypt(&recipient, SECRET)))
        .bind(is_armed.then(Utc::now))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn incident(&self) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
                   "currentIncidentStateId", "incidentSeverityId")
               VALUES ($1, 1, $2, 'compute-1 is down', $3, $4, $5)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(format!("i-{}", id.simple()))
        .bind(self.created)
        .bind(self.severity)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn resolve(&self, incident: Uuid) -> TestResult {
        sqlx::query(r#"UPDATE "Incident" SET "currentIncidentStateId" = $2 WHERE "_id" = $1"#)
            .bind(incident)
            .bind(self.resolved)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// What the writer writes down when an incident opens on compute-1 (#15407).
    async fn opened(&self, notice: Uuid, project: &str, incident: Uuid) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let name = if project == "p1" { "web" } else { "batch" };
        let facts = json!({
            "event": "Incident Opened",
            "projectId": project,
            "projectName": name,
            "partWords": "A compute host",
            "partKind": "Hypervisor",
            "service": "Compute",
            "regionName": "RegionOne",
            "zoneName": "nova",
            "holdings": { "instanceCount": 2 },
            "occurredAt": "2026-12-18T12:00:00.000Z",
        });
        sqlx::query(
            r#"INSERT INTO "OpenStackProjectNoticeDelivery"
               ("_id", "version", "projectId", "openStackCloudId", "openStackProjectNoticeId",
                "openStackProjectId", "event", "dedupeKey", "partKey", "incidentId", "facts",
                "status", "attempts")
               VALUES ($1, 1, $2, $3, $4, $5, 'Incident Opened', $6, $7, $8, $9, 'Pending', 0)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(self.cloud_id)
        .bind(notice)
        .bind(project)
        .bind(format!("incident:{incident}:opened"))
        .bind(PART)
        .bind(incident)
        .bind(facts)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// One run of the job, as the server's executor runs it.
    async fn run(&self) -> TestResult<String> {
        let mut registry = DomainExecutorRegistry::ported_only();
        ou_domain_core::register_executors(&mut registry, &self.deps);
        let spec =
            find_job_spec(OPENSTACK_SEND_NOTICES_JOB, false).ok_or("the catalog has the job")?;
        let ctx = WorkerJobContext::new(spec.name, spec.queue, json!({}), JobDeadline::none());
        let ran = registry
            .resolve(spec)
            .execute(spec, &ctx)
            .await
            .map_err(|error| format!("{}: {error:?}", spec.name))?;
        Ok(ran.summary)
    }

    /// A delivery's status, why, and how many times it was tried.
    async fn delivery(&self, id: Uuid) -> TestResult<(String, String, i32)> {
        Ok(sqlx::query_as(
            r#"SELECT "status", COALESCE("statusMessage", ''), "attempts"
               FROM "OpenStackProjectNoticeDelivery" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Every delivery of a notice: event, dedupe key, status and whether it is closed, oldest
    /// first.
    async fn deliveries_of(&self, notice: Uuid) -> TestResult<Vec<(String, String, String, bool)>> {
        Ok(sqlx::query_as(
            r#"SELECT "event", "dedupeKey", "status", "closedAt" IS NOT NULL
               FROM "OpenStackProjectNoticeDelivery" WHERE "openStackProjectNoticeId" = $1
               ORDER BY "createdAt" ASC, "event" DESC"#,
        )
        .bind(notice)
        .fetch_all(&self.pool)
        .await?)
    }
}

// ---------------------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------------------

/// An incident on compute-1 tells web by email and by webhook, once each, and not batch, whose
/// notice was turned off before it went out. Resolved, what was opened is closed, and web is
/// told it is over in the same run; batch, never told it began, is not.
#[tokio::test]
async fn an_incident_s_notices_go_out_once_and_its_end_is_told_to_whoever_was_told() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let world = world(pool).await?;
    let email = world
        .notice("p1", json!({ "email": "Ops@Example.com" }), true)
        .await?;
    let webhook = world
        .notice("p1", json!({ "webhookUrl": world.webhook }), true)
        .await?;
    let off = world
        .notice("p2", json!({ "email": "batch@example.com" }), false)
        .await?;
    let incident = world.incident().await?;
    let by_email = world.opened(email, "p1", incident).await?;
    let by_webhook = world.opened(webhook, "p1", incident).await?;
    let skipped = world.opened(off, "p2", incident).await?;

    let summary = world.run().await?;
    assert!(
        summary.contains("Sent 2 OpenStack project notice(s)"),
        "{summary}"
    );
    assert_eq!(
        world.delivery(by_email).await?,
        ("Sent".to_string(), String::new(), 1)
    );
    assert_eq!(
        world.delivery(by_webhook).await?,
        ("Sent".to_string(), String::new(), 1)
    );
    assert_eq!(
        world.delivery(skipped).await?,
        (
            "Skipped".to_string(),
            "The notice was turned off or its recipient changed before this went out.".to_string(),
            1
        )
    );
    {
        let sent = world.outbox.0.lock();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].to, "Ops@Example.com");
        assert_eq!(
            sent[0].subject,
            "OpenStack notice for web: incident on a compute host"
        );
        assert!(
            sent[0].html.contains("has an incident."),
            "{}",
            sent[0].html
        );
        assert!(sent[0].html.contains("2 instances"), "{}", sent[0].html);
    }
    {
        let posted = world.receiver.posted.lock();
        assert_eq!(posted.len(), 1);
        let (key, body) = &posted[0];
        assert_eq!(key.as_deref(), Some(by_webhook.to_string().as_str()));
        assert_eq!(body["id"], by_webhook.to_string());
        assert_eq!(body["kind"], "openstack.project.notice");
        assert_eq!(body["event"], "Incident Opened");
        assert_eq!(body["project"], json!({ "id": "p1", "name": "web" }));
        assert_eq!(body["holdings"], json!({ "instanceCount": 2 }));
    }

    // Nothing is sent twice.
    world.run().await?;
    assert_eq!(world.outbox.0.lock().len(), 1);
    assert_eq!(world.receiver.posted.lock().len(), 1);

    world.resolve(incident).await?;
    world.run().await?;
    let closed = format!("incident:{incident}:opened:closed");
    for notice in [email, webhook] {
        let deliveries = world.deliveries_of(notice).await?;
        assert_eq!(
            deliveries,
            vec![
                (
                    "Incident Opened".to_string(),
                    format!("incident:{incident}:opened"),
                    "Sent".to_string(),
                    true
                ),
                (
                    "Incident Resolved".to_string(),
                    closed.clone(),
                    "Sent".to_string(),
                    false
                ),
            ]
        );
    }
    assert_eq!(
        world.deliveries_of(off).await?,
        vec![(
            "Incident Opened".to_string(),
            format!("incident:{incident}:opened"),
            "Skipped".to_string(),
            true
        )]
    );
    let facts: Value = sqlx::query_scalar(
        r#"SELECT "facts" FROM "OpenStackProjectNoticeDelivery"
           WHERE "openStackProjectNoticeId" = $1 AND "event" = 'Incident Resolved'"#,
    )
    .bind(email)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(facts["event"], "Incident Resolved");
    assert_eq!(facts["projectName"], "web");
    assert_ne!(facts["occurredAt"], "2026-12-18T12:00:00.000Z");
    {
        let sent = world.outbox.0.lock();
        assert_eq!(sent.len(), 2);
        assert_eq!(
            sent[1].subject,
            "OpenStack notice for web: incident on a compute host resolved"
        );
    }
    {
        let posted = world.receiver.posted.lock();
        assert_eq!(posted.len(), 2);
        assert_eq!(posted[1].1["event"], "Incident Resolved");
    }

    // Over is over: nothing more is written or sent.
    world.run().await?;
    assert_eq!(world.outbox.0.lock().len(), 2);
    assert_eq!(world.deliveries_of(email).await?.len(), 2);
    Ok(())
}

/// A webhook that answers it took nothing is tried again, five minutes later and three times in
/// all; a send lost mid-way is given up on and never sent again; a project the cloud no longer
/// holds is told nothing.
#[tokio::test]
async fn what_was_not_taken_is_tried_again_and_what_was_lost_is_not() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let world = world(pool).await?;
    *world.receiver.answer.lock() = 503;
    let webhook = world
        .notice("p1", json!({ "webhookUrl": world.webhook }), true)
        .await?;
    let gone = world
        .notice("p9", json!({ "email": "gone@example.com" }), true)
        .await?;
    let lost_notice = world
        .notice("p2", json!({ "email": "batch@example.com" }), true)
        .await?;
    let incident = world.incident().await?;
    let retried = world.opened(webhook, "p1", incident).await?;
    let not_held = world.opened(gone, "p9", incident).await?;
    let lost = world.opened(lost_notice, "p2", incident).await?;
    sqlx::query(
        r#"UPDATE "OpenStackProjectNoticeDelivery"
           SET "status" = 'Sending', "attempts" = 1, "updatedAt" = NOW() - INTERVAL '20 minutes'
           WHERE "_id" = $1"#,
    )
    .bind(lost)
    .execute(&world.pool)
    .await?;

    world.run().await?;
    assert_eq!(
        world.delivery(retried).await?,
        (
            "Pending".to_string(),
            "The webhook answered 503.".to_string(),
            1
        )
    );
    let next: chrono::DateTime<Utc> = sqlx::query_scalar(
        r#"SELECT "nextAttemptAt" FROM "OpenStackProjectNoticeDelivery" WHERE "_id" = $1"#,
    )
    .bind(retried)
    .fetch_one(&world.pool)
    .await?;
    assert!(next > Utc::now() + Duration::minutes(4), "{next}");
    assert_eq!(
        world.delivery(not_held).await?,
        (
            "Skipped".to_string(),
            "The project is no longer in this cloud.".to_string(),
            1
        )
    );
    assert_eq!(
        world.delivery(lost).await?,
        (
            "Failed".to_string(),
            "The worker stopped while sending this, so it may or may not have gone out. It is not sent again, so that nobody is told twice.".to_string(),
            1
        )
    );

    // Not yet due.
    world.run().await?;
    assert_eq!(world.receiver.posted.lock().len(), 1);

    // The third try is the last.
    sqlx::query(
        r#"UPDATE "OpenStackProjectNoticeDelivery"
           SET "nextAttemptAt" = NOW() - INTERVAL '1 minute', "attempts" = 2 WHERE "_id" = $1"#,
    )
    .bind(retried)
    .execute(&world.pool)
    .await?;
    world.run().await?;
    assert_eq!(world.receiver.posted.lock().len(), 2);
    assert_eq!(
        world.delivery(retried).await?,
        (
            "Failed".to_string(),
            "The webhook answered 503.".to_string(),
            3
        )
    );
    assert!(world.outbox.0.lock().is_empty());
    Ok(())
}

/// What waits for its next try holds up nobody: a notice that is due goes out however many older
/// ones wait.
#[tokio::test]
async fn a_notice_that_is_due_goes_out_however_many_older_ones_wait() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let world = world(pool).await?;
    let notice = world
        .notice("p1", json!({ "email": "web@example.com" }), true)
        .await?;
    let waits = world.opened(notice, "p1", world.incident().await?).await?;
    sqlx::query(
        r#"UPDATE "OpenStackProjectNoticeDelivery"
           SET "attempts" = 1, "nextAttemptAt" = NOW() + INTERVAL '5 minutes',
               "createdAt" = NOW() - INTERVAL '1 hour'
           WHERE "_id" = $1"#,
    )
    .bind(waits)
    .execute(&world.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OpenStackProjectNoticeDelivery"
           ("_id", "version", "projectId", "openStackCloudId", "openStackProjectNoticeId",
            "openStackProjectId", "event", "dedupeKey", "partKey", "incidentId", "facts",
            "status", "attempts", "nextAttemptAt", "createdAt")
           SELECT gen_random_uuid(), 1, "projectId", "openStackCloudId", "openStackProjectNoticeId",
                  "openStackProjectId", "event", "dedupeKey" || another, "partKey", "incidentId",
                  "facts", "status", "attempts", "nextAttemptAt", "createdAt"
           FROM "OpenStackProjectNoticeDelivery", generate_series(1, $2) another
           WHERE "_id" = $1"#,
    )
    .bind(waits)
    .bind(NOTICES_PER_RUN)
    .execute(&world.pool)
    .await?;
    let due = world.opened(notice, "p1", world.incident().await?).await?;

    world.run().await?;
    assert_eq!(world.delivery(due).await?.0, "Sent");
    assert_eq!(world.delivery(waits).await?.0, "Pending");
    Ok(())
}

/// What was opened is closed once its end is written down to be told. A run that stops before
/// leaves both to the next one, and nobody who was told it began is left without its end.
#[tokio::test]
async fn an_end_that_could_not_be_written_down_is_told_by_the_next_run() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let world = world(pool).await?;
    let notice = world
        .notice("p1", json!({ "email": "web@example.com" }), true)
        .await?;
    let incident = world.incident().await?;
    world.opened(notice, "p1", incident).await?;
    world.run().await?;
    assert_eq!(world.outbox.0.lock().len(), 1);

    world.resolve(incident).await?;
    sqlx::raw_sql(
        r#"CREATE FUNCTION refuse_a_notice() RETURNS trigger LANGUAGE plpgsql AS
             $$ BEGIN RAISE EXCEPTION 'the disk is full'; END $$;
           CREATE TRIGGER refuse_a_notice BEFORE INSERT ON "OpenStackProjectNoticeDelivery"
             FOR EACH ROW EXECUTE FUNCTION refuse_a_notice();"#,
    )
    .execute(&world.pool)
    .await?;
    assert!(world.run().await.is_err());
    assert_eq!(world.outbox.0.lock().len(), 1);

    sqlx::raw_sql(r#"DROP TRIGGER refuse_a_notice ON "OpenStackProjectNoticeDelivery""#)
        .execute(&world.pool)
        .await?;
    world.run().await?;
    assert_eq!(world.outbox.0.lock().len(), 2);
    let told = world.deliveries_of(notice).await?;
    assert!(told
        .iter()
        .any(|(event, _, status, _)| event != "Incident Opened" && status == "Sent"));
    world.run().await?;
    assert_eq!(world.outbox.0.lock().len(), 2);
    Ok(())
}

/// A project's own status page: the incident is announced on it alone, and the row for the
/// service and region it reaches turns red; resolved, the announcement ends and the row is back.
#[tokio::test]
async fn a_project_s_own_page_is_told_and_its_row_turns() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let world = world(pool).await?;
    let page = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'web status', $3)"#,
    )
    .bind(page)
    .bind(world.project_id)
    .bind(format!("sp-{}", page.simple()))
    .execute(&world.pool)
    .await?;
    let mut statuses = Vec::new();
    for (name, flag, priority) in [
        ("Operational", "isOperationalState", 1),
        ("Offline", "isOfflineState", 2),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color",
                   "priority", "{flag}")
               VALUES ($1, 1, $2, $3, $4, '#22c55e', $5, TRUE)"#
        )))
        .bind(id)
        .bind(world.project_id)
        .bind(name)
        .bind(format!("ms-{}", id.simple()))
        .bind(priority)
        .execute(&world.pool)
        .await?;
        statuses.push(id);
    }
    let (operational, offline) = (statuses[0], statuses[1]);
    let monitor = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType",
           "currentMonitorStatusId", "disableActiveMonitoring",
           "disableActiveMonitoringBecauseOfManualIncident",
           "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
           "isArchived", "isOwnerNotifiedOfResourceCreation",
           "keepMonitoringDuringIncidents", "keepResponseContent", "version")
           VALUES ($1, $2, 'Compute in RegionOne', $3, 'Manual', $4,
                   false, false, false, false, false, false, false, 1)"#,
    )
    .bind(monitor)
    .bind(world.project_id)
    .bind(format!("m-{}", monitor.simple()))
    .bind(operational)
    .execute(&world.pool)
    .await?;
    let notice = world
        .notice(
            "p1",
            json!({
                "statusPageId": page.to_string(),
                "statusPageRows": [
                    { "monitorId": monitor.to_string(), "service": "Compute", "regionName": "RegionOne" },
                ],
            }),
            true,
        )
        .await?;
    let incident = world.incident().await?;
    let opened = world.opened(notice, "p1", incident).await?;

    world.run().await?;
    assert_eq!(world.delivery(opened).await?.0, "Sent");
    let (announcement, title, description, ended): (
        Uuid,
        String,
        String,
        Option<chrono::DateTime<Utc>>,
    ) = sqlx::query_as(
        r#"SELECT a."_id", a."title", a."description", a."endAnnouncementAt"
           FROM "StatusPageAnnouncement" a
           JOIN "OpenStackProjectNoticeDelivery" d ON d."statusPageAnnouncementId" = a."_id"
           WHERE d."_id" = $1"#,
    )
    .bind(opened)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(
        title,
        "OpenStack notice for web: incident on a compute host"
    );
    assert!(description.contains("has an incident."), "{description}");
    assert!(ended.is_none());
    let pages: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "statusPageId" FROM "AnnouncementStatusPage" WHERE "announcementId" = $1"#,
    )
    .bind(announcement)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(pages, vec![page]);
    let turned: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "monitorStatusId", "rootCause" FROM "MonitorStatusTimeline"
           WHERE "monitorId" = $1 ORDER BY "createdAt" ASC"#,
    )
    .bind(monitor)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(
        turned,
        vec![(
            offline,
            "Something this project uses has an incident.".to_string()
        )]
    );
    // As the timeline's own steps leave it, where the server runs them.
    sqlx::query(r#"UPDATE "Monitor" SET "currentMonitorStatusId" = $2 WHERE "_id" = $1"#)
        .bind(monitor)
        .bind(offline)
        .execute(&world.pool)
        .await?;

    world.resolve(incident).await?;
    world.run().await?;
    let ended: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "endAnnouncementAt" FROM "StatusPageAnnouncement" WHERE "_id" = $1"#,
    )
    .bind(announcement)
    .fetch_one(&world.pool)
    .await?;
    assert!(ended.is_some());
    let turned: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "monitorStatusId", "rootCause" FROM "MonitorStatusTimeline"
           WHERE "monitorId" = $1 ORDER BY "createdAt" ASC"#,
    )
    .bind(monitor)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(
        turned.last(),
        Some(&(operational, "What this project uses is back.".to_string()))
    );
    Ok(())
}
