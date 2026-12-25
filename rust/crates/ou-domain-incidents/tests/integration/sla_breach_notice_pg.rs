//! `IncidentSla:CheckSlaBreaches` and `IncidentSla:SendNoteReminders` as the server runs
//! them, on an incident made the way the product makes one (its SLA comes from the incident's
//! hooks): each deadline it misses tells the incident's owners, in the words of Node's
//! `IncidentSlaBreachNotice`, by the email they actually receive; and its rule's reminder
//! notes are posted with their placeholders filled, tell no owner, and tell subscribers as
//! the incident says.

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::metadata::find_table;
use ou_db_pg::testing::ToldWorkflows;
use ou_db_pg::{
    DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::node_dates::server_date;
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::user_notifications::{
    EVENT_INCIDENT_CREATED_OWNER, EVENT_INCIDENT_NOTE_POSTED, EVENT_INCIDENT_SLA_BREACHED,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const JOB: &str = "IncidentSla:CheckSlaBreaches";
const NOTE_REMINDERS: &str = "IncidentSla:SendNoteReminders";
const SECRET: &str = "sla-breach-notice-secret";

#[derive(Debug, Default)]
struct Mailbox {
    sent: Mutex<Vec<EmailMessage>>,
}

#[derive(Debug)]
struct ToMailbox(Arc<Mailbox>);

#[async_trait]
impl MailTransport for ToMailbox {
    fn provider_name(&self) -> &'static str {
        "Mailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0.sent.lock().push(message.clone());
        Ok(Some(format!("msg-{}", Uuid::new_v4().simple())))
    }
}

#[async_trait]
impl MailTransports for ToMailbox {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(ToMailbox(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(ToMailbox(Arc::clone(&self.0)))
    }
}

/// The service the product writes records through: its model hooks give an incident its SLA.
fn service(pool: &PgPool) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    let base = ModelHookDeps::default().with_postgres(pool.clone());
    register_base_model_hooks(&mut hooks, &base)?;
    let incidents = IncidentsHookDeps::new(false)
        .with_postgres(pool.clone())
        .with_encryption_secret(SECRET);
    register_model_hooks(&mut hooks, &incidents)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

fn deps(pool: &PgPool, mailbox: &Arc<Mailbox>) -> TestResult<ExecutorDeps> {
    let service = Arc::new(service(pool)?);
    let mail = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(&service))),
        Arc::new(ToMailbox(Arc::clone(mailbox))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://app.example.com/admin".to_owned(),
    ));
    Ok(ExecutorDeps::new(
        pool.clone(),
        service,
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_env(Arc::new(EnvSource::from_pairs([
        ("HTTP_PROTOCOL", "https"),
        ("HOST", "app.example.com"),
    ])))
    .with_mail_service(mail))
}

async fn run(deps: &ExecutorDeps, job: &'static str) -> TestResult<u64> {
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_workers::register_executors(&mut registry, deps);
    ou_domain_incidents::register_executors(&mut registry, deps);
    let spec = find_job_spec(job, false).ok_or("the job is in the catalog")?;
    assert!(registry.runs(spec), "{job} runs on the server");
    let ctx = WorkerJobContext::new(job, spec.queue, json!({}), JobDeadline::none());
    Ok(registry
        .resolve(spec)
        .execute(spec, &ctx)
        .await?
        .records_processed)
}

async fn exec(pool: &PgPool, sql: &str, ids: &[Uuid]) -> TestResult {
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.to_string()));
    for id in ids {
        query = query.bind(*id);
    }
    query.execute(pool).await?;
    Ok(())
}

