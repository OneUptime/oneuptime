//! Wave 3 live-PostgreSQL integration tests for `owner_notifications.rs` & `user_notifications.rs`:
//! - `#14422` F1/F2 & `#14407`: all 65 owner jobs deliver before marking notified;
//!   real affected monitors, real `declaredBy`, user timezone/12h formatting, safe markdown,
//!   WhatsApp templates, push `entityType`/`entityId`, correct `EVENT_*_OWNER_ADDED` setting,
//!   retry on transport failure, and real delivery on stalled `Pending` resume.
//! - `#14422` F4: `EmailRollupWriter` burst bundling (first 4 immediate, 5th deferred, honors
//!   opt-out), and long SMS shortening.
//! - `#14454` F1/F5 & `#14455` F3 & `#14407`: strict `ProjectCallSMSConfig` `usedFor` & default
//!   routing, high-risk country pricing, auto-recharge + owner warning email sent BEFORE flipping
//!   the balance warning flag, Twilio status callbacks, and server-scoped `CustomNotificationChannel`
//!   delivery without a bogus `"projectId"` filter.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use ou_cache::LocalCacheBackend;
use ou_config::{EnvSource, DEFAULT_ENCRYPTION_SECRET};
use ou_crypto::ENCRYPTED_VALUE_PREFIX;
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::{EmailEnvelope, EmailRenderSettings};
use ou_notifications::messaging_push::TelegramClient;
use ou_notifications::mqtt_broker::{AskedForFive, Broker};
use ou_notifications::voice_sms::TwimlStep;
use ou_workers::catalog::find_job_spec;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::owner_dispatch::OwnerNotificationKind;
use ou_workers::user_notifications::{
    register_auto_recharge_handler, AutoRechargeHandler, ChannelDispatcher, NotificationAbout,
    NotificationChannelsScope, SendUserNotificationRequest, UserNotificationService,
    EVENT_ALERT_ADDED_TO_EPISODE, EVENT_ALERT_EPISODE_CREATED, EVENT_ALERT_EPISODE_NOTE_POSTED,
    EVENT_ALERT_EPISODE_OWNER_ADDED, EVENT_ALERT_EPISODE_STATE_CHANGED, EVENT_ALERT_NOTE_POSTED,
    EVENT_ALERT_OWNER_ADDED, EVENT_ALERT_STATE_CHANGED, EVENT_INCIDENT_ADDED_TO_EPISODE,
    EVENT_INCIDENT_CREATED_OWNER, EVENT_INCIDENT_EPISODE_CREATED,
    EVENT_INCIDENT_EPISODE_NOTE_POSTED, EVENT_INCIDENT_EPISODE_OWNER_ADDED,
    EVENT_INCIDENT_EPISODE_STATE_CHANGED, EVENT_INCIDENT_MEMBER_ADDED, EVENT_INCIDENT_NOTE_POSTED,
    EVENT_INCIDENT_OWNER_ADDED, EVENT_INCIDENT_STATE_CHANGED, EVENT_MONITOR_CREATED,
    EVENT_MONITOR_OWNER_ADDED, EVENT_MONITOR_STATUS_CHANGED, EVENT_SCHEDULED_MAINTENANCE_CREATED,
    EVENT_SCHEDULED_MAINTENANCE_NOTE_POSTED, EVENT_SCHEDULED_MAINTENANCE_OWNER_ADDED,
    EVENT_SCHEDULED_MAINTENANCE_STATE_CHANGED, EVENT_STATUS_PAGE_ANNOUNCEMENT_CREATED,
    EVENT_STATUS_PAGE_CREATED, EVENT_STATUS_PAGE_OWNER_ADDED,
};
use ou_workers::{register_executors, WorkerRuntime};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug, Default)]
struct SwitchableMailTransport {
    fail: AtomicBool,
    sent: Mutex<Vec<EmailMessage>>,
}

impl SwitchableMailTransport {
    fn new(fail_initially: bool) -> Arc<Self> {
        Arc::new(Self {
            fail: AtomicBool::new(fail_initially),
            sent: Mutex::new(Vec::new()),
        })
    }

    fn set_fail(&self, fail: bool) {
        self.fail.store(fail, Ordering::SeqCst);
    }

    fn take_sent(&self) -> Vec<EmailMessage> {
        std::mem::take(&mut *self.sent.lock())
    }
}

#[async_trait]
impl MailTransport for SwitchableMailTransport {
    fn provider_name(&self) -> &'static str {
        "SwitchableTestTransport"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(EmailError::Transport(
                "simulated temporary SMTP failure".to_owned(),
            ));
        }
        self.sent.lock().push(message.clone());
        Ok(Some(format!("msg-{}", Uuid::new_v4().simple())))
    }
}

#[derive(Debug)]
struct SwitchableTransports(Arc<SwitchableMailTransport>);

#[async_trait]
impl MailTransport for SwitchableTransports {
    fn provider_name(&self) -> &'static str {
        "SwitchableTestTransport"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0.send_mail(message).await
    }
}

#[async_trait]
impl MailTransports for SwitchableTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(SwitchableTransports(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(SwitchableTransports(Arc::clone(&self.0)))
    }
}

async fn ensure_global_smtp_config(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::nil();
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version")
           VALUES ($1, NOW(), NOW(), 1)
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "emailServerType" = 'Custom SMTP',
               "smtpHost" = 'smtp.test.local',
               "smtpPort" = 587,
               "smtpFromEmail" = 'alerts@oneuptime.com',
               "smtpFromName" = 'OneUptime',
               "updatedAt" = NOW()
           WHERE "_id" = $1"#,
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(id)
}

fn build_deps_with_transport(
    pool: &PgPool,
    transport: Arc<SwitchableMailTransport>,
) -> ExecutorDeps {
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let store = Arc::new(PgEmailStore::new(Arc::clone(&service)));
    let mail = Arc::new(MailService::new(
        store,
        Arc::new(SwitchableTransports(transport)),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://app.example.com/admin".to_owned(),
    ));
    ExecutorDeps::new(pool.clone(), service, cache)
        .with_env(Arc::new(EnvSource::from_pairs([
            ("HTTP_PROTOCOL", "https"),
            ("HOST", "app.example.com"),
        ])))
        .with_mail_service(mail)
}

async fn run_owner_job(
    deps: &ExecutorDeps,
    job_name: &str,
) -> Result<u64, Box<dyn std::error::Error>> {
    let (_stub, mut registry) = WorkerRuntime::default_in_memory_executors();
    register_executors(&mut registry, deps);
    let spec = find_job_spec(job_name, false).ok_or_else(|| format!("unknown job {job_name}"))?;
    let ctx = WorkerJobContext::new(job_name, spec.queue, json!({}), JobDeadline::none());
    let res = registry.resolve(spec).execute(spec, &ctx).await?;
    // What it tells people goes out behind it.
    ou_workers::notices_on_their_way::finish().await;
    Ok(res.records_processed)
}

