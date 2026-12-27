//! `IncidentSla:CheckSlaBreaches` and `IncidentSla:SendNoteReminders` as the server runs
//! them, on an incident made the way the product makes one (its SLA comes from the incident's
//! hooks): each deadline it misses is marked with a job that tells the incident's owners once,
//! whatever fails or stops meanwhile, in the words of Node's `IncidentSlaBreachNotice`, by the
//! email they actually receive; and its rule's reminder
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
use ou_domain_incidents::rules::recalculate_sla_for_incident;
use ou_domain_incidents::sla_breach_notice::TELL_OWNERS_OF_BREACH_JOB;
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
use ou_workers::notices_on_their_way;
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
    /// Whose next email the mail server refuses.
    refused: Mutex<Option<String>>,
}

#[derive(Debug)]
struct ToMailbox(Arc<Mailbox>);

#[async_trait]
impl MailTransport for ToMailbox {
    fn provider_name(&self) -> &'static str {
        "Mailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        if self
            .0
            .refused
            .lock()
            .take_if(|to| *to == message.to)
            .is_some()
        {
            return Err(EmailError::Validation("the mail server is busy".to_owned()));
        }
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

fn registry(deps: &ExecutorDeps) -> DomainExecutorRegistry {
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_workers::register_executors(&mut registry, deps);
    ou_domain_incidents::register_executors(&mut registry, deps);
    registry
}

async fn run(deps: &ExecutorDeps, job: &'static str) -> TestResult<u64> {
    let registry = registry(deps);
    let spec = find_job_spec(job, false).ok_or("the job is in the catalog")?;
    assert!(registry.runs(spec), "{job} runs on the server");
    let ctx = WorkerJobContext::new(job, spec.queue, json!({}), JobDeadline::none());
    let ran = registry.resolve(spec).execute(spec, &ctx).await?;
    notices_on_their_way::finish().await;
    Ok(ran.records_processed)
}

/// The notices that wait in the queue: each one's id, queue and payload.
async fn waiting_notices(pool: &PgPool) -> TestResult<Vec<(i64, String, Value)>> {
    let waiting = sqlx::query_as(
        r#"SELECT "id", "queue", "payload" FROM "ou_jobs"
           WHERE "payload" ->> 'jobName' = $1 ORDER BY "id""#,
    );
    let waiting = waiting.bind(TELL_OWNERS_OF_BREACH_JOB);
    Ok(waiting.fetch_all(pool).await?)
}

/// Runs each notice that waits in the queue once, as the worker does: one that fails stays there
/// for its next try. How many owners were told, and what failed.
async fn tell_owners(deps: &ExecutorDeps) -> TestResult<(u64, Vec<String>)> {
    let registry = registry(deps);
    let spec = (registry.extra_jobs().iter().copied())
        .find(|spec| spec.name == TELL_OWNERS_OF_BREACH_JOB)
        .ok_or("the worker knows the job")?;
    let (mut told, mut failed) = (0, Vec::new());
    for (id, queue, payload) in waiting_notices(&deps.pool).await? {
        assert_eq!(queue, spec.queue.as_str());
        let ctx = WorkerJobContext::new(spec.name, spec.queue, payload, JobDeadline::none());
        match registry.resolve(spec).execute(spec, &ctx).await {
            Ok(done) => {
                told += done.records_processed;
                sqlx::query(r#"DELETE FROM "ou_jobs" WHERE "id" = $1"#)
                    .bind(id)
                    .execute(&deps.pool)
                    .await?;
            }
            Err(error) => failed.push(error.to_string()),
        }
    }
    Ok((told, failed))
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

/// Lets one deadline of the incident's SLA pass.
async fn miss(pool: &PgPool, incident: Uuid, deadline: &str) -> TestResult {
    let sql = format!(
        r#"UPDATE "IncidentSla" SET "{deadline}" = NOW() - INTERVAL '1 minute' WHERE "incidentId" = $1"#
    );
    exec(pool, &sql, &[incident]).await
}

/// The status of the incident's SLA, and whether it says when its owners were told.
async fn sla(pool: &PgPool, incident: Uuid) -> TestResult<(String, bool)> {
    let sla = sqlx::query_as(
        r#"SELECT "status", "breachNotificationSentAt" IS NOT NULL FROM "IncidentSla"
           WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    );
    Ok(sla.bind(incident).fetch_one(pool).await?)
}

/// Somebody of the project's team who gets "Incident created" by email: the SLA breach setting
/// they have none of yet is made from it.
async fn member(pool: &PgPool, project: Uuid, team: Uuid, name: &str) -> TestResult<Uuid> {
    let person = Uuid::new_v4();
    let email = format!("{}@acme.test", name.to_lowercase());
    for (table, columns, values) in [
        (
            "User",
            r#""_id", "email", "name", "slug", "isEmailVerified""#,
            format!("'{person}', '{email}', '{name} Owner', '{person}', TRUE"),
        ),
        (
            "TeamMember",
            r#""projectId", "teamId", "userId", "hasAcceptedInvitation""#,
            format!("'{project}', '{team}', '{person}', TRUE"),
        ),
        (
            "UserEmail",
            r#""projectId", "userId", "email", "isVerified", "verificationCode""#,
            format!("'{project}', '{person}', '{email}', TRUE, '000000'"),
        ),
        (
            "UserNotificationEmailRollupSetting",
            r#""projectId", "userId", "isEnabled""#,
            format!("'{project}', '{person}', FALSE"),
        ),
        (
            "UserNotificationSetting",
            r#""projectId", "userId", "eventType", "alertByEmail""#,
            format!("'{project}', '{person}', '{EVENT_INCIDENT_CREATED_OWNER}', TRUE"),
        ),
    ] {
        let sql = format!(r#"INSERT INTO "{table}" ({columns}, "version") VALUES ({values}, 1)"#);
        exec(pool, &sql, &[]).await?;
    }
    Ok(person)
}

/// Makes `person` an owner of the incident.
async fn own(pool: &PgPool, project: Uuid, incident: Uuid, person: Uuid) -> TestResult {
    exec(pool, r#"INSERT INTO "IncidentOwnerUser" ("projectId", "incidentId", "userId", "isOwnerNotified", "createdAt", "updatedAt", "version") VALUES ($1, $2, $3, TRUE, NOW(), NOW(), 1)"#, &[project, incident, person]).await
}

/// A severity of the project beside the critical one, whose SLA rule asks for an answer within so
/// many minutes and for a resolution within so many: the severity's id and the rule's.
async fn minor(pool: &PgPool, project: Uuid, minutes: (i32, i32)) -> TestResult<(Uuid, Uuid)> {
    let (severity, rule) = (Uuid::new_v4(), Uuid::new_v4());
    exec(pool, r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'Minor', 'minor', '#facc15', 2, NOW(), NOW(), 1)"#, &[severity, project]).await?;
    let (response, resolution) = minutes;
    exec(pool, &format!(r#"INSERT INTO "IncidentSlaRule" ("_id", "version", "projectId", "name", "order", "isEnabled", "responseTimeInMinutes", "resolutionTimeInMinutes", "createdAt", "updatedAt") VALUES ($1, 1, $2, 'Minor SLA', 2, TRUE, {response}, {resolution}, NOW(), NOW())"#), &[rule, project]).await?;
    exec(pool, r#"INSERT INTO "IncidentSlaRuleIncidentSeverity" ("incidentSlaRuleId", "incidentSeverityId") VALUES ($1, $2)"#, &[rule, severity]).await?;
    Ok((severity, rule))
}

/// Gives the incident another severity, and moves its SLA to the rule for that one.
async fn give_severity(pool: &PgPool, project: Uuid, incident: Uuid, severity: Uuid) -> TestResult {
    let sql = r#"UPDATE "Incident" SET "incidentSeverityId" = $2 WHERE "_id" = $1"#;
    exec(pool, sql, &[incident, severity]).await?;
    recalculate_sla_for_incident(pool, &service(pool)?, project, incident).await?;
    Ok(())
}

/// Ends once a statement waits for another transaction.
async fn one_waits(pool: &PgPool) -> TestResult {
    let waits = r#"SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                   WHERE datname = current_database() AND wait_event_type = 'Lock')"#;
    for _ in 0..1_000 {
        if sqlx::query_scalar(waits).fetch_one(pool).await? {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Err("nothing waited".into())
}

/// What [`seed`] made.
struct Seed {
    project: Uuid,
    team: Uuid,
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
    let (project, team) = (Uuid::new_v4(), Uuid::new_v4());
    exec(pool, r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version") VALUES ($1, NOW(), NOW(), 1) ON CONFLICT ("_id") DO NOTHING"#, &[Uuid::nil()]).await?;
    exec(pool, r#"UPDATE "GlobalConfig" SET "emailServerType" = 'Custom SMTP', "smtpHost" = 'smtp.test.local', "smtpPort" = 587, "smtpFromEmail" = 'alerts@oneuptime.com', "smtpFromName" = 'OneUptime' WHERE "_id" = $1"#, &[Uuid::nil()]).await?;
    exec(pool, r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version") VALUES ($1, 'Acme', 'acme-' || $1::text, NOW(), NOW(), 1)"#, &[project]).await?;
    exec(pool, r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'Owners', 'owners-' || $1::text, NOW(), NOW(), 1)"#, &[team, project]).await?;
    let ana = member(pool, project, team, "Ana").await?;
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
    own(pool, project, incident, ana).await?;
    Ok(Seed {
        project,
        team,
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

    let Seed { ana, incident, .. } = seed(pool, json!({})).await?;
    let number: String = sqlx::query_scalar(
        r#"SELECT COALESCE(NULLIF("incidentNumberWithPrefix", ''), '#' || "incidentNumber"::text) FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(incident)
    .fetch_one(pool)
    .await?;

    let told = ToldWorkflows::install(pool);
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(pool, &mailbox)?;

    // 1. Nobody acknowledged it in time.
    exec(pool, r#"UPDATE "IncidentSla" SET "slaStartedAt" = NOW() - INTERVAL '20 minutes', "responseDeadline" = NOW() - INTERVAL '10 minutes', "resolutionDeadline" = NOW() + INTERVAL '40 minutes' WHERE "incidentId" = $1"#, &[incident]).await?;
    run(&deps, JOB).await?;
    assert_eq!(
        sla(pool, incident).await?,
        ("Response Breached".to_owned(), false)
    );
    assert_eq!(tell_owners(&deps).await?, (1, vec![]));
    assert_eq!(
        sla(pool, incident).await?,
        ("Response Breached".to_owned(), true)
    );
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
    assert_eq!(tell_owners(&deps).await?, (0, vec![]));
    assert!(mailbox.sent.lock().is_empty());

    // 3. Nor resolved in time: she is told of that breach too.
    miss(pool, incident, "resolutionDeadline").await?;
    run(&deps, JOB).await?;
    assert_eq!(sla(pool, incident).await?.0, "Resolution Breached");
    assert_eq!(tell_owners(&deps).await?, (1, vec![]));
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

    // The workflows that wait for the SLA started on each breach, those that watch when its
    // owners were first told then, and on nothing between them.
    assert_eq!(
        told.columns_updated("IncidentSla"),
        ["status", "breachNotificationSentAt", "status"]
    );
    Ok(())
}

/// The versions before this one looked no more at an SLA once its response was late. After an
/// update such an incident shows the resolution deadline it missed too, and its owner is told of
/// it only when it passed within the last day.
#[tokio::test]
async fn a_resolution_deadline_missed_days_ago_is_shown_and_told_to_nobody() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let Seed { incident, .. } = seed(pool, json!({})).await?;
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(pool, &mailbox)?;

    for (hours_ago, owners_told) in [(24 * 20, 0), (25, 0), (23, 1)] {
        sqlx::query(
            r#"UPDATE "IncidentSla"
               SET "status" = 'Response Breached', "slaStartedAt" = NOW() - INTERVAL '30 days',
                   "responseDeadline" = NOW() - INTERVAL '29 days',
                   "resolutionDeadline" = NOW() - make_interval(hours => $2)
               WHERE "incidentId" = $1"#,
        )
        .bind(incident)
        .bind(hours_ago)
        .execute(pool)
        .await?;
        run(&deps, JOB).await?;
        assert_eq!(
            sla(pool, incident).await?.0,
            "Resolution Breached",
            "{hours_ago} hours ago"
        );
        let told = tell_owners(&deps).await?;
        assert_eq!(told, (owners_told, vec![]), "{hours_ago} hours ago");
        let emails = std::mem::take(&mut *mailbox.sent.lock());
        assert_eq!(emails.len() as u64, owners_told, "{hours_ago} hours ago");
    }
    Ok(())
}

/// What the notice takes cannot be read for a moment: the incident shows the missed deadline all
/// the same, and Ana is told of it by the next try, once.
#[tokio::test]
async fn a_notice_that_failed_is_sent_by_its_next_try() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let Seed { incident, .. } = seed(pool, json!({})).await?;
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(pool, &mailbox)?;

    for (deadline, status, missed) in [
        ("responseDeadline", "Response Breached", "response"),
        ("resolutionDeadline", "Resolution Breached", "resolution"),
    ] {
        miss(pool, incident, deadline).await?;
        run(&deps, JOB).await?;
        assert_eq!(sla(pool, incident).await?.0, status);
        for table in [
            "Incident",
            "IncidentOwnerUser",
            "User",
            "UserNotificationSetting",
            "OwnerNotificationDelivery",
        ] {
            let away = format!(r#"ALTER TABLE "{table}" RENAME TO "away""#);
            exec(pool, &away, &[]).await?;
            let tried = tell_owners(&deps).await?;
            let back = format!(r#"ALTER TABLE "away" RENAME TO "{table}""#);
            exec(pool, &back, &[]).await?;
            assert_eq!((tried.0, tried.1.len()), (0, 1), "{table}: {tried:?}");
            assert!(mailbox.sent.lock().is_empty(), "{table}");
        }
        assert_eq!(tell_owners(&deps).await?, (1, vec![]), "{missed}");
        let emails = std::mem::take(&mut *mailbox.sent.lock());
        assert_eq!(emails.len(), 1, "{emails:?}");
        let words = format!("missed its {missed} deadline");
        assert!(emails[0].subject.contains(&words), "{}", emails[0].subject);

        run(&deps, JOB).await?;
        assert_eq!(tell_owners(&deps).await?, (0, vec![]), "{missed}");
    }
    assert!(mailbox.sent.lock().is_empty());
    Ok(())
}

/// Bo's email is refused at first. The next try tells him, and Ana, who was told, not again.
#[tokio::test]
async fn an_owner_who_was_told_is_not_told_again_with_another() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let seeded = seed(pool, json!({})).await?;
    let bo = member(pool, seeded.project, seeded.team, "Bo").await?;
    own(pool, seeded.project, seeded.incident, bo).await?;
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(pool, &mailbox)?;
    let told = || -> Vec<String> {
        let sent = std::mem::take(&mut *mailbox.sent.lock());
        sent.into_iter().map(|email| email.to).collect()
    };

    miss(pool, seeded.incident, "responseDeadline").await?;
    run(&deps, JOB).await?;
    *mailbox.refused.lock() = Some("bo@acme.test".to_owned());
    // A try that could not tell everybody fails, and counts nobody.
    let (counted, failed) = tell_owners(&deps).await?;
    assert_eq!((counted, failed.len()), (0, 1), "{failed:?}");
    assert_eq!(told(), ["ana@acme.test"]);
    assert_eq!(tell_owners(&deps).await?, (1, vec![]));
    assert_eq!(told(), ["bo@acme.test"]);
    Ok(())
}

/// A server that stops right after it marked the deadline, or that cannot write the notice down
/// with it, and two servers that look at the same time.
#[tokio::test]
async fn a_deadline_is_marked_together_with_its_notice() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let Seed { incident, .. } = seed(pool, json!({})).await?;
    let mailbox = Arc::new(Mailbox::default());
    let stops = deps(pool, &mailbox)?;

    miss(pool, incident, "responseDeadline").await?;
    exec(
        pool,
        r#"CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS
           $$ BEGIN RAISE EXCEPTION 'the connection was lost'; END $$"#,
        &[],
    )
    .await?;
    exec(
        pool,
        r#"CREATE TRIGGER refuse BEFORE INSERT ON "ou_jobs" FOR EACH ROW EXECUTE FUNCTION refuse()"#,
        &[],
    )
    .await?;
    run(&stops, JOB).await?;
    assert_eq!(sla(pool, incident).await?.0, "On Track");
    exec(pool, r#"DROP TRIGGER refuse ON "ou_jobs""#, &[]).await?;

    let other = deps(pool, &mailbox)?;
    let (one, two) = tokio::join!(run(&stops, JOB), run(&other, JOB));
    one?;
    two?;
    drop((stops, other));
    assert_eq!(sla(pool, incident).await?.0, "Response Breached");
    let waiting = waiting_notices(pool).await?;
    let [(_, queue, payload)] = waiting.as_slice() else {
        return Err(format!("one notice waits: {waiting:?}").into());
    };

    let next = deps(pool, &mailbox)?;
    assert_eq!(tell_owners(&next).await?, (1, vec![]));
    // The queue hands a job out again when it does not hear that it was done.
    sqlx::query(r#"INSERT INTO "ou_jobs" ("queue", "payload") VALUES ($1, $2)"#)
        .bind(queue)
        .bind(payload)
        .execute(pool)
        .await?;
    assert_eq!(tell_owners(&next).await?, (0, vec![]));
    assert_eq!(mailbox.sent.lock().len(), 1);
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
    // Its first SLA is over, though it was answered too late: no later deadline counts for it.
    exec(pool, r#"UPDATE "IncidentSla" SET "status" = 'Response Breached', "resolutionDeadline" = NOW() - INTERVAL '1 minute' WHERE "incidentId" = $1 AND "resolvedAt" IS NOT NULL"#, &[incident]).await?;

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
        tell_owners(&deps).await?;
        let statuses: Vec<String> = sqlx::query_scalar(
            r#"SELECT "status" FROM "IncidentSla" WHERE "incidentId" = $1
               ORDER BY "resolvedAt" NULLS LAST"#,
        )
        .bind(incident)
        .fetch_all(pool)
        .await?;
        assert_eq!(
            statuses,
            ["Response Breached", status],
            "open for {minutes_open} minutes"
        );
        let sent = std::mem::take(&mut *mailbox.sent.lock());
        assert_eq!(
            sent.len(),
            emails,
            "open for {minutes_open} minutes: {sent:?}"
        );
    }
    Ok(())
}

/// A critical incident that missed both of its deadlines turns out to be a minor one, which has
/// more time. It is on track again, and Ana is told when it misses those deadlines too.
#[tokio::test]
async fn an_incident_that_gets_more_time_is_told_of_when_that_is_over_too() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let Seed {
        project, incident, ..
    } = seed(pool, json!({})).await?;
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(pool, &mailbox)?;
    let (severity, _) = minor(pool, project, (240, 1440)).await?;

    for minutes_ago in [5, 3] {
        run(&deps, JOB).await?;
        assert_eq!(sla(pool, incident).await?.0, "On Track");
        assert_eq!(tell_owners(&deps).await?, (0, vec![]));
        for (deadline, status, missed) in [
            ("responseDeadline", "Response Breached", "response"),
            ("resolutionDeadline", "Resolution Breached", "resolution"),
        ] {
            let sql = format!(
                r#"UPDATE "IncidentSla" SET "{deadline}" = NOW() - INTERVAL '{minutes_ago} minutes'
                   WHERE "incidentId" = $1"#
            );
            exec(pool, &sql, &[incident]).await?;
            run(&deps, JOB).await?;
            assert_eq!(sla(pool, incident).await?.0, status, "{minutes_ago}");
            assert_eq!(tell_owners(&deps).await?, (1, vec![]), "{minutes_ago}");
            let emails = std::mem::take(&mut *mailbox.sent.lock());
            assert_eq!(emails.len(), 1, "{emails:?}");
            let words = format!("missed its {missed} deadline");
            assert!(emails[0].subject.contains(&words), "{}", emails[0].subject);
        }
        give_severity(pool, project, incident, severity).await?;
    }
    // It had that severity, whose rule it has already: everything stays.
    assert_eq!(sla(pool, incident).await?.0, "Resolution Breached");
    Ok(())
}

/// What an SLA says at once when its incident gets another severity, and which missed deadline
/// Ana is told of then: one that she was not told of already, once.
#[tokio::test]
async fn an_sla_that_moves_to_another_rule_says_what_its_new_deadlines_do() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let Seed {
        project,
        rule: critical_rule,
        incident,
        ..
    } = seed(pool, json!({})).await?;
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(pool, &mailbox)?;
    let (severity, minor_rule) = minor(pool, project, (1, 1)).await?;

    let (fine, risk) = ("On Track", "At Risk");
    let (late, over) = ("Response Breached", "Resolution Breached");
    // For how many minutes the incident is open, after how many it was answered and Ana first told
    // of a deadline, and what its SLA says, which asks for an answer within 10 minutes and a
    // resolution within 60. Then the minutes the new rule gives for both, what the SLA says by
    // those, and what Ana is told that it missed.
    for (open_for, (answered, first_told), said, minutes, says, told) in [
        (120, (None, Some(11)), over, (240, 1440), fine, ""),
        (120, (None, Some(11)), over, (240, 130), risk, ""),
        (30, (None, Some(11)), late, (60, 240), fine, ""),
        (50, (None, Some(11)), late, (60, 240), risk, ""),
        (50, (Some(5), None), risk, (10, 240), fine, ""),
        // Answered in time by the new rule, and too late by it.
        (30, (Some(20), Some(11)), late, (25, 240), fine, ""),
        (30, (Some(5), None), fine, (3, 240), late, "response"),
        // Missed by the new rule as well, and told of already, or not.
        (30, (None, Some(11)), late, (20, 240), late, ""),
        (120, (None, Some(11)), over, (30, 1440), late, ""),
        (120, (None, Some(61)), over, (30, 1440), late, "response"),
        (120, (Some(5), Some(61)), over, (240, 90), over, ""),
        // Missed by the new rule alone.
        (30, (Some(5), None), fine, (10, 20), over, "resolution"),
        (30, (None, Some(11)), late, (10, 20), over, "resolution"),
    ] {
        let case = format!("{said} after {open_for} minutes, now {minutes:?}");
        exec(pool, r#"DELETE FROM "OwnerNotificationDelivery""#, &[]).await?;
        let sql = format!(
            r#"UPDATE "IncidentSlaRule" SET "responseTimeInMinutes" = {}, "resolutionTimeInMinutes" = {}
               WHERE "_id" = $1"#,
            minutes.0, minutes.1
        );
        exec(pool, &sql, &[minor_rule]).await?;
        let started = Utc::now() - ChronoDuration::minutes(open_for) - ChronoDuration::seconds(5);
        let after = |minutes: i64| started + ChronoDuration::minutes(minutes);
        sqlx::query(
            r#"UPDATE "IncidentSla"
               SET "incidentSlaRuleId" = $2, "status" = $3, "slaStartedAt" = $4,
                   "responseDeadline" = $5, "resolutionDeadline" = $6, "respondedAt" = $7,
                   "breachNotificationSentAt" = $8
               WHERE "incidentId" = $1"#,
        )
        .bind(incident)
        .bind(critical_rule)
        .bind(said)
        .bind(started)
        .bind(after(10))
        .bind(after(60))
        .bind(answered.map(after))
        .bind(first_told.map(after))
        .execute(pool)
        .await?;

        give_severity(pool, project, incident, severity).await?;
        let moved: (String, Uuid, i64, i64) = sqlx::query_as(
            r#"SELECT "status", "incidentSlaRuleId",
                      (EXTRACT(EPOCH FROM "responseDeadline" - "slaStartedAt") / 60)::int8,
                      (EXTRACT(EPOCH FROM "resolutionDeadline" - "slaStartedAt") / 60)::int8
               FROM "IncidentSla" WHERE "incidentId" = $1"#,
        )
        .bind(incident)
        .fetch_one(pool)
        .await?;
        let expected = (says.to_owned(), minor_rule, minutes.0, minutes.1);
        assert_eq!(moved, expected, "{case}");

        // The check of the next minute leaves it at that.
        run(&deps, JOB).await?;
        assert_eq!(sla(pool, incident).await?.0, says, "{case}");
        let owners = u64::from(!told.is_empty());
        assert_eq!(tell_owners(&deps).await?, (owners, vec![]), "{case}");
        let emails = std::mem::take(&mut *mailbox.sent.lock());
        assert_eq!(emails.len() as u64, owners, "{case}");
        for email in emails {
            let words = format!("missed its {told} deadline");
            assert!(email.subject.contains(&words), "{case}: {}", email.subject);
            assert!(email.html.contains("Minor SLA"), "{case}");
        }
    }
    Ok(())
}

/// An SLA that moves while the check for missed deadlines looks at it, and one that the check
/// marks while it is to move: neither is left with what its former deadlines said.
#[tokio::test]
async fn a_deadline_missed_as_the_sla_moves_leaves_the_new_ones_right() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let Seed {
        project,
        rule: critical_rule,
        incident,
        ..
    } = seed(pool, json!({})).await?;
    let deps = deps(pool, &Arc::new(Mailbox::default()))?;
    let (severity, minor_rule) = minor(pool, project, (240, 1440)).await?;

    miss(pool, incident, "resolutionDeadline").await?;
    let mut moves = pool.begin().await?;
    sqlx::query(
        r#"UPDATE "IncidentSla"
           SET "incidentSlaRuleId" = $2, "resolutionDeadline" = NOW() + INTERVAL '1 day',
               "version" = "version" + 1
           WHERE "incidentId" = $1"#,
    )
    .bind(incident)
    .bind(minor_rule)
    .execute(&mut *moves)
    .await?;
    let (checked, moved) = tokio::join!(run(&deps, JOB), async {
        one_waits(pool).await?;
        moves.commit().await?;
        TestResult::Ok(())
    });
    checked?;
    moved?;
    assert_eq!(sla(pool, incident).await?.0, "On Track");
    assert!(waiting_notices(pool).await?.is_empty());

    let back = r#"UPDATE "IncidentSla" SET "incidentSlaRuleId" = $2 WHERE "incidentId" = $1"#;
    exec(pool, back, &[incident, critical_rule]).await?;
    miss(pool, incident, "resolutionDeadline").await?;
    let mut marks = pool.begin().await?;
    sqlx::query(
        r#"UPDATE "IncidentSla" SET "status" = 'Resolution Breached', "version" = "version" + 1
           WHERE "incidentId" = $1"#,
    )
    .bind(incident)
    .execute(&mut *marks)
    .await?;
    let (given, marked) = tokio::join!(give_severity(pool, project, incident, severity), async {
        one_waits(pool).await?;
        marks.commit().await?;
        TestResult::Ok(())
    });
    given?;
    marked?;
    assert_eq!(sla(pool, incident).await?.0, "On Track");
    let rule: Uuid = sqlx::query_scalar(
        r#"SELECT "incidentSlaRuleId" FROM "IncidentSla" WHERE "incidentId" = $1"#,
    )
    .bind(incident)
    .fetch_one(pool)
    .await?;
    assert_eq!(rule, minor_rule);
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
        ..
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

/// A note is written together with the mark that it was posted: one without its mark, as a server
/// that stops in between would leave it, is posted again by every later run.
#[tokio::test]
async fn an_sla_note_that_cannot_be_marked_as_posted_is_posted_once_by_a_later_run() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let Seed { rule, incident, .. } = seed(pool, json!({})).await?;
    sqlx::query(
        r#"UPDATE "IncidentSlaRule"
           SET "internalNoteReminderIntervalInMinutes" = 30,
               "publicNoteReminderIntervalInMinutes" = 30
           WHERE "_id" = $1"#,
    )
    .bind(rule)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"UPDATE "IncidentSla" SET "slaStartedAt" = NOW() - INTERVAL '40 minutes'
           WHERE "incidentId" = $1"#,
    )
    .bind(incident)
    .execute(pool)
    .await?;
    let deps = deps(pool, &Arc::new(Mailbox::default()))?;
    let notes = async || -> TestResult<(i64, i64)> {
        let counted = sqlx::query_as(
            r#"SELECT (SELECT COUNT(*) FROM "IncidentInternalNote" WHERE "incidentId" = $1),
                      (SELECT COUNT(*) FROM "IncidentPublicNote" WHERE "incidentId" = $1)"#,
        );
        Ok(counted.bind(incident).fetch_one(pool).await?)
    };

    sqlx::raw_sql(
        r#"CREATE FUNCTION refuse_the_mark() RETURNS trigger LANGUAGE plpgsql AS
             $$ BEGIN RAISE EXCEPTION 'the disk is full'; END $$;
           CREATE TRIGGER refuse_the_mark BEFORE UPDATE OF
             "lastInternalNoteReminderSentAt", "lastPublicNoteReminderSentAt"
             ON "IncidentSla" FOR EACH ROW EXECUTE FUNCTION refuse_the_mark();"#,
    )
    .execute(pool)
    .await?;
    assert_eq!(run(&deps, NOTE_REMINDERS).await?, 0);
    assert_eq!(notes().await?, (0, 0));

    sqlx::raw_sql(r#"DROP TRIGGER refuse_the_mark ON "IncidentSla""#)
        .execute(pool)
        .await?;
    assert_eq!(run(&deps, NOTE_REMINDERS).await?, 2);
    assert_eq!(notes().await?, (1, 1));
    assert_eq!(run(&deps, NOTE_REMINDERS).await?, 0);
    assert_eq!(notes().await?, (1, 1));
    Ok(())
}

#[tokio::test]
async fn sla_notes_say_the_time_left_and_then_how_long_a_deadline_is_missed() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let Seed { rule, incident, .. } = seed(pool, json!({})).await?;
    let template = "{{timeToResponseDeadline}} / {{timeToResolutionDeadline}}";
    sqlx::query(
        r#"UPDATE "IncidentSlaRule"
           SET "internalNoteReminderIntervalInMinutes" = 30, "internalNoteReminderTemplate" = $2,
               "publicNoteReminderIntervalInMinutes" = 30, "publicNoteReminderTemplate" = $2
           WHERE "_id" = $1"#,
    )
    .bind(rule)
    .bind(template)
    .execute(pool)
    .await?;
    let deps = deps(pool, &Arc::new(Mailbox::default()))?;

    // When the deadlines are, in minutes from now, when the incident was acknowledged, and what
    // both of its notes say.
    for (response, resolution, responded, says) in [
        (45, 90, None, "45 minutes / 1 hours 30 minutes"),
        (
            -125,
            90,
            None,
            "Overdue by 2 hours 5 minutes / 1 hours 30 minutes",
        ),
        (
            -125,
            -120,
            None,
            "Overdue by 2 hours 5 minutes / Overdue by 2 hours",
        ),
        (
            -125,
            -120,
            Some(-115),
            "Overdue by 10 minutes / Overdue by 2 hours",
        ),
        (-125, -120, Some(-130), "N/A / Overdue by 2 hours"),
    ] {
        // Half a minute that the note may take is no minute less.
        let at = |minutes: i64| {
            let spare = if minutes > 0 { 30 } else { 0 };
            Utc::now() + ChronoDuration::minutes(minutes) + ChronoDuration::seconds(spare)
        };
        sqlx::query(
            r#"UPDATE "IncidentSla"
               SET "slaStartedAt" = $2, "responseDeadline" = $3, "resolutionDeadline" = $4,
                   "respondedAt" = $5, "lastInternalNoteReminderSentAt" = NULL,
                   "lastPublicNoteReminderSentAt" = NULL
               WHERE "incidentId" = $1"#,
        )
        .bind(incident)
        .bind(at(-180))
        .bind(at(response))
        .bind(at(resolution))
        .bind(responded.map(at))
        .execute(pool)
        .await?;
        assert_eq!(run(&deps, NOTE_REMINDERS).await?, 2, "{says}");
        for table in ["IncidentInternalNote", "IncidentPublicNote"] {
            let note: String = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT "note" FROM "{table}" WHERE "incidentId" = $1
                   ORDER BY "createdAt" DESC LIMIT 1"#
            )))
            .bind(incident)
            .fetch_one(pool)
            .await?;
            assert_eq!(note, says, "{table}");
        }
    }
    Ok(())
}

/// How many internal and public notes the incident got since this was asked before.
async fn new_notes(pool: &PgPool, incident: Uuid) -> TestResult<(i64, i64)> {
    Ok(sqlx::query_as(
        r#"WITH internal AS (
               DELETE FROM "IncidentInternalNote" WHERE "incidentId" = $1 RETURNING "_id"
           ), public AS (
               DELETE FROM "IncidentPublicNote" WHERE "incidentId" = $1 RETURNING "_id"
           )
           SELECT (SELECT COUNT(*) FROM internal), (SELECT COUNT(*) FROM public)"#,
    )
    .bind(incident)
    .fetch_one(pool)
    .await?)
}

/// A kind of note is due once its interval has passed since the last one of its kind, or since the
/// SLA started when there was none yet.
#[tokio::test]
async fn an_sla_note_is_due_once_the_interval_of_its_kind_has_passed() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let Seed { rule, incident, .. } = seed(pool, json!({})).await?;
    let deps = deps(pool, &Arc::new(Mailbox::default()))?;
    // The intervals of the two kinds, how many minutes ago the SLA started and the last note of
    // each kind was posted, and how many of each are posted now.
    let both = (Some(30), Some(60));
    for (intervals, started, last, posted) in [
        (both, 29, (None, None), (0, 0)),
        (both, 30, (None, None), (1, 0)),
        (both, 60, (None, None), (1, 1)),
        (both, 130, (Some(29), Some(60)), (0, 1)),
        (both, 130, (Some(30), Some(59)), (1, 0)),
        // An interval of 0 is none.
        ((Some(0), None), 999, (None, None), (0, 0)),
        ((None, Some(60)), 999, (None, None), (0, 1)),
    ] {
        sqlx::query(
            r#"UPDATE "IncidentSlaRule"
               SET "internalNoteReminderIntervalInMinutes" = $2,
                   "publicNoteReminderIntervalInMinutes" = $3
               WHERE "_id" = $1"#,
        )
        .bind(rule)
        .bind(intervals.0)
        .bind(intervals.1)
        .execute(pool)
        .await?;
        let ago = |minutes: i64| Utc::now() - ChronoDuration::minutes(minutes);
        sqlx::query(
            r#"UPDATE "IncidentSla"
               SET "slaStartedAt" = $2, "lastInternalNoteReminderSentAt" = $3,
                   "lastPublicNoteReminderSentAt" = $4
               WHERE "incidentId" = $1"#,
        )
        .bind(incident)
        .bind(ago(started))
        .bind(last.0.map(ago))
        .bind(last.1.map(ago))
        .execute(pool)
        .await?;
        run(&deps, NOTE_REMINDERS).await?;
        let notes = new_notes(pool, incident).await?;
        assert_eq!(notes, posted, "{intervals:?} {started} {last:?}");
    }
    Ok(())
}

/// An SLA that is resolved, or that is no more, is reminded of and told of no more, whatever is due
/// by it. One whose rule is deleted has no more reminders.
#[tokio::test]
async fn an_sla_that_is_over_is_reminded_of_and_told_of_no_more() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let Seed { incident, .. } = seed(pool, json!({})).await?;
    let deps = deps(pool, &Arc::new(Mailbox::default()))?;
    exec(
        pool,
        r#"UPDATE "IncidentSlaRule" SET "internalNoteReminderIntervalInMinutes" = 30"#,
        &[],
    )
    .await?;
    exec(
        pool,
        r#"UPDATE "IncidentSla" SET "slaStartedAt" = NOW() - INTERVAL '1 hour'"#,
        &[],
    )
    .await?;
    miss(pool, incident, "resolutionDeadline").await?;

    let set = |table: &str, column: &str, value: &str| {
        format!(r#"UPDATE "{table}" SET "{column}" = {value}"#)
    };
    for (table, column) in [
        ("IncidentSlaRule", "deletedAt"),
        ("IncidentSla", "deletedAt"),
        ("IncidentSla", "resolvedAt"),
    ] {
        exec(pool, &set(table, column, "NOW()"), &[]).await?;
        run(&deps, NOTE_REMINDERS).await?;
        assert_eq!(new_notes(pool, incident).await?, (0, 0), "{table} {column}");
        if table == "IncidentSla" {
            run(&deps, JOB).await?;
        }
        exec(pool, &set(table, column, "NULL"), &[]).await?;
        let (status, _) = sla(pool, incident).await?;
        assert_eq!(status, "On Track", "{table} {column}");
    }

    // While it is open, both are due.
    run(&deps, NOTE_REMINDERS).await?;
    assert_eq!(new_notes(pool, incident).await?, (1, 0));
    run(&deps, JOB).await?;
    assert_eq!(sla(pool, incident).await?.0, "Resolution Breached");
    Ok(())
}