/// The queue the incident's hooks put their follow-up jobs on.
async fn ensure_ou_jobs_table(pool: &PgPool) -> TestResult {
    sqlx::query(
        r#"CREATE TABLE IF NOT EXISTS "ou_jobs" (
               "id" BIGSERIAL PRIMARY KEY NOT NULL,
               "queue" VARCHAR(100) NOT NULL,
               "payload" JSONB NOT NULL,
               "status" VARCHAR(32) NOT NULL DEFAULT 'queued',
               "priority" INT4 NOT NULL DEFAULT 0,
               "attempts" INT4 NOT NULL DEFAULT 0,
               "max_attempts" INT4 NOT NULL DEFAULT 5,
               "idempotency_key" VARCHAR(200) NULL,
               "available_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
               "locked_by" VARCHAR(128) NULL,
               "lease_expires_at" TIMESTAMPTZ NULL,
               "last_error" TEXT NULL,
               "created_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
               "updated_at" TIMESTAMPTZ NOT NULL DEFAULT NOW()
           )"#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// What [`seed`] made.
struct Seed {
    project: Uuid,
    ana: Uuid,
    rule: Uuid,
    incident: Uuid,
}

/// A project with an SLA rule for its critical incidents, and an incident made as the
/// product makes one (`extra` is written with it), owned by Ana.
async fn seed(pool: &PgPool, extra: Value) -> TestResult<Seed> {
    let mut incident_data = json!({
        "title": "Checkout is down",
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    incident_data.extend(extra.as_object().cloned().unwrap_or_default());
    // A project, and Ana, who owns the incident and gets "Incident created" by email: the
    // SLA breach setting she has none of yet is made from it.
    let (project, ana, team) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    exec(pool, r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version") VALUES ($1, NOW(), NOW(), 1) ON CONFLICT ("_id") DO NOTHING"#, &[Uuid::nil()]).await?;
    exec(pool, r#"UPDATE "GlobalConfig" SET "emailServerType" = 'Custom SMTP', "smtpHost" = 'smtp.test.local', "smtpPort" = 587, "smtpFromEmail" = 'alerts@oneuptime.com', "smtpFromName" = 'OneUptime' WHERE "_id" = $1"#, &[Uuid::nil()]).await?;
    exec(pool, r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version") VALUES ($1, 'Acme', 'acme-' || $1::text, NOW(), NOW(), 1)"#, &[project]).await?;
    exec(pool, r#"INSERT INTO "User" ("_id", "email", "name", "slug", "isEmailVerified", "createdAt", "updatedAt", "version") VALUES ($1, 'ana@acme.test', 'Ana Owner', 'ana-' || $1::text, TRUE, NOW(), NOW(), 1)"#, &[ana]).await?;
    exec(pool, r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'Owners', 'owners-' || $1::text, NOW(), NOW(), 1)"#, &[team, project]).await?;
    exec(pool, r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version") VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#, &[Uuid::new_v4(), project, team, ana]).await?;
    exec(pool, r#"INSERT INTO "UserEmail" ("_id", "projectId", "userId", "email", "isVerified", "verificationCode", "createdAt", "updatedAt", "version") VALUES ($1, $2, $3, 'ana@acme.test', TRUE, '000000', NOW(), NOW(), 1)"#, &[Uuid::new_v4(), project, ana]).await?;
    exec(pool, r#"INSERT INTO "UserNotificationEmailRollupSetting" ("_id", "projectId", "userId", "isEnabled", "createdAt", "updatedAt", "version") VALUES ($1, $2, $3, FALSE, NOW(), NOW(), 1)"#, &[Uuid::new_v4(), project, ana]).await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting" ("_id", "projectId", "userId", "eventType", "alertByEmail", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(ana)
    .bind(EVENT_INCIDENT_CREATED_OWNER)
    .execute(pool)
    .await?;
    for (name, order, flag) in [
        ("Created", 1, "isCreatedState"),
        ("Acknowledged", 2, "isAcknowledgedState"),
        ("Resolved", 3, "isResolvedState"),
    ] {
        exec(
            pool,
            &format!(
                r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "{flag}", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, '{name}', lower('{name}'), '#facc15', {order}, TRUE, NOW(), NOW(), 1)"#
            ),
            &[Uuid::new_v4(), project],
        )
        .await?;
    }
    let severity = Uuid::new_v4();
    exec(pool, r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'Critical', 'critical', '#dc2626', 1, NOW(), NOW(), 1)"#, &[severity, project]).await?;
    let rule = Uuid::new_v4();
    exec(pool, r#"INSERT INTO "IncidentSlaRule" ("_id", "version", "projectId", "name", "order", "isEnabled", "responseTimeInMinutes", "resolutionTimeInMinutes", "createdAt", "updatedAt") VALUES ($1, 1, $2, 'Critical SLA', 1, TRUE, 10, 60, NOW(), NOW())"#, &[rule, project]).await?;
    exec(pool, r#"INSERT INTO "IncidentSlaRuleIncidentSeverity" ("incidentSlaRuleId", "incidentSeverityId") VALUES ($1, $2)"#, &[rule, severity]).await?;

    // The incident, made as the product makes it, owned by Ana.
    incident_data.insert("projectId".to_owned(), json!(project));
    incident_data.insert("incidentSeverityId".to_owned(), json!(severity));
    let created = service(pool)?
        .create(
            find_table("Incident").ok_or("the Incident table")?,
            incident_data,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?
        .record;
    let incident = Uuid::parse_str(
        created
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("the incident's id")?,
    )?;
    exec(pool, r#"INSERT INTO "IncidentOwnerUser" ("_id", "projectId", "incidentId", "userId", "isOwnerNotified", "createdAt", "updatedAt", "version") VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#, &[Uuid::new_v4(), project, incident, ana]).await?;
    Ok(Seed {
        project,
        ana,
        rule,
        incident,
    })
}

#[tokio::test]
async fn each_missed_deadline_tells_the_incidents_owner_in_the_notices_words() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;

    let Seed {
        project: _,
        ana,
        rule: _,
        incident,
    } = seed(pool, json!({})).await?;
    let number: String = sqlx::query_scalar(
        r#"SELECT COALESCE(NULLIF("incidentNumberWithPrefix", ''), '#' || "incidentNumber"::text) FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(incident)
    .fetch_one(pool)
    .await?;

    let told = ToldWorkflows::install(pool);
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(pool, &mailbox)?;
    let sla_status = || async {
        sqlx::query_scalar::<_, String>(
            r#"SELECT "status" FROM "IncidentSla" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(incident)
        .fetch_one(pool)
        .await
    };

    // 1. Nobody acknowledged it in time.
    exec(pool, r#"UPDATE "IncidentSla" SET "slaStartedAt" = NOW() - INTERVAL '20 minutes', "responseDeadline" = NOW() - INTERVAL '10 minutes', "resolutionDeadline" = NOW() + INTERVAL '40 minutes' WHERE "incidentId" = $1"#, &[incident]).await?;
    run(&deps, JOB).await?;
    assert_eq!(sla_status().await?, "Response Breached");
    let emails = std::mem::take(&mut *mailbox.sent.lock());
    assert_eq!(emails.len(), 1, "{emails:?}");
    assert_eq!(emails[0].to, "ana@acme.test");
    assert_eq!(
        emails[0].subject,
        format!("[SLA breached] Incident {number} missed its response deadline - Checkout is down")
    );
    assert!(emails[0]
        .html
        .contains("Nobody acknowledged this incident before its SLA response deadline."));
    assert!(emails[0].html.contains("Response Deadline:"));
    assert!(emails[0].html.contains("Critical SLA"));
    // The severity's name reads on the card: a shade of its red, never white.
    assert!(!emails[0].html.contains("color: #ffffff; font-weight: 600"));
    let setting: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "UserNotificationSetting" WHERE "userId" = $1 AND "eventType" = $2 AND "alertByEmail" = TRUE"#,
    )
    .bind(ana)
    .bind(EVENT_INCIDENT_SLA_BREACHED)
    .fetch_one(pool)
    .await?;
    assert_eq!(
        setting, 1,
        "the setting is made from her incident-created one"
    );

    // 2. Nothing changed: nobody is told again.
    run(&deps, JOB).await?;
    assert!(mailbox.sent.lock().is_empty());

    // 3. Nor resolved in time: she is told of that breach too.
    exec(pool, r#"UPDATE "IncidentSla" SET "resolutionDeadline" = NOW() - INTERVAL '1 minute' WHERE "incidentId" = $1"#, &[incident]).await?;
    run(&deps, JOB).await?;
    assert_eq!(sla_status().await?, "Resolution Breached");
    let emails = std::mem::take(&mut *mailbox.sent.lock());
    assert_eq!(emails.len(), 1, "{emails:?}");
    assert_eq!(
        emails[0].subject,
        format!(
            "[SLA breached] Incident {number} missed its resolution deadline - Checkout is down"
        )
    );
    assert!(emails[0]
        .html
        .contains("This incident was not resolved before its SLA resolution deadline."));

    // The workflows that wait for the SLA started on each breach, and on nothing between them.
    let statuses: Vec<Value> = (told.updated("IncidentSla").into_iter())
        .map(|(_, columns)| columns["status"].clone())
        .collect();
    assert_eq!(statuses, ["Response Breached", "Resolution Breached"]);
    Ok(())
}

#[tokio::test]
async fn an_incident_that_is_opened_again_is_told_of_when_it_takes_too_long() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let Seed {
        project, incident, ..
    } = seed(pool, json!({})).await?;

    // Acknowledged, resolved in time, and opened again as its resolving row is deleted.
    let service = service(pool)?;
    let timeline = find_table("IncidentStateTimeline").ok_or("the state timeline table")?;
    let mut last = Uuid::nil();
    for flag in ["isAcknowledgedState", "isResolvedState"] {
        let state: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id" FROM "IncidentState" WHERE "projectId" = $1 AND "{flag}""#
        )))
        .bind(project)
        .fetch_one(pool)
        .await?;
        let change =
            json!({"projectId": project, "incidentId": incident, "incidentStateId": state});
        let change = service
            .create(
                timeline,
                change.as_object().cloned().unwrap_or_default(),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        let change = change.record.get("_id").and_then(Value::as_str);
        last = Uuid::parse_str(change.ok_or("the row's id")?)?;
    }
    service
        .delete_by(timeline, DeleteBy::by_id(last, InteractionProps::root()))
        .await?;

    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(pool, &mailbox)?;
    for (minutes_open, status, emails) in [
        (30, "On Track", 0),
        (55, "At Risk", 0),
        (61, "Resolution Breached", 1),
        (70, "Resolution Breached", 0),
    ] {
        sqlx::query(
            r#"UPDATE "IncidentSla"
               SET "slaStartedAt" = NOW() - make_interval(mins => $2),
                   "resolutionDeadline" = NOW() - make_interval(mins => $2 - 60)
               WHERE "incidentId" = $1 AND "resolvedAt" IS NULL"#,
        )
        .bind(incident)
        .bind(minutes_open)
        .execute(pool)
        .await?;
        run(&deps, JOB).await?;
        let statuses: Vec<String> = sqlx::query_scalar(
            r#"SELECT "status" FROM "IncidentSla" WHERE "incidentId" = $1
               ORDER BY "resolvedAt" NULLS LAST"#,
        )
        .bind(incident)
        .fetch_all(pool)
        .await?;
        assert_eq!(statuses, ["Met", status], "open for {minutes_open} minutes");
        let sent = std::mem::take(&mut *mailbox.sent.lock());
        assert_eq!(
            sent.len(),
            emails,
            "open for {minutes_open} minutes: {sent:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn sla_note_reminders_are_filled_in_tell_no_owner_and_follow_their_incident() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;

    // An incident whose subscribers are not to be told, under a rule that reminds internally
    // every half hour in Node's words and publicly every hour in its own; Ana, its owner, gets
    // an email for every note posted on it.
    let Seed {
        project,
        ana,
        rule,
        incident,
    } = seed(
        pool,
        json!({"shouldStatusPageSubscribersBeNotifiedOnIncidentCreated": false}),
    )
    .await?;
    sqlx::query(
        r#"UPDATE "IncidentSlaRule"
           SET "internalNoteReminderIntervalInMinutes" = 30,
               "publicNoteReminderIntervalInMinutes" = 60,
               "publicNoteReminderTemplate" = 'Update on {{incidentNumber}} ({{incidentTitle}}): open {{elapsedTime}}, {{slaStatus}}.'
           WHERE "_id" = $1"#,
    )
    .bind(rule)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting" ("_id", "projectId", "userId", "eventType", "alertByEmail", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(ana)
    .bind(EVENT_INCIDENT_NOTE_POSTED)
    .execute(pool)
    .await?;
    let started = Utc::now() - ChronoDuration::minutes(130) - ChronoDuration::seconds(20);
    let (response, resolution) = (
        started + ChronoDuration::minutes(10),
        started + ChronoDuration::minutes(180),
    );
    sqlx::query(
        r#"UPDATE "IncidentSla"
           SET "slaStartedAt" = $2, "responseDeadline" = $3, "resolutionDeadline" = $4,
               "status" = 'Response Breached'
           WHERE "incidentId" = $1"#,
    )
    .bind(incident)
    .bind(started)
    .bind(response)
    .bind(resolution)
    .execute(pool)
    .await?;
    let number: i32 =
        sqlx::query_scalar(r#"SELECT "incidentNumber" FROM "Incident" WHERE "_id" = $1"#)
            .bind(incident)
            .fetch_one(pool)
            .await?;

    let told = ToldWorkflows::install(pool);
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(pool, &mailbox)?;

    // 1. Both reminders are due: each is posted, its placeholders filled.
    assert_eq!(run(&deps, NOTE_REMINDERS).await?, 2);
    let internal: Vec<(String, bool)> = sqlx::query_as(
        r#"SELECT "note", "isOwnerNotified" FROM "IncidentInternalNote" WHERE "incidentId" = $1"#,
    )
    .bind(incident)
    .fetch_all(pool)
    .await?;
    assert_eq!(
        internal,
        vec![(
            format!(
                "**SLA Reminder**: This incident has been open for 2 hours 10 minutes.\n\n- Response Deadline: {}\n- Resolution Deadline: {}\n- Current Status: Response Breached\n\nPlease provide an update on the incident progress.",
                server_date(response),
                server_date(resolution),
            ),
            true,
        )]
    );
    let public: Vec<(String, bool, bool, bool)> = sqlx::query_as(
        r#"SELECT "note", "isOwnerNotified", "shouldStatusPageSubscribersBeNotifiedOnNoteCreated",
                  "postedAt" IS NOT NULL
           FROM "IncidentPublicNote" WHERE "incidentId" = $1"#,
    )
    .bind(incident)
    .fetch_all(pool)
    .await?;
    assert_eq!(
        public,
        vec![(
            format!(
                "Update on {number} (Checkout is down): open 2 hours 10 minutes, Response Breached."
            ),
            true,
            false,
            true,
        )]
    );

    // 2. Not due again yet: nothing more is posted, and no workflow hears of the SLA again.
    assert_eq!(run(&deps, NOTE_REMINDERS).await?, 0);
    assert_eq!(
        told.columns_updated("IncidentSla"),
        [
            "lastInternalNoteReminderSentAt",
            "lastPublicNoteReminderSentAt"
        ]
    );

    // 3. Ana is told of the note a person posts, and of no reminder.
    service(pool)?
        .create(
            find_table("IncidentInternalNote").ok_or("the IncidentInternalNote table")?,
            json!({"projectId": project, "incidentId": incident, "note": "Rolled back the deploy."})
                .as_object()
                .cloned()
                .unwrap_or_default(),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    run(&deps, "IncidentOwner:SendsNotePostedEmail").await?;
    let emails = std::mem::take(&mut *mailbox.sent.lock());
    assert_eq!(emails.len(), 1, "{emails:?}");
    assert!(emails[0].html.contains("Rolled back the deploy."));
    assert!(!emails[0].html.contains("SLA Reminder"));
    Ok(())
}