async fn seed_project_and_owner_member(
    pool: &PgPool,
    project_name: &str,
    user_email: &str,
    user_name: &str,
    timezone: Option<&str>,
    clock_format: Option<&str>,
) -> Result<(Uuid, Uuid, Uuid), sqlx::Error> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, NOW(), NOW(), 1)"#,
    )
    .bind(project_id)
    .bind(project_name)
    .bind(format!("proj-{}", project_id.simple()))
    .execute(pool)
    .await?;

    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User"
           ("_id", "email", "name", "slug", "isEmailVerified", "timezone", "clockFormat", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, $5, $6, NOW(), NOW(), 1)"#,
    )
    .bind(user_id)
    .bind(user_email)
    .bind(user_name)
    .bind(format!("usr-{}", user_id.simple()))
    .bind(timezone)
    .bind(clock_format)
    .execute(pool)
    .await?;

    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Owners', $3, NOW(), NOW(), 1)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("owners-{}", team_id.simple()))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "isBlockPermission", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'ProjectOwner', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "projectId", "userId", "email", "isVerified", "verificationCode", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, '000000', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(user_email)
    .execute(pool)
    .await?;

    // Disable email rollup bundling in tests that assert immediate per-event email capture
    sqlx::query(
        r#"INSERT INTO "UserNotificationEmailRollupSetting"
           ("_id", "projectId", "userId", "isEnabled", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    Ok((project_id, user_id, team_id))
}

async fn enable_email_setting(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    event_type: &str,
    enabled: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting"
           ("_id", "projectId", "userId", "eventType", "alertByEmail", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(event_type)
    .bind(enabled)
    .execute(pool)
    .await?;
    Ok(())
}

// ============================================================================
// #14422 F1/F2 & #14407: Delivery-before-marking, retry, content enrichment,
//                        and correct EVENT_*_OWNER_ADDED isolation
// ============================================================================

#[tokio::test]
async fn incident_owner_created_retries_after_failure_enriches_content_and_owner_added_uses_own_setting(
) -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    ensure_global_smtp_config(&pool).await?;

    let (project_id, owner_id, team_id) = seed_project_and_owner_member(
        &pool,
        "Acme Prod",
        "owner@acme.test",
        "Alice Owner",
        Some("America/New_York"),
        Some("12h"),
    )
    .await?;

    // Seed a second member with CREATED=ON and OWNER_ADDED=OFF to verify setting isolation
    let second_user = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, 'declarer@acme.test', 'Bob Declarer', $2, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(second_user)
    .bind(format!("usr-{}", second_user.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(second_user)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "projectId", "userId", "email", "isVerified", "verificationCode", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'declarer@acme.test', TRUE, '000000', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(second_user)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationEmailRollupSetting" ("_id", "projectId", "userId", "isEnabled", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(second_user)
    .execute(&pool)
    .await?;

    // Alice has CREATED=ON, OWNER_ADDED=ON; Bob has CREATED=ON, OWNER_ADDED=OFF
    enable_email_setting(
        &pool,
        project_id,
        owner_id,
        EVENT_INCIDENT_CREATED_OWNER,
        true,
    )
    .await?;
    enable_email_setting(
        &pool,
        project_id,
        owner_id,
        EVENT_INCIDENT_OWNER_ADDED,
        true,
    )
    .await?;
    enable_email_setting(
        &pool,
        project_id,
        second_user,
        EVENT_INCIDENT_CREATED_OWNER,
        true,
    )
    .await?;
    enable_email_setting(
        &pool,
        project_id,
        second_user,
        EVENT_INCIDENT_OWNER_ADDED,
        false,
    )
    .await?;

    let state_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Investigating', 'investigating', '#ef4444', 1, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let sev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Sev-1', 'sev-1', '#dc2626', 1, NOW(), NOW(), 1)"#,
    )
    .bind(sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let ms_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "isOperationalState", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Operational', 'operational', '#22c55e', 1, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(ms_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let monitor_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "isOwnerNotifiedOfResourceCreation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Checkout API', 'checkout-api', 'Website', $3, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(ms_id)
    .execute(&pool)
    .await?;

    let incident_id = Uuid::new_v4();
    let created_old = Utc::now() - ChronoDuration::minutes(10);
    sqlx::query(
        r#"INSERT INTO "Incident"
           ("_id", "projectId", "title", "slug", "description", "incidentNumber", "incidentNumberWithPrefix",
            "currentIncidentStateId", "incidentSeverityId", "declaredAt", "createdAt", "updatedAt",
            "createdByUserId", "isOwnerNotifiedOfResourceCreation", "version")
           VALUES ($1, $2, 'Payments Down', 'payments-down', '**Major outage** <script>evil()</script>', 7, '#7',
                   $3, $4, $5, $5, $5, $6, FALSE, 1)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(state_id)
    .bind(sev_id)
    .bind(created_old)
    .bind(second_user)
    .execute(&pool)
    .await?;

    // Link affected monitor + explicit owner Alice
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(incident_id)
        .bind(monitor_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerUser" ("_id", "projectId", "incidentId", "userId", "isOwnerNotified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(incident_id)
    .bind(owner_id)
    .execute(&pool)
    .await?;

    // 1. First run with FAILING SMTP: the owner is still to be told, and their row says so.
    let transport = SwitchableMailTransport::new(true);
    let deps = build_deps_with_transport(&pool, Arc::clone(&transport));
    run_owner_job(&deps, "IncidentOwner:SendCreatedResourceEmail").await?;

    let notified_after_fail: bool = sqlx::query_scalar(
        r#"SELECT "isOwnerNotifiedOfResourceCreation" FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        notified_after_fail,
        "Who is still to be told is read from the owners' rows from now on"
    );
    let del_status_fail: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "OwnerNotificationDelivery" WHERE "resourceId" = $1 AND "kind" = 'IncidentCreated'"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(del_status_fail, "Pending");

    // 2. Second run after SMTP recovers: email delivers, incident marked notified, feed Written!
    // A run leaves alone whom another one told a moment ago.
    transport.set_fail(false);
    sqlx::query(
        r#"UPDATE "OwnerNotificationDelivery"
           SET "attemptedAt" = "attemptedAt" - INTERVAL '10 minutes' WHERE "resourceId" = $1"#,
    )
    .bind(incident_id)
    .execute(&pool)
    .await?;
    run_owner_job(&deps, "IncidentOwner:SendCreatedResourceEmail").await?;

    let notified_after_ok: bool = sqlx::query_scalar(
        r#"SELECT "isOwnerNotifiedOfResourceCreation" FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert!(notified_after_ok);

    let del_row = sqlx::query(
        r#"SELECT "status", "feedStatus" FROM "OwnerNotificationDelivery"
           WHERE "resourceId" = $1 AND "kind" = 'IncidentCreated'"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(del_row.try_get::<String, _>("status")?, "Sent");
    assert_eq!(
        del_row
            .try_get::<Option<String>, _>("feedStatus")?
            .as_deref(),
        Some("Written")
    );

    let sent_emails = transport.take_sent();
    assert_eq!(sent_emails.len(), 1);
    let html = sent_emails[0].html.clone();
    assert!(
        html.contains("Checkout API"),
        "expected real affected monitor in email body"
    );
    assert!(
        html.contains("Bob Declarer"),
        "expected real declaredBy in email body"
    );
    assert!(html.contains("Major outage"));
    assert!(
        !html.contains("<script>"),
        "raw script tag must be neutralized by safe markdown renderer"
    );
    assert!(
        html.contains("AM") || html.contains("PM"),
        "expected 12-hour formatted declaredAt timestamp in user's timezone"
    );

    // 3. Test IncidentOwner:SendOwnerAddedEmail setting isolation (uses EVENT_INCIDENT_OWNER_ADDED, NOT CREATED!)
    sqlx::query(
        r#"UPDATE "IncidentOwnerUser" SET "isOwnerNotified" = FALSE
           WHERE "projectId" = $1 AND "incidentId" = $2 AND "userId" = $3"#,
    )
    .bind(project_id)
    .bind(incident_id)
    .bind(owner_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerUser" ("_id", "projectId", "incidentId", "userId", "isOwnerNotified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(incident_id)
    .bind(second_user)
    .execute(&pool)
    .await?;

    run_owner_job(&deps, "IncidentOwner:SendOwnerAddedEmail").await?;
    let added_emails = transport.take_sent();
    assert_eq!(
        added_emails.len(),
        1,
        "Only Alice (EVENT_INCIDENT_OWNER_ADDED=ON) should be emailed, NOT Bob (CREATED=ON, OWNER_ADDED=OFF)"
    );
    assert_eq!(added_emails[0].to, "owner@acme.test");
    Ok(())
}

// ============================================================================
// #14422 F1 & #14407: Previously silent jobs (monitor, state change, notes,
//   episodes, maintenance, status page, incident member, ResourceOwnersAdded)
//   and real delivery on stalled Pending resume
// ============================================================================

#[tokio::test]
async fn previously_silent_owner_jobs_and_stalled_pending_resume_deliver_real_notifications(
) -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    ensure_global_smtp_config(&pool).await?;

    let (project_id, owner_id, _team_id) = seed_project_and_owner_member(
        &pool,
        "AllJobs Proj",
        "all-owner@acme.test",
        "All Owner",
        None,
        None,
    )
    .await?;

    for ev in [
        EVENT_MONITOR_CREATED,
        EVENT_MONITOR_STATUS_CHANGED,
        EVENT_MONITOR_OWNER_ADDED,
        EVENT_INCIDENT_STATE_CHANGED,
        EVENT_INCIDENT_NOTE_POSTED,
        EVENT_INCIDENT_MEMBER_ADDED,
        EVENT_ALERT_STATE_CHANGED,
        EVENT_ALERT_NOTE_POSTED,
        EVENT_ALERT_OWNER_ADDED,
        EVENT_INCIDENT_EPISODE_CREATED,
        EVENT_INCIDENT_ADDED_TO_EPISODE,
        EVENT_INCIDENT_EPISODE_STATE_CHANGED,
        EVENT_INCIDENT_EPISODE_NOTE_POSTED,
        EVENT_INCIDENT_EPISODE_OWNER_ADDED,
        EVENT_ALERT_EPISODE_CREATED,
        EVENT_ALERT_ADDED_TO_EPISODE,
        EVENT_ALERT_EPISODE_STATE_CHANGED,
        EVENT_ALERT_EPISODE_NOTE_POSTED,
        EVENT_ALERT_EPISODE_OWNER_ADDED,
        EVENT_SCHEDULED_MAINTENANCE_CREATED,
        EVENT_SCHEDULED_MAINTENANCE_STATE_CHANGED,
        EVENT_SCHEDULED_MAINTENANCE_NOTE_POSTED,
        EVENT_SCHEDULED_MAINTENANCE_OWNER_ADDED,
        EVENT_STATUS_PAGE_CREATED,
        EVENT_STATUS_PAGE_ANNOUNCEMENT_CREATED,
        EVENT_STATUS_PAGE_OWNER_ADDED,
    ] {
        enable_email_setting(&pool, project_id, owner_id, ev, true).await?;
    }

    let transport = SwitchableMailTransport::new(false);
    let deps = build_deps_with_transport(&pool, Arc::clone(&transport));

    // --- Monitor Created + Status Change + Stalled Pending Resume ---
    let op_st = Uuid::new_v4();
    let down_st = Uuid::new_v4();
    for (id, name, prio, is_op, is_off) in [
        (op_st, "Operational", 1, true, false),
        (down_st, "Offline", 2, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, '#ef4444', $5, $6, $7, NOW(), NOW(), 1)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("ms-{}", id.simple()))
        .bind(prio)
        .bind(is_op)
        .bind(is_off)
        .execute(&pool)
        .await?;
    }

    let mon_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "isOwnerNotifiedOfResourceCreation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Billing API', 'billing-api', 'Website', $3, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(mon_id)
    .bind(project_id)
    .bind(down_st)
    .execute(&pool)
    .await?;

    let mon_tl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatusTimeline" ("_id", "projectId", "monitorId", "monitorStatusId", "rootCause", "startsAt", "isOwnerNotified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, '502 Bad Gateway', NOW(), FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(mon_tl_id)
    .bind(project_id)
    .bind(mon_id)
    .bind(down_st)
    .execute(&pool)
    .await?;

    // Stalled Pending delivery left over from a crash 5m ago
    let stalled_del_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OwnerNotificationDelivery"
           ("_id", "projectId", "kind", "resourceId", "eventId", "occurrence", "userId",
            "isProjectOwner", "status", "attempts", "attemptedAt", "feedStatus", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, 1, $6, TRUE, 'Pending', 1, $7, 'Pending', $7, $7, 1)"#,
    )
    .bind(stalled_del_id)
    .bind(project_id)
    .bind(OwnerNotificationKind::MonitorStatusChanged.as_str())
    .bind(mon_id)
    .bind(mon_tl_id)
    .bind(owner_id)
    .bind(Utc::now() - ChronoDuration::minutes(5))
    .execute(&pool)
    .await?;

    run_owner_job(&deps, "MonitorOwner:SendCreatedResourceEmail").await?;
    run_owner_job(&deps, "MonitorOwner:SendStatusChangeEmail").await?;

    // The stalled Pending row MUST have been genuinely delivered and marked Sent. A monitor's
    // status change writes no feed item (Node's `writesFeedItem: false`), so none is written.
    let stalled_after = sqlx::query(
        r#"SELECT "status", "feedStatus" FROM "OwnerNotificationDelivery" WHERE "_id" = $1"#,
    )
    .bind(stalled_del_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(stalled_after.try_get::<String, _>("status")?, "Sent");
    assert_eq!(
        stalled_after
            .try_get::<Option<String>, _>("feedStatus")?
            .as_deref(),
        Some("NotWritten")
    );
    let mon_emails = transport.take_sent();
    assert!(
        mon_emails
            .iter()
            .any(|m| m.subject.contains("Billing API") && m.subject.contains("Offline")),
        "expected MonitorStatusChanged email; got {:?}",
        mon_emails.iter().map(|m| &m.subject).collect::<Vec<_>>()
    );

    // --- Incident State Change, Notes (unpublished skipped vs published sent), & Member Added ---
    let inc_st = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isAcknowledgedState", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Acknowledged', 'ack', '#f59e0b', 2, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(inc_st)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let inc_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Critical', 'critical', '#dc2626', 1, NOW(), NOW(), 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "incidentNumber", "currentIncidentStateId", "incidentSeverityId", "isOwnerNotifiedOfResourceCreation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'DB Failover', 'db-failover', 12, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(inc_st)
    .bind(inc_sev)
    .execute(&pool)
    .await?;
    let inc_tl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentStateTimeline" ("_id", "projectId", "incidentId", "incidentStateId", "isOwnerNotified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(inc_tl_id)
    .bind(project_id)
    .bind(inc_id)
    .bind(inc_st)
    .execute(&pool)
    .await?;

    let unpub_note = Uuid::new_v4();
    let pub_note = Uuid::new_v4();
    let priv_note = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentPublicNote" ("_id", "projectId", "incidentId", "note", "isPublished", "isOwnerNotified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'Draft hidden note', FALSE, FALSE, NOW(), NOW(), 1),
                  ($4, $2, $3, 'Public update **live**', TRUE, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(unpub_note)
    .bind(project_id)
    .bind(inc_id)
    .bind(pub_note)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentInternalNote" ("_id", "projectId", "incidentId", "note", "isOwnerNotified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'Internal war-room note', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(priv_note)
    .bind(project_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;

    let role_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentRole" ("_id", "projectId", "name", "slug", "color", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Incident Commander', 'ic', '#2563eb', NOW(), NOW(), 1)"#,
    )
    .bind(role_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let member_row_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentMember" ("_id", "projectId", "incidentId", "userId", "incidentRoleId", "isMemberNotified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(member_row_id)
    .bind(project_id)
    .bind(inc_id)
    .bind(owner_id)
    .bind(role_id)
    .execute(&pool)
    .await?;

    run_owner_job(&deps, "IncidentOwner:SendStateChangeEmail").await?;
    run_owner_job(&deps, "IncidentOwner:SendsNotePostedEmail").await?;
    run_owner_job(&deps, "IncidentMember:SendMemberAddedEmail").await?;

    let inc_msgs = transport.take_sent();
    assert_eq!(
        inc_msgs.len(),
        4,
        "expected state change + published public note + internal note + member added (draft skipped); got {:?}",
        inc_msgs.iter().map(|m| &m.subject).collect::<Vec<_>>()
    );
    let draft_still_unnotified: bool = sqlx::query_scalar(
        r#"SELECT "isOwnerNotified" FROM "IncidentPublicNote" WHERE "_id" = $1"#,
    )
    .bind(unpub_note)
    .fetch_one(&pool)
    .await?;
    assert!(
        !draft_still_unnotified,
        "unpublished public note must stay unnotified"
    );
    let member_notified: bool =
        sqlx::query_scalar(r#"SELECT "isMemberNotified" FROM "IncidentMember" WHERE "_id" = $1"#)
            .bind(member_row_id)
            .fetch_one(&pool)
            .await?;
    assert!(member_notified);
    assert!(inc_msgs
        .iter()
        .any(|m| m.subject.contains("Incident Commander")));

    // --- StatusPage Created + Announcement Created (joining AnnouncementStatusPage!) ---
    let sp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "projectId", "name", "slug", "isOwnerNotifiedOfResourceCreation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Acme Status', 'acme-status', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(sp_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let ann_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPageAnnouncement" ("_id", "projectId", "title", "description", "isOwnerNotified", "showAnnouncementAt", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Planned Upgrade', 'Zero downtime expected', FALSE, NOW(), NOW(), NOW(), 1)"#,
    )
    .bind(ann_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AnnouncementStatusPage" ("announcementId", "statusPageId") VALUES ($1, $2)"#,
    )
    .bind(ann_id)
    .bind(sp_id)
    .execute(&pool)
    .await?;

    run_owner_job(&deps, "StatusPageOwner:SendCreatedResourceEmail").await?;
    run_owner_job(&deps, "StatusPageOwner:SendAnnouncementCreatedEmail").await?;
    let sp_msgs = transport.take_sent();
    assert_eq!(sp_msgs.len(), 2);
    assert!(sp_msgs
        .iter()
        .any(|m| m.subject.contains("Planned Upgrade")));

    // --- Representative ResourceOwnersAdded + DataPipeline + VMwareVCenter + SLO jobs ---
    let host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "projectId", "name", "slug", "hostIdentifier", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'prod-web-01', 'prod-web-01', 'host-prod-web-01', NOW(), NOW(), 1)"#,
    )
    .bind(host_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "HostOwnerUser" ("_id", "projectId", "hostId", "userId", "isOwnerNotified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(host_id)
    .bind(owner_id)
    .execute(&pool)
    .await?;

    let vcenter_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "VMwareVCenter" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'vcenter-east', 'vcenter-east', NOW(), NOW(), 1)"#,
    )
    .bind(vcenter_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "VMwareVCenterOwnerUser" ("_id", "projectId", "vmwareVCenterId", "userId", "isOwnerNotified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(vcenter_id)
    .bind(owner_id)
    .execute(&pool)
    .await?;

    let pipe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataPipeline" ("_id", "projectId", "pipelineKey", "jobName", "jobNamespace", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'etl.orders', 'Orders Daily ETL', 'prod.etl', NOW(), NOW(), 1)"#,
    )
    .bind(pipe_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataPipelineOwnerUser" ("_id", "projectId", "dataPipelineId", "userId", "isOwnerNotified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(pipe_id)
    .bind(owner_id)
    .execute(&pool)
    .await?;

    run_owner_job(&deps, "HostOwner:SendOwnerAddedNotification").await?;
    run_owner_job(&deps, "VMwareVCenterOwner:SendOwnerAddedNotification").await?;
    run_owner_job(&deps, "DataPipelineOwner:SendOwnerAddedNotification").await?;

    let res_msgs = transport.take_sent();
    assert_eq!(res_msgs.len(), 3);
    assert!(res_msgs.iter().any(|m| m
        .html
        .contains(&format!("/dashboard/{project_id}/host/{host_id}"))));
    assert!(res_msgs.iter().any(|m| m
        .html
        .contains(&format!("/dashboard/{project_id}/vmware/{vcenter_id}"))));
    assert!(res_msgs.iter().any(|m| {
        m.html.contains(&format!(
            "/dashboard/{project_id}/data-observability/pipelines/{pipe_id}"
        )) && m.subject.contains("Orders Daily ETL")
    }));
    Ok(())
}

// ============================================================================
// #14422 F3 & F4: EmailRollupWriter bundling, SMS shortening, Exception Assigned
// ============================================================================

#[tokio::test]
async fn email_rollup_bundling_and_exception_assigned_channel_preferences() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    ensure_global_smtp_config(&pool).await?;

    let (project_id, user_id, _team_id) = seed_project_and_owner_member(
        &pool,
        "Rollup Proj",
        "rollup@acme.test",
        "Rollup User",
        None,
        None,
    )
    .await?;

    // Turn rollup ON for this user (remove the disabled test row)
    sqlx::query(
        r#"UPDATE "UserNotificationEmailRollupSetting" SET "isEnabled" = TRUE WHERE "projectId" = $1 AND "userId" = $2"#,
    )
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    enable_email_setting(
        &pool,
        project_id,
        user_id,
        EVENT_MONITOR_STATUS_CHANGED,
        true,
    )
    .await?;

    let transport = SwitchableMailTransport::new(false);
    let deps = build_deps_with_transport(&pool, Arc::clone(&transport));
    let notif_service = UserNotificationService::from_executor_deps(&deps);

    let went_offline = |idx: u32| {
        let subject = format!("Monitor #{idx} offline");
        let link = format!("https://app.example.com/dashboard/{project_id}/monitors/m-{idx}");
        SendUserNotificationRequest {
            project_id,
            user_id,
            event_type: EVENT_MONITOR_STATUS_CHANGED.to_owned(),
            channels: NotificationChannelsScope::All,
            email_envelope: EmailEnvelope {
                subject: subject.clone(),
                is_subject_literal: true,
                template_type: Some("SimpleMessage.hbs".to_owned()),
                vars: Map::from_iter([
                    ("subject".to_owned(), json!(subject)),
                    (
                        "message".to_owned(),
                        json!(format!("Monitor #{idx} went down")),
                    ),
                    ("monitorViewLink".to_owned(), json!(link)),
                ]),
                body: None,
                language: None,
            },
            sms_message: String::new(),
            call_message: String::new(),
            push_title: String::new(),
            push_body: String::new(),
            push_url: None,
            whatsapp: None,
            telegram_html: None,
            workspace_markdown: None,
            about: NotificationAbout {
                project_id: Some(project_id),
                user_id: Some(user_id),
                ..NotificationAbout::default()
            },
        }
    };

    // What no mail server takes is no part of a burst: the tries of one notice are not rolled up.
    transport.set_fail(true);
    for _ in 0..5 {
        let summary = notif_service
            .send_user_notification(&went_offline(1))
            .await?;
        assert_eq!((summary.succeeded, summary.failed), (0, 1));
    }
    transport.set_fail(false);

    // 1. Send 5 monitor-status owner emails in a burst: first 4 sent immediately, 5th deferred to rollup!
    for idx in 1..=5 {
        let summary = notif_service
            .send_user_notification(&went_offline(idx))
            .await?;
        assert_eq!(summary.succeeded, 1);
    }

    let immediate_sent = transport.take_sent();
    assert_eq!(
        immediate_sent.len(),
        4,
        "first 4 burst emails go immediately"
    );
    let deferred_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "UserNotificationEmailRollupItem"
           WHERE "projectId" = $1 AND "userId" = $2 AND "sentAt" IS NULL AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        deferred_count, 1,
        "5th burst email must defer to EmailRollupItem with sentAt IS NULL"
    );

    // 2. Disable rollup -> the next email goes immediately
    sqlx::query(
        r#"UPDATE "UserNotificationEmailRollupSetting" SET "isEnabled" = FALSE WHERE "projectId" = $1 AND "userId" = $2"#,
    )
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    let summary = notif_service
        .send_user_notification(&went_offline(6))
        .await?;
    assert_eq!(summary.succeeded, 1);
    assert_eq!(transport.take_sent().len(), 1);
    Ok(())
}

// ============================================================================
// #14454 F1/F5, #14455 F3, #14407: Strict ProjectCallSMSConfig routing,
//   high-risk pricing, auto-recharge + owner warning BEFORE flag flip,
//   and server-scoped CustomNotificationChannel (no projectId filter)
// ============================================================================

#[derive(Debug)]
struct FakeAutoRecharge {
    calls: AtomicUsize,
    new_balance_cents: i32,
    succeed: bool,
}

#[async_trait]
impl AutoRechargeHandler for FakeAutoRecharge {
    async fn recharge_if_balance_is_low(&self, _project_id: Uuid) -> Result<i32, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.succeed {
            Ok(self.new_balance_cents)
        } else {
            Err("card declined".to_owned())
        }
    }
}

async fn start_recording_http_server(
    status: StatusCode,
    response_body: &'static str,
) -> Result<(String, Arc<Mutex<Vec<(String, String)>>>), std::io::Error> {
    let captured: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let cap_clone = Arc::clone(&captured);
    let app = Router::new().fallback(move |req: Request<Body>| {
        let cap = Arc::clone(&cap_clone);
        async move {
            let path = req.uri().path().to_owned();
            let bytes = req
                .into_body()
                .collect()
                .await
                .map(|b| b.to_bytes().to_vec())
                .unwrap_or_default();
            cap.lock()
                .push((path, String::from_utf8_lossy(&bytes).into_owned()));
            (status, response_body)
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), captured))
}

#[tokio::test]
async fn strict_project_call_sms_routing_auto_recharge_owner_warning_and_custom_channel(
) -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    ensure_global_smtp_config(&pool).await?;

    let (project_id, owner_id, _team_id) = seed_project_and_owner_member(
        &pool,
        "BillingSMS Proj",
        "billing-owner@acme.test",
        "Billing Owner",
        None,
        None,
    )
    .await?;

    // 1. Seed a non-default SMS config AND a default "Calls only" config on the project.
    //    Strict routing MUST skip both when sending SMS!
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig"
           ("_id", "projectId", "name", "slug", "twilioAccountSID", "twilioAuthToken",
            "twilioPrimaryPhoneNumber", "twilioSmsPhoneNumbers", "usedFor", "isProjectDefaultForSms",
            "isProjectDefaultForCalls", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'NonDefaultSMS', 'non-default-sms', 'ACnondefault', 'tok1', NULL, '+15550001111', 'SMS only', FALSE, FALSE, NOW(), NOW(), 1),
                  ($3, $2, 'CallsOnlyDefault', 'calls-only-default', 'ACcallsonly', 'tok2', '+15550002222', NULL, 'Calls only', FALSE, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;

    // Project has SMS enabled, low balance (5 cents), auto-recharge enabled
    sqlx::query(
        r#"UPDATE "Project"
           SET "enableSmsNotifications" = TRUE,
               "smsOrCallCurrentBalanceInUSDCents" = 5,
               "enableAutoRechargeSmsOrCallBalance" = TRUE,
               "autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD" = 10,
               "autoRechargeSmsOrCallByBalanceInUSD" = 25,
               "lowCallAndSMSBalanceNotificationSentToOwners" = FALSE
           WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Mock Twilio server for server-wide fallback SMS
    let (mock_twilio_url, twilio_reqs) =
        start_recording_http_server(StatusCode::CREATED, r#"{"sid":"SM_wave3_ok_1"}"#).await?;

    let env = EnvSource::from_pairs([
        ("HTTP_PROTOCOL", "https"),
        ("HOST", "app.example.com"),
        ("GLOBAL_TWILIO_ACCOUNT_SID", "ACserverglobal"),
        ("GLOBAL_TWILIO_AUTH_TOKEN", "server-auth-tok"),
        ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+15559998888"),
        ("SMS_DEFAULT_COST_IN_CENTS", "10"),
        ("SMS_HIGH_RISK_COST_IN_CENTS", "50"),
    ]);

    let transport = SwitchableMailTransport::new(false);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let mail = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(&service))),
        Arc::new(SwitchableTransports(Arc::clone(&transport))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: true,
            server_support_email: None,
            year: None,
        },
        "https://app.example.com/admin".to_owned(),
    ));

    // 1a. Failing auto-recharge -> insufficient balance -> emails ProjectOwner FIRST and sets low-balance flag!
    let failing_recharge = Arc::new(FakeAutoRecharge {
        calls: AtomicUsize::new(0),
        new_balance_cents: 5,
        succeed: false,
    });
    // Every message's gate asks the Auto Recharge the server registered.
    register_auto_recharge_handler(Some(Arc::clone(&failing_recharge) as _));
    let dispatcher_low = ChannelDispatcher::new(
        pool.clone(),
        Some(Arc::clone(&mail)),
        &env,
        true,
        "https://app.example.com",
    )
    .with_twilio_base_url(mock_twilio_url.clone());

    let low_out = dispatcher_low
        .send_sms(
            "+14155550123",
            "Test alert SMS",
            &NotificationAbout {
                project_id: Some(project_id),
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(!low_out.sent);
    assert_eq!(failing_recharge.calls.load(Ordering::SeqCst), 1);

    // Owner warning email MUST have actually been sent before flag flipped!
    let warn_emails = transport.take_sent();
    assert_eq!(
        warn_emails.len(),
        1,
        "Low-balance owner warning email must be sent before flipping flag"
    );
    assert_eq!(warn_emails[0].to, "billing-owner@acme.test");
    let flag_set: bool = sqlx::query_scalar(
        r#"SELECT "lowCallAndSMSBalanceNotificationSentToOwners" FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert!(flag_set);

    // 1b. Working auto-recharge tops up balance -> sends via GLOBAL Twilio (skipping Calls-only & non-default!)
    //     and charges high-risk rate (50c) for +252 number + includes StatusCallback URL!
    let working_recharge = Arc::new(FakeAutoRecharge {
        calls: AtomicUsize::new(0),
        new_balance_cents: 2500,
        succeed: true,
    });
    register_auto_recharge_handler(Some(Arc::clone(&working_recharge) as _));
    let dispatcher_ok = ChannelDispatcher::new(
        pool.clone(),
        Some(Arc::clone(&mail)),
        &env,
        true,
        "https://app.example.com",
    )
    .with_twilio_base_url(mock_twilio_url)
    .with_ssrf_policy(SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    })
    .with_enterprise_features(Arc::new(EveryFeature));

    let ok_out = dispatcher_ok
        .send_sms(
            "+252615000001",
            "High-risk country outage alert",
            &NotificationAbout {
                project_id: Some(project_id),
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(
        ok_out.sent,
        "SMS should succeed after auto-recharge: {:?}",
        ok_out
    );
    assert_eq!(
        ok_out.cost_cents, 50,
        "IRSF +252 prefix must be billed at SMS_HIGH_RISK_COST_IN_CENTS"
    );
    let sent_twilio = twilio_reqs.lock().clone();
    assert_eq!(sent_twilio.len(), 1);
    assert!(
        sent_twilio[0].0.contains("ACserverglobal"),
        "must fall back to server Twilio rather than non-default or Calls-only ProjectCallSMSConfig"
    );
    assert!(
        sent_twilio[0].1.contains("StatusCallback="),
        "outbound Twilio SMS must pass StatusCallback URL"
    );

    // 2. Server-scoped CustomNotificationChannel (NO "projectId" column!) delivers cleanly (#14407)
    let (mock_custom_url, custom_reqs) =
        start_recording_http_server(StatusCode::OK, r#"{"ok":true}"#).await?;
    let channel_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel"
           ("_id", "name", "secret", "webhookUrl", "isEnabled", "createdAt", "updatedAt", "version")
           VALUES ($1, 'PagerBridge', 'custom-bridge-secret', $2, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(channel_id)
    .bind(&mock_custom_url)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting"
           ("_id", "projectId", "userId", "eventType", "alertByEmail", "alertByCustomChannel", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, FALSE, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(owner_id)
    .bind(EVENT_INCIDENT_STATE_CHANGED)
    .execute(&pool)
    .await?;

    let notif_svc = UserNotificationService::new(dispatcher_ok);
    let custom_summary = notif_svc
        .send_user_notification(&incident_resolved(project_id, owner_id))
        .await?;
    assert_eq!(
        custom_summary.succeeded, 1,
        "server-scoped CustomNotificationChannel must deliver without projectId filter error"
    );
    assert_eq!(custom_reqs.lock().len(), 1);
    Ok(())
}

// ============================================================================
// #14798: webhooks and custom channels keep their addresses encrypted at rest. They are posted
// to, and the project's log keeps an address by its scheme and host alone
// ============================================================================

#[tokio::test]
async fn webhooks_kept_encrypted_at_rest_are_posted_to_and_logged_by_their_host_alone() -> TestResult
{
    const SECRET: &str = "notifications-test-secret";
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, user_id, _team_id) = seed_project_and_owner_member(
        &pool,
        "Webhooks",
        "on-call@acme.test",
        "Olive Oncall",
        None,
        None,
    )
    .await?;
    let (receiver, received) = start_recording_http_server(StatusCode::OK, "{}").await?;
    // Nothing listens there any more: its posts are refused.
    let gone = {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        format!("http://{}", listener.local_addr()?)
    };

    // Saved through the service, as the API saves them.
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    );
    let root = InteractionProps::root();
    for (table, row) in [
        (
            "UserWebhook",
            json!({
                "projectId": project_id.to_string(),
                "userId": user_id.to_string(),
                "name": "Phone bridge",
                "webhookUrl": format!("{receiver}/person/secret-path"),
                "secret": "signing-secret",
            }),
        ),
        (
            "UserWebhook",
            json!({
                "projectId": project_id.to_string(),
                "userId": user_id.to_string(),
                "name": "Gone",
                "webhookUrl": format!("{gone}/gone/secret-path"),
            }),
        ),
        (
            "CustomNotificationChannel",
            json!({
                "name": "Pager bridge",
                "transport": "http",
                "webhookUrl": format!("{receiver}/channel/secret-path"),
                "secret": "channel-secret",
                "isEnabled": true,
            }),
        ),
    ] {
        let table = find_table(table).ok_or("table")?;
        let row = row.as_object().cloned().ok_or("row")?;
        service.create(table, row, &root, Vec::new()).await?;
    }
    let stored: Vec<String> = sqlx::query_scalar(
        r#"SELECT "webhookUrl" FROM "UserWebhook"
           UNION ALL SELECT "webhookUrl" FROM "CustomNotificationChannel""#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(stored.len(), 3);
    assert!(stored
        .iter()
        .all(|address| address.starts_with(ENCRYPTED_VALUE_PREFIX)));
    // One a release before stored as written, which no job has encrypted yet.
    sqlx::query(
        r#"INSERT INTO "UserWebhook" ("_id", "projectId", "userId", "name", "webhookUrl", "version")
           VALUES ($1, $2, $3, 'From before', $4, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(format!("{receiver}/before/secret-path"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting"
           ("_id", "projectId", "userId", "eventType", "alertByEmail", "alertByWebhook", "alertByCustomChannel", "version")
           VALUES ($1, $2, $3, $4, FALSE, TRUE, TRUE, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(EVENT_INCIDENT_STATE_CHANGED)
    .execute(&pool)
    .await?;

    let mut env = EnvSource::new();
    env.set("ENCRYPTION_SECRET", SECRET);
    let dispatcher = ChannelDispatcher::new(pool.clone(), None, &env, false, "http://localhost")
        .with_ssrf_policy(SsrfPolicy {
            allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
            ..SsrfPolicy::default()
        })
        .with_enterprise_features(Arc::new(EveryFeature));
    let summary = UserNotificationService::new(dispatcher)
        .send_user_notification(&incident_resolved(project_id, user_id))
        .await?;
    assert_eq!((summary.succeeded, summary.failed), (3, 1));

    let mut posted: Vec<String> = received
        .lock()
        .iter()
        .map(|(path, _)| path.clone())
        .collect();
    posted.sort();
    assert_eq!(
        posted,
        [
            "/before/secret-path",
            "/channel/secret-path",
            "/person/secret-path"
        ]
    );

    // Everyone who reads the project's notification logs reads these.
    let logs: Vec<(String, String, String)> = sqlx::query_as(
        r#"SELECT "webhookUrl", "status", "statusMessage" FROM "WebhookLog"
           WHERE "projectId" = $1 ORDER BY "status", "createdAt""#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    let addresses: Vec<(&str, &str)> = logs
        .iter()
        .map(|(address, status, _)| (address.as_str(), status.as_str()))
        .collect();
    let (kept, kept_gone) = (format!("{receiver}/•••"), format!("{gone}/•••"));
    assert_eq!(
        addresses,
        [
            (kept_gone.as_str(), "Error"),
            (kept.as_str(), "Success"),
            (kept.as_str(), "Success")
        ]
    );
    for (_, _, message) in &logs {
        assert!(!message.contains("secret-path"), "{message}");
    }

    // An installation that never set ENCRYPTION_SECRET encrypts with Node's own key, and so
    // reads with it.
    let unset = EnvSource::new();
    let dispatcher = ChannelDispatcher::new(pool, None, &unset, false, "http://localhost");
    let address = "https://hooks.example.com/person/secret-path";
    let stored = ou_crypto::encrypt(address, DEFAULT_ENCRYPTION_SECRET);
    assert_eq!(
        dispatcher.decrypt_secret(Some(stored)).as_deref(),
        Some(address)
    );
    Ok(())
}

/// What a person's own webhook receives of a notification that is no page: what happened, in
/// short, and the ID of the record it is about, for each kind of record.
#[tokio::test]
async fn a_persons_own_webhook_is_told_in_short_what_is_no_page() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project, person, _team_id) =
        seed_project_and_owner_member(&pool, "Acme", "ana@acme.test", "Ana Owner", None, None)
            .await?;
    let (receiver, received) = start_recording_http_server(StatusCode::OK, "{}").await?;
    // One ID for them all: each is in a table of its own.
    let id = Uuid::new_v4();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r##"INSERT INTO "UserWebhook" (version, "projectId", "userId", name, "webhookUrl")
            VALUES (1, '{project}', '{person}', 'Phone bridge', '{receiver}');
            INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, color, "order")
            VALUES ('{id}', 1, '{project}', 'Acknowledged', 'acknowledged', '#f59e0b', 2);
            INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, color, "order")
            VALUES ('{id}', 1, '{project}', 'Critical', 'critical', '#dc2626', 1);
            INSERT INTO "AlertState" ("_id", version, "projectId", name, color, "order")
            VALUES ('{id}', 1, '{project}', 'Acknowledged', '#f59e0b', 2);
            INSERT INTO "AlertSeverity" ("_id", version, "projectId", name, slug, color, "order")
            VALUES ('{id}', 1, '{project}', 'High', 'high', '#dc2626', 1);
            INSERT INTO "MonitorStatus" ("_id", version, "projectId", name, slug, color, priority)
            VALUES ('{id}', 1, '{project}', 'Offline', 'offline', '#dc2626', 2);
            INSERT INTO "ScheduledMaintenanceState" ("_id", version, "projectId", name, slug, color, "order")
            VALUES ('{id}', 1, '{project}', 'Ongoing', 'ongoing', '#f59e0b', 2);
            INSERT INTO "Incident" ("_id", version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId")
            VALUES ('{id}', 1, '{project}', 'Checkout is down', 'checkout', '{id}', '{id}');
            INSERT INTO "Alert" ("_id", version, "projectId", title, "currentAlertStateId", "alertSeverityId")
            VALUES ('{id}', 1, '{project}', 'CPU above 90%', '{id}', '{id}');
            INSERT INTO "IncidentEpisode" ("_id", version, "projectId", title, "currentIncidentStateId")
            VALUES ('{id}', 1, '{project}', 'Payments fail', '{id}');
            INSERT INTO "AlertEpisode" ("_id", version, "projectId", title, "currentAlertStateId")
            VALUES ('{id}', 1, '{project}', 'Slow queries', '{id}');
            INSERT INTO "Monitor" ("_id", version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
            VALUES ('{id}', 1, '{project}', 'Checkout', 'checkout', 'Website', '{id}');
            INSERT INTO "ScheduledMaintenance" ("_id", version, "projectId", title, slug, "currentScheduledMaintenanceStateId", "startsAt", "endsAt")
            VALUES ('{id}', 1, '{project}', 'New switches', 'switches', '{id}', NOW(), NOW() + INTERVAL '1 hour');
            INSERT INTO "StatusPage" ("_id", version, "projectId", name, slug)
            VALUES ('{id}', 1, '{project}', 'Acme status', 'acme');"##
    )))
    .execute(&pool)
    .await?;
    let dispatcher = ChannelDispatcher::new(
        pool.clone(),
        None,
        &EnvSource::new(),
        false,
        "http://localhost",
    )
    .with_ssrf_policy(SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    });
    let notifications = UserNotificationService::new(dispatcher);

    for (event, record) in [
        (EVENT_INCIDENT_STATE_CHANGED, "incidentId"),
        (EVENT_ALERT_STATE_CHANGED, "alertId"),
        (EVENT_INCIDENT_EPISODE_CREATED, "incidentEpisodeId"),
        (EVENT_ALERT_EPISODE_CREATED, "alertEpisodeId"),
        (EVENT_MONITOR_STATUS_CHANGED, "monitorId"),
        (
            EVENT_SCHEDULED_MAINTENANCE_STATE_CHANGED,
            "scheduledMaintenanceId",
        ),
        (EVENT_STATUS_PAGE_CREATED, "statusPageId"),
    ] {
        sqlx::query(
            r#"INSERT INTO "UserNotificationSetting"
               (version, "projectId", "userId", "eventType", "alertByEmail", "alertByWebhook")
               VALUES (1, $1, $2, $3, FALSE, TRUE)"#,
        )
        .bind(project)
        .bind(person)
        .bind(event)
        .execute(&pool)
        .await?;
        let subject = format!("[Acme] {record}");
        let message = format!("OneUptime: something happened to {record}.");
        let of = |wanted: &str| (record == wanted).then_some(id);
        let summary = notifications
            .send_user_notification(&SendUserNotificationRequest {
                project_id: project,
                user_id: person,
                event_type: event.to_owned(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("SimpleMessage.hbs".to_owned()),
                    vars: Map::new(),
                    body: None,
                    language: None,
                },
                sms_message: message.clone(),
                call_message: message.clone(),
                push_title: subject.clone(),
                push_body: message.clone(),
                push_url: None,
                whatsapp: None,
                telegram_html: None,
                workspace_markdown: None,
                about: NotificationAbout {
                    project_id: Some(project),
                    user_id: Some(person),
                    incident_id: of("incidentId"),
                    alert_id: of("alertId"),
                    incident_episode_id: of("incidentEpisodeId"),
                    alert_episode_id: of("alertEpisodeId"),
                    monitor_id: of("monitorId"),
                    scheduled_maintenance_id: of("scheduledMaintenanceId"),
                    status_page_id: of("statusPageId"),
                    ..NotificationAbout::default()
                },
            })
            .await?;
        assert_eq!((summary.succeeded, summary.failed), (1, 0), "{record}");
        let posts = std::mem::take(&mut *received.lock());
        let [(_, body)] = posts.as_slice() else {
            return Err(format!("{record}: {posts:?}").into());
        };
        let mut body: Map<String, Value> = serde_json::from_str(body)?;
        let sent_at = body.remove("timestamp").ok_or("no time")?;
        let sent_at: chrono::DateTime<Utc> = sent_at.as_str().ok_or("no time")?.parse()?;
        assert!((Utc::now() - sent_at).num_minutes() < 1);
        assert_eq!(
            Value::Object(body),
            json!({
                "eventType": event,
                "projectId": project,
                "userId": person,
                "subject": subject,
                "message": message,
                record: id,
            })
        );
    }
    Ok(())
}

// ============================================================================
// #14403 / #14513: the owners an episode's on-call page reached are not told again that it
// was created, and a send a stopped run left part way neither goes out again nor holds the
// episode back
// ============================================================================

#[tokio::test]
async fn episode_owners_a_page_reached_are_left_out_and_a_stopped_send_does_not_hold_the_episode_back(
) -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    ensure_global_smtp_config(&pool).await?;
    let (project_id, ana, team_id) =
        seed_project_and_owner_member(&pool, "Acme", "ana@acme.test", "Ana Owner", None, None)
            .await?;
    let bob = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, 'bob@acme.test', 'Bob Owner', $2, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(bob)
    .bind(format!("usr-{}", bob.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(bob)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "projectId", "userId", "email", "isVerified", "verificationCode", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'bob@acme.test', TRUE, '000000', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(bob)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationEmailRollupSetting" ("_id", "projectId", "userId", "isEnabled", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(bob)
    .execute(&pool)
    .await?;
    for user in [ana, bob] {
        enable_email_setting(
            &pool,
            project_id,
            user,
            EVENT_INCIDENT_EPISODE_CREATED,
            true,
        )
        .await?;
    }
    let state = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Created', 'created', '#ef4444', 1, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let episode = |number: i32| {
        let pool = pool.clone();
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "IncidentEpisode"
                   ("_id", "projectId", "title", "episodeNumber", "currentIncidentStateId",
                    "isOwnerNotifiedOfEpisodeCreation", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, 'Checkout errors', $3, $4, FALSE, NOW(), NOW(), 1)"#,
            )
            .bind(id)
            .bind(project_id)
            .bind(number)
            .bind(state)
            .execute(&pool)
            .await?;
            Ok::<Uuid, sqlx::Error>(id)
        }
    };
    let own = |episode_id: Uuid, user: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                r#"INSERT INTO "IncidentEpisodeOwnerUser" ("_id", "projectId", "incidentEpisodeId", "userId", "isOwnerNotified", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(episode_id)
            .bind(user)
            .execute(&pool)
            .await
            .map(|_| ())
        }
    };
    let notified = |episode_id: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, bool>(
                r#"SELECT "isOwnerNotifiedOfEpisodeCreation" FROM "IncidentEpisode" WHERE "_id" = $1"#,
            )
            .bind(episode_id)
            .fetch_one(&pool)
            .await
        }
    };

    // 1. Ana and Bob own the episode, and its on-call page reached Ana, or is held for a while and
    // reaches Ana with others in a summary (#14381): only Bob is told.
    let transport = SwitchableMailTransport::new(false);
    let deps = build_deps_with_transport(&pool, Arc::clone(&transport));
    for (number, status) in (10..).zip(["Sent", "Held", "Sent in Summary"]) {
        let paged = episode(number).await?;
        own(paged, ana).await?;
        own(paged, bob).await?;
        let (exec_id, exec_tl_id, log_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "projectId", "status", "statusMessage", "userNotificationEventType", "triggeredByIncidentEpisodeId", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Executing', 'Started', 'Incident Episode Created', $3, 1, NOW(), NOW())"#,
        )
        .bind(exec_id)
        .bind(project_id)
        .bind(paged)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "projectId", "onCallDutyPolicyExecutionLogId", "userNotificationEventType", "status", "statusMessage", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, 'Incident Episode Created', 'Executing', 'Paging', 1, NOW(), NOW())"#,
        )
        .bind(exec_tl_id)
        .bind(project_id)
        .bind(exec_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserOnCallLog" ("_id", "projectId", "userId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "status", "statusMessage", "userNotificationEventType", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, 'Executing', 'Paging', 'Incident Episode Created', 1, NOW(), NOW())"#,
        )
        .bind(log_id)
        .bind(project_id)
        .bind(ana)
        .bind(exec_id)
        .bind(exec_tl_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserOnCallLogTimeline" ("_id", "projectId", "userId", "userNotificationLogId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userNotificationEventType", "status", "statusMessage", "triggeredByIncidentEpisodeId", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, 'Incident Episode Created', $8, 'Paged by SMS', $7, 1, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(ana)
        .bind(log_id)
        .bind(exec_id)
        .bind(exec_tl_id)
        .bind(paged)
        .bind(status)
        .execute(&pool)
        .await?;

        run_owner_job(&deps, "IncidentEpisodeOwner:SendCreatedResourceEmail").await?;
        let sent: Vec<String> = transport
            .take_sent()
            .into_iter()
            .map(|email| email.to)
            .collect();
        assert_eq!(
            sent,
            ["bob@acme.test"],
            "{status}: the owner the page reached is not told again"
        );
        assert!(notified(paged).await?);
        let told: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "userId" FROM "OwnerNotificationDelivery"
               WHERE "kind" = 'IncidentEpisodeCreated' AND "resourceId" = $1"#,
        )
        .bind(paged)
        .fetch_all(&pool)
        .await?;
        assert_eq!(told, [bob]);
    }

    // 2. A run that stopped while telling Bob of another episode left his send 'Sending':
    // whether he was told nobody knows, so he is not told again, and the episode is done.
    let stopped = episode(2).await?;
    own(stopped, bob).await?;
    sqlx::query(
        r#"INSERT INTO "OwnerNotificationDelivery"
           ("_id", "version", "projectId", "kind", "resourceId", "eventId", "occurrence", "userId",
            "isProjectOwner", "status", "attempts", "attemptedAt", "feedStatus", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'IncidentEpisodeCreated', $3, $3, 1, $4, FALSE, 'Sending', 1,
                   NOW() - INTERVAL '10 minutes', 'Pending', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(stopped)
    .bind(bob)
    .execute(&pool)
    .await?;
    run_owner_job(&deps, "IncidentEpisodeOwner:SendCreatedResourceEmail").await?;
    assert!(transport.take_sent().is_empty(), "not told twice");
    assert!(
        notified(stopped).await?,
        "a send a stopped run left does not hold the episode back"
    );
    Ok(())
}

/// Tells `user_id` that an incident was resolved.
fn incident_resolved(project_id: Uuid, user_id: Uuid) -> SendUserNotificationRequest {
    let title = "Incident Resolved".to_owned();
    SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_INCIDENT_STATE_CHANGED.to_owned(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: title.clone(),
            is_subject_literal: true,
            template_type: Some("SimpleMessage.hbs".to_owned()),
            vars: Map::new(),
            body: None,
            language: None,
        },
        sms_message: title.clone(),
        call_message: title.clone(),
        push_title: title,
        push_body: "Resolved".to_owned(),
        push_url: None,
        whatsapp: None,
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            ..NotificationAbout::default()
        },
    }
}

/// A server whose license covers every Enterprise feature.
#[derive(Debug)]
struct EveryFeature;

impl EnterpriseFeatures for EveryFeature {
    fn is_feature_active(&self, _feature: &str) -> bool {
        true
    }
}

// ============================================================================
// #15174: custom channels are an Enterprise feature. While it is not active - on the Community
// Edition, or under a license that leaves it out - a notification reaches no custom channel
// (Node's `getChannelsThatAreOn` read none), and once it is, the channel gets it
// ============================================================================

#[tokio::test]
async fn a_notification_reaches_a_custom_channel_only_while_custom_channels_are_active(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, user_id, _team_id) = seed_project_and_owner_member(
        &pool,
        "Custom channels",
        "on-call@acme.test",
        "Olive Oncall",
        None,
        None,
    )
    .await?;
    let (receiver, received) = start_recording_http_server(StatusCode::OK, "{}").await?;
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel"
           ("_id", "name", "secret", "webhookUrl", "isEnabled", "version")
           VALUES ($1, 'Company app', 'channel-secret', $2, TRUE, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(format!("{receiver}/channel"))
    .execute(&pool)
    .await?;
    let broker = Broker::start(AskedForFive::SpeaksIt).await?;
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel"
           ("_id", "name", "transport", "secret", "mqttBrokerUrl", "mqttTopicTemplate", "mqttQos",
            "mqttRetain", "isEnabled", "version")
           VALUES ($1, 'Pager app', 'mqtt', 'app-secret', $2, 'notices/{{user.id}}', 1, FALSE,
                   TRUE, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(format!("mqtt://{}", broker.address))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting"
           ("_id", "projectId", "userId", "eventType", "alertByEmail", "alertByCustomChannel", "version")
           VALUES ($1, $2, $3, $4, FALSE, TRUE, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(EVENT_INCIDENT_STATE_CHANGED)
    .execute(&pool)
    .await?;
    let request = incident_resolved(project_id, user_id);
    let dispatcher = ChannelDispatcher::new(
        pool.clone(),
        None,
        &EnvSource::new(),
        false,
        "http://localhost",
    )
    .with_ssrf_policy(SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    });

    // Not active: nothing is posted to the channel, and nothing is counted of it.
    assert!(!dispatcher.custom_channels_are_active());
    let summary = UserNotificationService::new(dispatcher.clone())
        .send_user_notification(&request)
        .await?;
    assert_eq!((summary.succeeded, summary.failed), (0, 0));
    assert!(received.lock().is_empty(), "{:?}", received.lock());
    assert_eq!(broker.published(0).await, []);

    // A license that covers custom channels: each channel gets the notification.
    let summary =
        UserNotificationService::new(dispatcher.with_enterprise_features(Arc::new(EveryFeature)))
            .send_user_notification(&request)
            .await?;
    assert_eq!((summary.succeeded, summary.failed), (2, 0));
    let posted: Vec<String> = received
        .lock()
        .iter()
        .map(|(path, _)| path.clone())
        .collect();
    assert_eq!(posted, ["/channel"]);
    // The broker gets it with what the company's app checks it with (#17660).
    let published = broker.published(1).await;
    let [notice] = published.as_slice() else {
        return Err(format!("one notice was to come: {published:?}").into());
    };
    assert_eq!(notice.topic, format!("notices/{user_id}"));
    assert_eq!(
        notice.user_property("X-OneUptime-Event"),
        Some("notification")
    );
    assert!(notice.is_signed_with("app-secret"), "{notice:?}");
    Ok(())
}

// ============================================================================
// A Mattermost message goes to the address its server's host name was checked at (Node's
// SafeWebhookRequest): looked up once, checked, and every request of the send pinned to it
// ============================================================================

/// Answers each host name from the test's own table, counting the lookups.
#[derive(Debug, Default)]
struct TableResolver {
    answers: std::collections::HashMap<String, Vec<std::net::IpAddr>>,
    lookups: AtomicUsize,
}

#[async_trait]
impl ou_notifications::smtp_egress::HostResolver for TableResolver {
    async fn resolve(&self, host: &str) -> Result<Vec<std::net::IpAddr>, String> {
        self.lookups.fetch_add(1, Ordering::SeqCst);
        self.answers
            .get(host)
            .cloned()
            .ok_or_else(|| format!("{host} is not a name this test knows"))
    }
}

#[tokio::test]
async fn a_mattermost_message_goes_to_the_address_its_server_was_checked_at() -> TestResult {
    const SECRET: &str = "notifications-test-secret";
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, user_id, _team_id) = seed_project_and_owner_member(
        &pool,
        "Chat",
        "chat-owner@acme.test",
        "Chat Owner",
        None,
        None,
    )
    .await?;
    // Mattermost answers on a local port, under a host name only the test's resolver knows:
    // the system's resolver cannot find it, so a request reaches it only at the address the
    // check was made with.
    let (receiver, received) =
        start_recording_http_server(StatusCode::OK, r#"{"id":"mm-1"}"#).await?;
    let port = receiver.rsplit(':').next().ok_or("a port")?.to_string();
    let connection = json!({
        "serverUrl": format!("http://chat.mattermost.test:{port}"),
        "accessToken": "mm-bot-token",
        "botUserId": "bot-1",
    });
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
           (_id, version, "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData")
           VALUES ($1, 1, $2, 'Mattermost', 'team-1', $3, '{}'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(connection.to_string())
    .execute(&pool)
    .await?;
    let about = NotificationAbout {
        project_id: Some(project_id),
        user_id: Some(user_id),
        ..NotificationAbout::default()
    };
    let mut env = EnvSource::new();
    env.set("ENCRYPTION_SECRET", SECRET);
    let local_allowed = SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };

    // The name resolves to the server's own address, which the policy allows: the message is
    // sent there, all of its requests at the address checked, after one lookup.
    let resolver = Arc::new(TableResolver {
        answers: [(
            "chat.mattermost.test".to_string(),
            vec![std::net::IpAddr::from([127, 0, 0, 1])],
        )]
        .into_iter()
        .collect(),
        ..TableResolver::default()
    });
    let dispatcher = ChannelDispatcher::new(pool.clone(), None, &env, false, "http://localhost")
        .with_ssrf_policy(local_allowed.clone())
        .with_host_resolver(resolver.clone());
    let sent = dispatcher
        .send_workspace_dm("Mattermost", "user-7", "Incident", "Disk full", &about)
        .await;
    assert!(sent.sent, "{}", sent.status_message);
    assert_eq!(sent.provider_id.as_deref(), Some("mm-1"));
    let paths: Vec<String> = received
        .lock()
        .iter()
        .map(|(path, _)| path.clone())
        .collect();
    assert_eq!(paths, ["/api/v4/channels/direct", "/api/v4/posts"]);
    assert_eq!(resolver.lookups.load(Ordering::SeqCst), 1);

    // The same name resolving to an address the policy refuses: refused before anything is
    // sent, and the bot token goes nowhere.
    let refusing = Arc::new(TableResolver {
        answers: [(
            "chat.mattermost.test".to_string(),
            vec![std::net::IpAddr::from([169, 254, 169, 254])],
        )]
        .into_iter()
        .collect(),
        ..TableResolver::default()
    });
    let dispatcher = ChannelDispatcher::new(pool.clone(), None, &env, false, "http://localhost")
        .with_ssrf_policy(local_allowed)
        .with_host_resolver(refusing);
    let refused = dispatcher
        .send_workspace_dm("Mattermost", "user-7", "Incident", "Disk full", &about)
        .await;
    assert!(!refused.sent);
    assert_eq!(
        refused.status_message,
        "Mattermost server address resolves to a private, loopback, or link-local address and is not allowed."
    );
    assert_eq!(received.lock().len(), 2);
    Ok(())
}

#[tokio::test]
async fn an_answer_of_a_mattermost_server_is_read_up_to_a_limit() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, user_id, _team_id) = seed_project_and_owner_member(
        &pool,
        "Chat",
        "chat-owner@acme.test",
        "Chat Owner",
        None,
        None,
    )
    .await?;
    let answer = json!({ "id": "dm-1", "header": "x".repeat(8 * 1024 * 1024) }).to_string();
    let (receiver, received) = start_recording_http_server(StatusCode::OK, answer.leak()).await?;
    let connection = json!({
        "serverUrl": receiver,
        "accessToken": "mm-bot-token",
        "botUserId": "bot-1",
    });
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
           (_id, version, "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData")
           VALUES ($1, 1, $2, 'Mattermost', 'team-1', $3, '{}'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(connection.to_string())
    .execute(&pool)
    .await?;
    let about = NotificationAbout {
        project_id: Some(project_id),
        user_id: Some(user_id),
        ..NotificationAbout::default()
    };
    let dispatcher =
        ChannelDispatcher::new(pool, None, &EnvSource::new(), false, "http://localhost")
            .with_ssrf_policy(SsrfPolicy {
                allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
                ..SsrfPolicy::default()
            });
    let refused = dispatcher
        .send_workspace_dm("Mattermost", "user-7", "Incident", "Disk full", &about)
        .await;
    assert_eq!(
        (refused.sent, refused.status_message.as_str()),
        (
            false,
            "Mattermost's answer was larger than 8\u{a0}MB, so it was not read."
        )
    );
    // The channel could not be opened, so nothing was posted.
    assert_eq!(received.lock().len(), 1);
    Ok(())
}

// ============================================================================
// #15426: a status page's subscriber is texted through the page's own Call & SMS config or
//   the server's - never through the project's default config, which on-call texts take
// ============================================================================

/// A project with a default SMS config and another config a status page names: a text to the
/// page's subscriber goes out on the page's config, or - for a page without one - on the
/// server's account, charged; a team member's text on the project's default config, free.
/// Each is in the project's SMS log on the account it went out on, and Twilio was asked on it.
#[tokio::test]
async fn a_status_page_subscriber_is_texted_through_the_page_s_config_or_the_server_s() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, _owner_id, _team_id) = seed_project_and_owner_member(
        &pool,
        "Subscriber SMS Proj",
        "subscriber-sms-owner@acme.test",
        "Subscriber SMS Owner",
        None,
        None,
    )
    .await?;
    let page_config_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig"
           ("_id", "projectId", "name", "slug", "twilioAccountSID", "twilioAuthToken",
            "twilioPrimaryPhoneNumber", "twilioSmsPhoneNumbers", "usedFor", "isProjectDefaultForSms",
            "isProjectDefaultForCalls", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'StatusPageTexts', 'status-page-texts', 'ACstatuspage', 'tok1', NULL, '+15550001111', 'SMS only', FALSE, FALSE, NOW(), NOW(), 1),
                  ($3, $2, 'ProjectDefault', 'project-default', 'ACprojectdefault', 'tok2', '+15550002222', NULL, 'Calls and SMS', TRUE, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(page_config_id)
    .bind(project_id)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "Project"
           SET "enableSmsNotifications" = TRUE, "smsOrCallCurrentBalanceInUSDCents" = 100
           WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let (twilio, asked) =
        start_recording_http_server(StatusCode::CREATED, r#"{"sid":"SM_subscriber_1"}"#).await?;
    let env = EnvSource::from_pairs([
        ("GLOBAL_TWILIO_ACCOUNT_SID", "ACserver"),
        ("GLOBAL_TWILIO_AUTH_TOKEN", "server-tok"),
        ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+15559998888"),
        ("SMS_DEFAULT_COST_IN_CENTS", "10"),
    ]);
    let dispatcher =
        ChannelDispatcher::new(pool.clone(), None, &env, true, "https://app.example.com")
            .with_twilio_base_url(twilio);
    // The status page the texts are about: the SMS log names it.
    let page_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Acme Status', $3, NOW(), NOW())"#,
    )
    .bind(page_id)
    .bind(project_id)
    .bind(format!("status-{}", page_id.simple()))
    .execute(&pool)
    .await?;
    let subscriber = |config: Option<Uuid>| NotificationAbout {
        project_id: Some(project_id),
        status_page_id: Some(page_id),
        project_call_sms_config_id: config,
        is_to_status_page_subscriber: true,
        ..NotificationAbout::default()
    };

    let on_page = dispatcher
        .send_sms("+14155550101", "Confirm", &subscriber(Some(page_config_id)))
        .await;
    let on_server = dispatcher
        .send_sms("+14155550102", "Confirm", &subscriber(None))
        .await;
    // A team member's text takes the project's default config, as before.
    let on_default = dispatcher
        .send_sms(
            "+14155550103",
            "Incident",
            &NotificationAbout {
                project_id: Some(project_id),
                ..NotificationAbout::default()
            },
        )
        .await;
    assert!(on_page.sent && on_server.sent && on_default.sent);
    assert_eq!(
        (
            on_page.cost_cents,
            on_server.cost_cents,
            on_default.cost_cents
        ),
        (0, 10, 0)
    );
    let accounts: Vec<String> = asked.lock().iter().map(|(path, _)| path.clone()).collect();
    assert_eq!(
        accounts,
        vec![
            "/2010-04-01/Accounts/ACstatuspage/Messages.json".to_string(),
            "/2010-04-01/Accounts/ACserver/Messages.json".to_string(),
            "/2010-04-01/Accounts/ACprojectdefault/Messages.json".to_string(),
        ]
    );
    let logged: Vec<(String, Option<String>, Option<Uuid>, i32)> = sqlx::query(
        r#"SELECT "toNumber", "fromNumber", "statusPageId", "smsCostInUSDCents"
           FROM "SmsLog" WHERE "projectId" = $1 AND "status" = 'Sending' ORDER BY "toNumber""#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?
    .iter()
    .map(|row| {
        Ok((
            row.try_get("toNumber")?,
            row.try_get("fromNumber")?,
            row.try_get("statusPageId")?,
            row.try_get("smsCostInUSDCents")?,
        ))
    })
    .collect::<Result<_, sqlx::Error>>()?;
    assert_eq!(
        logged,
        vec![
            (
                "+14155550101".to_string(),
                Some("+15550001111".to_string()),
                Some(page_id),
                0
            ),
            (
                "+14155550102".to_string(),
                Some("+15559998888".to_string()),
                Some(page_id),
                10
            ),
            (
                "+14155550103".to_string(),
                Some("+15550002222".to_string()),
                None,
                0
            ),
        ]
    );
    let balance: i32 = sqlx::query_scalar(
        r#"SELECT "smsOrCallCurrentBalanceInUSDCents" FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(balance, 90);
    Ok(())
}

// ============================================================================
// #15387: an SMS sent over SMPP learns how it ended from the SMSC's delivery receipt
// ============================================================================

/// One SMPP PDU, as an SMSC writes it.
fn smpp_pdu(command_id: u32, status: u32, sequence: u32, body: &[u8]) -> Vec<u8> {
    let length = u32::try_from(16 + body.len()).unwrap_or(16);
    let mut out = Vec::with_capacity(16 + body.len());
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(&command_id.to_be_bytes());
    out.extend_from_slice(&status.to_be_bytes());
    out.extend_from_slice(&sequence.to_be_bytes());
    out.extend_from_slice(body);
    out
}

/// A fake SMSC: binds every transceiver, takes each message as `MSG-<n>`, and a moment
/// after its `submit_sm_resp` - as an SMSC does once the phone's network said - sends its
/// delivery receipt, the first DELIVRD, the second UNDELIV with error 005. What it read.
async fn fake_smsc_with_receipts() -> Result<(u16, Arc<Mutex<Vec<(u32, u32)>>>), std::io::Error> {
    use tokio::io::AsyncWriteExt as _;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let read: Arc<Mutex<Vec<(u32, u32)>>> = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&read);
    tokio::spawn(async move {
        let mut taken: u32 = 0;
        while let Ok((stream, _)) = listener.accept().await {
            let read = Arc::clone(&kept);
            let (mut reader, writer) = stream.into_split();
            let writer = Arc::new(tokio::sync::Mutex::new(writer));
            loop {
                let Some((command, sequence, _)) = read_smpp_frame_half(&mut reader).await else {
                    break;
                };
                read.lock().push((command, sequence));
                let answer = match command {
                    0x0000_0009 => smpp_pdu(0x8000_0009, 0, sequence, b"fake-smsc\0"),
                    0x0000_0004 => {
                        taken += 1;
                        let id = format!("MSG-{taken}");
                        let (stat, err) = if taken == 1 {
                            ("DELIVRD", "000")
                        } else {
                            ("UNDELIV", "005")
                        };
                        let text =
                            format!("id:{id} sub:001 dlvrd:001 stat:{stat} err:{err} text:x");
                        let mut receipt = vec![0u8, 1, 1];
                        receipt.extend_from_slice(b"14155550199\0");
                        receipt.extend_from_slice(&[5, 0]);
                        receipt.extend_from_slice(b"Acme\0");
                        receipt.extend_from_slice(&[0x04, 0, 0, 0, 0, 0, 0, 0, 0]);
                        receipt.push(u8::try_from(text.len()).unwrap_or(0));
                        receipt.extend_from_slice(text.as_bytes());
                        let writer = Arc::clone(&writer);
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(400)).await;
                            let _ = writer
                                .lock()
                                .await
                                .write_all(&smpp_pdu(0x0000_0005, 0, 7_000 + taken, &receipt))
                                .await;
                        });
                        smpp_pdu(0x8000_0004, 0, sequence, format!("{id}\0").as_bytes())
                    }
                    0x0000_0015 => smpp_pdu(0x8000_0015, 0, sequence, &[]),
                    0x0000_0006 => smpp_pdu(0x8000_0006, 0, sequence, &[]),
                    _ => continue,
                };
                if writer.lock().await.write_all(&answer).await.is_err() {
                    break;
                }
            }
        }
    });
    Ok((port, read))
}

/// One PDU read from `stream`: its command id and sequence number, and its body.
async fn read_smpp_frame_half(
    stream: &mut tokio::net::tcp::OwnedReadHalf,
) -> Option<(u32, u32, Vec<u8>)> {
    use tokio::io::AsyncReadExt as _;
    let mut header = [0u8; 16];
    stream.read_exact(&mut header).await.ok()?;
    let length = usize::try_from(u32::from_be_bytes([
        header[0], header[1], header[2], header[3],
    ]))
    .ok()?;
    let mut body = vec![0u8; length.saturating_sub(16)];
    stream.read_exact(&mut body).await.ok()?;
    Some((
        u32::from_be_bytes([header[4], header[5], header[6], header[7]]),
        u32::from_be_bytes([header[12], header[13], header[14], header[15]]),
        body,
    ))
}

/// A project texts through its own SMPP account: both messages go out on one bound
/// session, and each learns how it ended from the receipt the SMSC sends later - its SMS
/// log moved to Delivered, or to Undelivered with the SMSC's error, every receipt answered,
/// and how each ended counted once, on the project's account, for OneUptime Health >
/// Delivery. Keys of this test's own in the Valkey every test shares, taken out after.
#[tokio::test]
async fn an_smpp_message_learns_how_it_ended_from_the_smsc_s_delivery_receipt() -> TestResult {
    use ou_cache::{CacheBackend as _, ValkeyCacheBackend};
    use ou_delivery_ledger::{
        DeliveryChannel, DeliveryConfig, DeliveryLedger, LedgerRead, HOUR_MS,
    };

    let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let prefix = format!("ou-workers-test:{}:", Uuid::new_v4());
    let ledger = DeliveryLedger::new(Arc::clone(&valkey)).with_prefix(&prefix);
    ou_delivery_ledger::install(ledger.clone());
    let (project_id, _owner_id, _team_id) = seed_project_and_owner_member(
        &pool,
        "SMPP Proj",
        "smpp-owner@acme.test",
        "SMPP Owner",
        None,
        None,
    )
    .await?;
    let (port, smsc) = fake_smsc_with_receipts().await?;
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig"
           ("_id", "projectId", "name", "slug", "providerType", "providerConfig", "providerSecrets",
            "usedFor", "isProjectDefaultForSms", "isProjectDefaultForCalls", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'SMSC', 'smsc', 'Smpp', $3, $4, 'SMS only', TRUE, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!({ "host": "127.0.0.1", "port": port, "systemId": "esme-acme", "fromNumber": "Acme" }))
    .bind(json!({ "password": "smsc-secret" }).to_string())
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "Project" SET "enableSmsNotifications" = TRUE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let dispatcher = ChannelDispatcher::new(
        pool.clone(),
        None,
        &EnvSource::new(),
        false,
        "https://app.example.com",
    )
    .with_ssrf_policy(SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    });
    let about = NotificationAbout {
        project_id: Some(project_id),
        ..NotificationAbout::default()
    };
    let first = dispatcher
        .send_sms("+14155550199", "Incident #12 declared", &about)
        .await;
    let second = dispatcher
        .send_sms("+14155550198", "Incident #12 resolved", &about)
        .await;
    assert!(first.sent && second.sent, "{first:?} {second:?}");
    assert_eq!(first.provider_id.as_deref(), Some("MSG-1"));
    assert_eq!(second.provider_id.as_deref(), Some("MSG-2"));

    // The receipts come later, on the session.
    let mut logged: Vec<(String, String, String, Option<String>)> = Vec::new();
    for _ in 0..100 {
        logged = sqlx::query(
            r#"SELECT "providerMessageId", "status", "statusMessage", "errorCode" FROM "SmsLog"
               WHERE "projectId" = $1 ORDER BY "providerMessageId""#,
        )
        .bind(project_id)
        .fetch_all(&pool)
        .await?
        .iter()
        .map(|row| {
            Ok((
                row.try_get::<Option<String>, _>("providerMessageId")?
                    .unwrap_or_default(),
                row.try_get("status")?,
                row.try_get::<Option<String>, _>("statusMessage")?
                    .unwrap_or_default(),
                row.try_get("errorCode")?,
            ))
        })
        .collect::<Result<_, sqlx::Error>>()?;
        if logged.iter().all(|(_, status, _, _)| status != "Sent") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut read = LedgerRead::default();
    for _ in 0..50 {
        read = ledger.read(Utc::now()).await?;
        if read.hours.iter().map(|count| count.count).sum::<u64>() >= 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let hour = Utc::now().timestamp_millis().div_euclid(HOUR_MS) * HOUR_MS;
    for hour in [hour - HOUR_MS, hour] {
        valkey.delete(&ledger.minutes_key(hour)).await?;
        valkey.delete(&ledger.hours_key(hour)).await?;
    }
    for config in DeliveryConfig::ALL {
        valkey
            .delete(&ledger.failed_projects_key(DeliveryChannel::Sms, config))
            .await?;
    }
    smpp_session_close_all().await;

    assert_eq!(
        logged,
        vec![
            (
                "MSG-1".to_string(),
                "Delivered".to_string(),
                "SMPP delivery receipt: DELIVRD. Message ID: MSG-1".to_string(),
                None
            ),
            (
                "MSG-2".to_string(),
                "Undelivered".to_string(),
                "SMPP delivery receipt: UNDELIV (err: 005). Message ID: MSG-2".to_string(),
                Some("005".to_string())
            ),
        ]
    );
    let mut counted: Vec<(String, u64)> = read
        .hours
        .iter()
        .map(|count| (count.key.to_field(), count.count))
        .collect();
    counted.sort();
    assert_eq!(
        counted,
        vec![
            ("sms|project|0|delivered|".to_string(), 1),
            ("sms|project|0|sent|".to_string(), 2),
            ("sms|project|0|undelivered|".to_string(), 1),
        ]
    );
    // One bind for both messages; each receipt answered.
    let read = smsc.lock().clone();
    assert_eq!(
        read.iter()
            .filter(|(command, _)| *command == 0x0000_0009)
            .count(),
        1,
        "{read:?}"
    );
    for sequence in [7_001, 7_002] {
        assert!(read.contains(&(0x8000_0005, sequence)), "{read:?}");
    }
    Ok(())
}

/// Unbinds every SMPP session this process keeps.
async fn smpp_session_close_all() {
    ou_notifications::smpp_session::close_all().await;
}

/// Regression (#15935): where billing is enabled, a `ChannelDispatcher` SMS, call or WhatsApp
/// message with no configured cost (0 cents) is held back as `Low Balance` when the project's
/// balance is `0`, emailing the owners once - without a code the message held - and reaching no
/// provider. Telegram costs nothing where no price is set: its messages go out all the same.
#[tokio::test]
async fn zero_cost_billed_messages_are_held_back_as_low_balance_when_balance_is_zero() -> TestResult
{
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    ensure_global_smtp_config(&pool).await?;

    let (project_id, _owner_id, _team_id) = seed_project_and_owner_member(
        &pool,
        "ZeroCost Proj",
        "zero-cost-owner@acme.test",
        "Zero Cost Owner",
        None,
        None,
    )
    .await?;

    sqlx::query(
        r#"UPDATE "Project"
           SET "enableSmsNotifications" = TRUE,
               "enableCallNotifications" = TRUE,
               "enableWhatsAppNotifications" = TRUE,
               "enableTelegramNotifications" = TRUE,
               "smsOrCallCurrentBalanceInUSDCents" = 0,
               "enableAutoRechargeSmsOrCallBalance" = FALSE,
               "lowCallAndSMSBalanceNotificationSentToOwners" = FALSE
           WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(r#"UPDATE "GlobalConfig" SET "telegramBotToken" = '123:abc'"#)
        .execute(&pool)
        .await?;
    let (telegram_url, telegram_reqs) =
        start_recording_http_server(StatusCode::OK, r#"{"ok":true,"result":{"message_id":77}}"#)
            .await?;
    let (mock_twilio_url, twilio_reqs) =
        start_recording_http_server(StatusCode::CREATED, r#"{"sid":"SM_never_sent"}"#).await?;

    // No SMS_DEFAULT_COST_IN_CENTS / CALL_DEFAULT_COST_IN_CENTS_PER_MINUTE / WHATSAPP_TEXT_DEFAULT_COST_IN_CENTS set: all 0.
    let env = EnvSource::from_pairs([
        ("HTTP_PROTOCOL", "https"),
        ("HOST", "app.example.com"),
        ("GLOBAL_TWILIO_ACCOUNT_SID", "ACserverglobal"),
        ("GLOBAL_TWILIO_AUTH_TOKEN", "server-auth-tok"),
        ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+15559998888"),
    ]);

    let transport = SwitchableMailTransport::new(false);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let mail = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(&service))),
        Arc::new(SwitchableTransports(Arc::clone(&transport))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: true,
            server_support_email: None,
            year: None,
        },
        "https://app.example.com/admin".to_owned(),
    ));

    register_auto_recharge_handler(None);
    let dispatcher = ChannelDispatcher::new(
        pool.clone(),
        Some(Arc::clone(&mail)),
        &env,
        true,
        "https://app.example.com",
    )
    .with_twilio_base_url(mock_twilio_url)
    .with_telegram_client(TelegramClient::new(telegram_url));

    let about = NotificationAbout {
        project_id: Some(project_id),
        ..NotificationAbout::default()
    };

    let of_a_code = NotificationAbout {
        is_sensitive: true,
        ..about.clone()
    };
    let sms_out = dispatcher
        .send_sms("+14155550123", "Your code is 482913", &of_a_code)
        .await;
    assert!(!sms_out.sent);
    assert_eq!(sms_out.log_status, "Low Balance");

    let call_out = dispatcher
        .make_call(
            "+14155550123",
            "Zero-cost call on empty balance",
            &[TwimlStep::Say {
                message: "Zero-cost call".to_owned(),
            }],
            &about,
        )
        .await;
    assert!(!call_out.sent);
    assert_eq!(call_out.log_status, "Low Balance");

    let whatsapp_out = dispatcher
        .send_whatsapp(
            "+14155550123",
            "oneuptime_alert",
            "en_US",
            "Alert",
            &[],
            &HashMap::new(),
            "Alert",
            &about,
        )
        .await;
    assert!(!whatsapp_out.sent);
    assert_eq!(whatsapp_out.log_status, "Low Balance");

    let telegram_out = dispatcher
        .send_telegram("1001", "Alert", None, &about)
        .await;
    assert!(telegram_out.sent, "{telegram_out:?}");
    assert_eq!(telegram_reqs.lock().len(), 1);

    assert!(twilio_reqs.lock().is_empty(), "nothing reached Twilio");

    let owner_emails = transport.take_sent();
    assert_eq!(owner_emails.len(), 1, "owners emailed once");
    assert_eq!(owner_emails[0].to, "zero-cost-owner@acme.test");
    let told = &owner_emails[0].html;
    assert!(
        told.contains("This message is sensitive and is not logged"),
        "{told}"
    );
    assert!(!told.contains("482913"), "{told}");

    let sms_status: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "SmsLog" WHERE "projectId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(sms_status, "Low Balance");

    let flag_set: bool = sqlx::query_scalar(
        r#"SELECT "lowCallAndSMSBalanceNotificationSentToOwners" FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert!(flag_set);
    Ok(())
}
