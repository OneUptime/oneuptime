//! The owner notifications tell owners in Node's words (#14567): each test makes its records
//! the way production does, runs the job, and reads what was sent and the feed row written.

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{
    find_relation, find_table, join_table_columns, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_workers::catalog::find_job_spec;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::user_notifications::{
    EVENT_ALERT_ADDED_TO_EPISODE, EVENT_ALERT_CREATED_OWNER, EVENT_ALERT_EPISODE_NOTE_POSTED,
    EVENT_ALERT_EPISODE_STATE_CHANGED, EVENT_ALERT_NOTE_POSTED, EVENT_ALERT_STATE_CHANGED,
    EVENT_INCIDENT_ADDED_TO_EPISODE, EVENT_INCIDENT_CREATED_OWNER, EVENT_INCIDENT_EPISODE_CREATED,
    EVENT_INCIDENT_EPISODE_NOTE_POSTED, EVENT_INCIDENT_MEMBER_ADDED, EVENT_INCIDENT_NOTE_POSTED,
    EVENT_INCIDENT_OWNER_ADDED, EVENT_INCIDENT_STATE_CHANGED, EVENT_MONITOR_CREATED,
    EVENT_MONITOR_OWNER_ADDED, EVENT_MONITOR_STATUS_CHANGED, EVENT_PROBE_OWNER_ADDED,
    EVENT_SCHEDULED_MAINTENANCE_CREATED, EVENT_SCHEDULED_MAINTENANCE_NOTE_POSTED,
    EVENT_SCHEDULED_MAINTENANCE_OWNER_ADDED, EVENT_SCHEDULED_MAINTENANCE_STATE_CHANGED,
    EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED, EVENT_STATUS_PAGE_ANNOUNCEMENT_CREATED,
    EVENT_STATUS_PAGE_CREATED, EVENT_STATUS_PAGE_OWNER_ADDED,
};
use ou_workers::{register_executors, WorkerRuntime};
use parking_lot::Mutex;
use serde_json::json;
use sqlx::PgPool;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

mod named_in_feeds;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A mail transport that keeps every email it is handed.
#[derive(Debug, Default)]
struct RecordingMail {
    sent: Mutex<Vec<EmailMessage>>,
    /// Whether nobody answers it.
    is_away: AtomicBool,
}

impl RecordingMail {
    fn take_sent(&self) -> Vec<EmailMessage> {
        std::mem::take(&mut *self.sent.lock())
    }
}

#[async_trait]
impl MailTransport for RecordingMail {
    fn provider_name(&self) -> &'static str {
        "RecordingTestTransport"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        if self.is_away.load(Ordering::Relaxed) {
            return Err(EmailError::Transport("connection refused".to_string()));
        }
        self.sent.lock().push(message.clone());
        Ok(Some(format!("msg-{}", Uuid::new_v4().simple())))
    }
}

#[derive(Debug)]
struct RecordingTransports(Arc<RecordingMail>);

#[async_trait]
impl MailTransport for RecordingTransports {
    fn provider_name(&self) -> &'static str {
        "RecordingTestTransport"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0.send_mail(message).await
    }
}

#[async_trait]
impl MailTransports for RecordingTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(RecordingTransports(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(RecordingTransports(Arc::clone(&self.0)))
    }
}

/// The server's SMTP settings, so the owners' emails go out.
async fn configure_smtp(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version")
           VALUES ($1, NOW(), NOW(), 1) ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "emailServerType" = 'Custom SMTP', "smtpHost" = 'smtp.test.local', "smtpPort" = 587,
               "smtpFromEmail" = 'alerts@oneuptime.com', "smtpFromName" = 'OneUptime'
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    Ok(())
}

fn deps_with_mail(pool: &PgPool, mail: Arc<RecordingMail>) -> ExecutorDeps {
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let mail = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(&service))),
        Arc::new(RecordingTransports(mail)),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://app.example.com/admin".to_owned(),
    ));
    ExecutorDeps::new(
        pool.clone(),
        service,
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_env(Arc::new(EnvSource::from_pairs([
        ("HTTP_PROTOCOL", "https"),
        ("HOST", "app.example.com"),
    ])))
    .with_mail_service(mail)
}

async fn run_job(deps: &ExecutorDeps, job_name: &str) -> Result<u64, Box<dyn std::error::Error>> {
    let (_stub, mut registry) = WorkerRuntime::default_in_memory_executors();
    register_executors(&mut registry, deps);
    let spec = find_job_spec(job_name, false).ok_or_else(|| format!("unknown job {job_name}"))?;
    let ctx = WorkerJobContext::new(job_name, spec.queue, json!({}), JobDeadline::none());
    let ended = registry.resolve(spec).execute(spec, &ctx).await?;
    // What it tells people goes out behind it.
    ou_workers::notices_on_their_way::finish().await;
    Ok(ended.records_processed)
}

/// A project, and a member of it with a verified address who gets `event_type` by email.
async fn project_with_member(
    pool: &PgPool,
    name: &str,
    email: &str,
    event_type: &str,
) -> Result<(Uuid, Uuid), sqlx::Error> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Acme', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project_id)
    .bind(format!("acme-{}", project_id.simple()))
    .execute(pool)
    .await?;
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(user_id)
    .bind(email)
    .bind(name)
    .bind(format!("user-{}", user_id.simple()))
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
    .bind(email)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationEmailRollupSetting" ("_id", "projectId", "userId", "isEnabled", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting" ("_id", "projectId", "userId", "eventType", "alertByEmail", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(event_type)
    .execute(pool)
    .await?;
    Ok((project_id, user_id))
}

/// What [`insert_row`] answers: the row's id, once it is made.
type RowMade<'a> =
    Pin<Box<dyn Future<Output = Result<Uuid, Box<dyn std::error::Error>>> + Send + 'a>>;

/// A row of `table` in `project_id` whose `name_column` (when the table has one) is `name`, every
/// other column it needs filled in, and a row made for each table a needed column refers to.
fn insert_row<'a>(
    pool: &'a PgPool,
    table: &'a str,
    project_id: Uuid,
    name_column: &'a str,
    name: &'a str,
) -> RowMade<'a> {
    Box::pin(async move {
        let required: Vec<(String, String, Option<i32>, Option<String>)> = sqlx::query_as(
            r#"SELECT c.column_name::text, c.data_type::text, c.character_maximum_length::int,
                      (SELECT ccu.table_name::text
                       FROM information_schema.key_column_usage kcu
                       JOIN information_schema.table_constraints tc
                         ON tc.constraint_name = kcu.constraint_name
                        AND tc.constraint_type = 'FOREIGN KEY'
                       JOIN information_schema.constraint_column_usage ccu
                         ON ccu.constraint_name = kcu.constraint_name
                       WHERE kcu.table_name = c.table_name AND kcu.column_name = c.column_name
                       LIMIT 1)
               FROM information_schema.columns c
               WHERE c.table_name = $1 AND c.is_nullable = 'NO' AND c.column_default IS NULL"#,
        )
        .bind(table)
        .fetch_all(pool)
        .await?;
        let has_name: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM information_schema.columns
                              WHERE table_name = $1 AND column_name = $2)"#,
        )
        .bind(table)
        .bind(name_column)
        .fetch_one(pool)
        .await?;
        let id = Uuid::new_v4();
        let mut columns = vec![r#""_id""#.to_string(), r#""projectId""#.to_string()];
        let mut values = vec!["$1".to_string(), "$2".to_string()];
        if has_name {
            columns.push(format!(r#""{name_column}""#));
            values.push("$3".to_string());
        }
        for (column, data_type, max_length, refers_to) in required {
            if ["_id", "projectId", name_column].contains(&column.as_str()) {
                continue;
            }
            let value = match (data_type.as_str(), refers_to) {
                ("uuid", Some(parent)) if parent != table => {
                    let parent_id = insert_row(pool, &parent, project_id, "name", &column).await?;
                    format!("'{parent_id}'")
                }
                ("uuid", _) => "gen_random_uuid()".to_string(),
                ("boolean", _) => "FALSE".to_string(),
                (
                    "integer" | "bigint" | "smallint" | "numeric" | "double precision" | "real",
                    _,
                ) => "0".to_string(),
                ("jsonb" | "json", _) => "'{}'".to_string(),
                ("timestamp with time zone" | "timestamp without time zone", _) => {
                    "NOW()".to_string()
                }
                _ => {
                    let text = format!("{}{}", column, id.simple());
                    let kept =
                        usize::try_from(max_length.unwrap_or(i32::MAX)).unwrap_or(usize::MAX);
                    format!("'{}'", text.chars().take(kept).collect::<String>())
                }
            };
            columns.push(format!(r#""{column}""#));
            values.push(value);
        }
        let sql = format!(
            r#"INSERT INTO "{table}" ({}) VALUES ({})"#,
            columns.join(", "),
            values.join(", ")
        );
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(project_id);
        if has_name {
            query = query.bind(name);
        }
        query.execute(pool).await?;
        Ok(id)
    })
}

/// A row of `table` in `project_id` named `name`.
async fn insert_named(
    pool: &PgPool,
    table: &str,
    project_id: Uuid,
    name: &str,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    insert_row(pool, table, project_id, "name", name).await
}

/// Links `resource_id` to `record_id` by the record's many-to-many `relation`.
async fn link(
    pool: &PgPool,
    record_table: &str,
    relation: &str,
    record_id: Uuid,
    resource_id: Uuid,
) -> Result<(), Box<dyn std::error::Error>> {
    let table = find_table(record_table).ok_or("no such table")?;
    let rel = find_relation(table, relation).ok_or("no such relation")?;
    let join_table = rel.join_table.ok_or("not many-to-many")?;
    let (source, target) = join_table_columns(table, rel);
    let sql = format!(r#"INSERT INTO "{join_table}" ("{source}", "{target}") VALUES ($1, $2)"#);
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(record_id)
        .bind(resource_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// The one email sent to `address`.
fn email_to<'a>(sent: &'a [EmailMessage], address: &str) -> Result<&'a EmailMessage, String> {
    let mut to: Vec<&EmailMessage> = sent.iter().filter(|m| m.to == address).collect();
    match (to.pop(), to.is_empty()) {
        (Some(message), true) => Ok(message),
        _ => Err(format!(
            "expected one email to {address}, got {:?}",
            sent.iter().map(|m| (&m.to, &m.subject)).collect::<Vec<_>>()
        )),
    }
}

#[tokio::test]
async fn the_created_incident_email_names_every_resource_it_affects() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    configure_smtp(&pool).await?;
    let (project_id, _owner) = project_with_member(
        &pool,
        "Ana Lee",
        "ana@acme.test",
        EVENT_INCIDENT_CREATED_OWNER,
    )
    .await?;
    let monitor = insert_named(&pool, "Monitor", project_id, "Checkout API").await?;
    let host = insert_named(&pool, "Host", project_id, "web-01").await?;
    let service = insert_named(&pool, "Service", project_id, "payments").await?;
    let other_project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Other', $2, NOW(), NOW(), 1)"#,
    )
    .bind(other_project)
    .bind(format!("other-{}", other_project.simple()))
    .execute(&pool)
    .await?;
    let foreign_host = insert_named(&pool, "Host", other_project, "not-ours").await?;

    let incident_id = insert_row(&pool, "Incident", project_id, "title", "Payments down").await?;
    sqlx::query(
        r#"UPDATE "Incident" SET "incidentNumber" = 7,
               "isOwnerNotifiedOfResourceCreation" = FALSE, "createdAt" = $2, "declaredAt" = $2
           WHERE "_id" = $1"#,
    )
    .bind(incident_id)
    .bind(Utc::now() - ChronoDuration::minutes(10))
    .execute(&pool)
    .await?;
    link(&pool, "Incident", "monitors", incident_id, monitor).await?;
    link(&pool, "Incident", "hosts", incident_id, host).await?;
    link(&pool, "Incident", "hosts", incident_id, foreign_host).await?;
    link(&pool, "Incident", "services", incident_id, service).await?;

    let mail = Arc::new(RecordingMail::default());
    let deps = deps_with_mail(&pool, Arc::clone(&mail));
    run_job(&deps, "IncidentOwner:SendCreatedResourceEmail").await?;

    let sent = mail.take_sent();
    let email = email_to(&sent, "ana@acme.test")?;
    assert!(
        email.html.contains("Checkout API, web-01, payments"),
        "the email names the monitor, the host and the service, in the card's order"
    );
    assert!(
        !email.html.contains("not-ours"),
        "a resource of another project is never named"
    );
    Ok(())
}

#[tokio::test]
async fn the_created_alert_email_names_the_breaching_series_for_its_monitor() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    configure_smtp(&pool).await?;
    let (project_id, _owner) =
        project_with_member(&pool, "Ana Lee", "ana@acme.test", EVENT_ALERT_CREATED_OWNER).await?;
    let monitor = insert_named(&pool, "Monitor", project_id, "Pod restarts").await?;
    let host = insert_named(&pool, "Host", project_id, "web-01").await?;

    // As its monitor's criteria opens it: the title ends with the pod it is about.
    let title = "Pod restarting - Pod: checkout-7d9f";
    let alert_id = insert_row(&pool, "Alert", project_id, "title", title).await?;
    sqlx::query(
        r#"UPDATE "Alert" SET "alertNumber" = 3, "monitorId" = $2,
               "seriesLabels" = $3, "isOwnerNotifiedOfAlertCreation" = FALSE, "createdAt" = $4
           WHERE "_id" = $1"#,
    )
    .bind(alert_id)
    .bind(monitor)
    .bind(json!({"resource.k8s.pod.name": "checkout-7d9f"}))
    .bind(Utc::now() - ChronoDuration::minutes(10))
    .execute(&pool)
    .await?;
    link(&pool, "Alert", "hosts", alert_id, host).await?;

    let mail = Arc::new(RecordingMail::default());
    let deps = deps_with_mail(&pool, Arc::clone(&mail));
    run_job(&deps, "AlertOwner:SendCreatedResourceEmail").await?;

    let sent = mail.take_sent();
    let email = email_to(&sent, "ana@acme.test")?;
    assert!(email.subject.ends_with(title), "{}", email.subject);
    assert!(
        email.html.contains("Pod: checkout-7d9f, web-01"),
        "the series' labels stand in for the monitor, then the host"
    );
    let delivered: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "OwnerNotificationDelivery" WHERE "resourceId" = $1"#,
    )
    .bind(alert_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(delivered, "Sent");
    Ok(())
}

/// Makes `user_id` an owner of `record_id` by name (`{owner_table}`), not yet told of it.
async fn add_owner(
    pool: &PgPool,
    owner_table: &str,
    record_column: &str,
    owner_column: &str,
    project_id: Uuid,
    record_id: Uuid,
    owner_id: Uuid,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    let sql = format!(
        r#"INSERT INTO "{owner_table}" ("_id", "projectId", "{record_column}", "{owner_column}",
               "isOwnerNotified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, FALSE, NOW(), NOW(), 1)"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(project_id)
        .bind(record_id)
        .bind(owner_id)
        .execute(pool)
        .await?;
    Ok(id)
}

/// Gives `user_id` a verified phone, and turns on their texts and calls for `event_type`.
async fn reach_by_phone(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    event_type: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "Project" SET "enableSmsNotifications" = TRUE, "enableCallNotifications" = TRUE
           WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(pool)
    .await?;
    for table in ["UserSMS", "UserCall"] {
        let sql = format!(
            r#"INSERT INTO "{table}" ("_id", "projectId", "userId", "phone", "isVerified",
                   "verificationCode", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, '+14155550123', TRUE, '000000', NOW(), NOW(), 1)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(user_id)
            .execute(pool)
            .await?;
    }
    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting"
           ("_id", "projectId", "userId", "eventType", "alertByEmail", "alertBySMS", "alertByCall",
            "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, TRUE, TRUE, NOW(), NOW(), 1)
           ON CONFLICT DO NOTHING"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(event_type)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"UPDATE "UserNotificationSetting" SET "alertBySMS" = TRUE, "alertByCall" = TRUE
           WHERE "projectId" = $1 AND "userId" = $2 AND "eventType" = $3"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(event_type)
    .execute(pool)
    .await?;
    Ok(())
}

/// Every SMS text and call the project's log holds.
async fn texts_and_calls(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<(Vec<String>, Vec<String>), sqlx::Error> {
    let texts: Vec<String> = sqlx::query_scalar(
        r#"SELECT "smsText" FROM "SmsLog" WHERE "projectId" = $1 ORDER BY "createdAt""#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let calls: Vec<String> = sqlx::query_scalar(
        r#"SELECT "callData"::text FROM "CallLog" WHERE "projectId" = $1 ORDER BY "createdAt""#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    Ok((texts, calls))
}

/// Node's `runResourceOwnerAddedJob` words for each resource's owners: the job, the record's
/// table and the owner tables' column for it, then Node's noun, title and dashboard page.
const RESOURCE_OWNER_JOBS: &[(&str, &str, &str, &str, &str, &str)] = &[
    (
        "CephClusterOwner:SendOwnerAddedNotification",
        "CephCluster",
        "cephClusterId",
        "Ceph cluster",
        "Ceph Cluster",
        "ceph",
    ),
    (
        "DashboardOwner:SendOwnerAddedNotification",
        "Dashboard",
        "dashboardId",
        "dashboard",
        "Dashboard",
        "dashboards",
    ),
    (
        "DatabaseServerOwner:SendOwnerAddedNotification",
        "DatabaseServer",
        "databaseServerId",
        "database",
        "Database",
        "databases",
    ),
    (
        "DockerHostOwner:SendOwnerAddedNotification",
        "DockerHost",
        "dockerHostId",
        "Docker host",
        "Docker Host",
        "docker",
    ),
    (
        "DockerSwarmClusterOwner:SendOwnerAddedNotification",
        "DockerSwarmCluster",
        "dockerSwarmClusterId",
        "Docker Swarm cluster",
        "Docker Swarm Cluster",
        "docker-swarm",
    ),
    (
        "HostOwner:SendOwnerAddedNotification",
        "Host",
        "hostId",
        "host",
        "Host",
        "host",
    ),
    (
        "IncomingCallPolicyOwner:SendOwnerAddedNotification",
        "IncomingCallPolicy",
        "incomingCallPolicyId",
        "incoming call policy",
        "Incoming Call Policy",
        "on-call-duty/incoming-call-policies",
    ),
    (
        "IoTFleetOwner:SendOwnerAddedNotification",
        "IoTFleet",
        "iotFleetId",
        "IoT fleet",
        "IoT Fleet",
        "iot",
    ),
    (
        "KubernetesClusterOwner:SendOwnerAddedNotification",
        "KubernetesCluster",
        "kubernetesClusterId",
        "Kubernetes cluster",
        "Kubernetes Cluster",
        "kubernetes",
    ),
    (
        "MessageQueueOwner:SendOwnerAddedNotification",
        "MessageQueue",
        "messageQueueId",
        "queue",
        "Queue",
        "queues",
    ),
    (
        "MonitorGroupOwner:SendOwnerAddedNotification",
        "MonitorGroup",
        "monitorGroupId",
        "monitor group",
        "Monitor Group",
        "monitor-groups",
    ),
    (
        "NetworkDeviceOwner:SendOwnerAddedEmail",
        "NetworkDevice",
        "networkDeviceId",
        "network device",
        "Network Device",
        "network-devices",
    ),
    (
        "OnCallDutyPolicyOwner:SendOwnerAddedNotification",
        "OnCallDutyPolicy",
        "onCallDutyPolicyId",
        "on-call policy",
        "On-Call Policy",
        "on-call-duty/policies",
    ),
    (
        "OnCallDutyPolicyScheduleOwner:SendOwnerAddedNotification",
        "OnCallDutyPolicySchedule",
        "onCallDutyPolicyScheduleId",
        "on-call schedule",
        "On-Call Schedule",
        "on-call-duty/schedules",
    ),
    (
        "OpenStackCloudOwner:SendOwnerAddedNotification",
        "OpenStackCloud",
        "openStackCloudId",
        "OpenStack cloud",
        "OpenStack Cloud",
        "openstack",
    ),
    (
        "PodmanHostOwner:SendOwnerAddedNotification",
        "PodmanHost",
        "podmanHostId",
        "Podman host",
        "Podman Host",
        "podman",
    ),
    (
        "ProxmoxClusterOwner:SendOwnerAddedNotification",
        "ProxmoxCluster",
        "proxmoxClusterId",
        "Proxmox cluster",
        "Proxmox Cluster",
        "proxmox",
    ),
    (
        "RumApplicationOwner:SendOwnerAddedNotification",
        "RumApplication",
        "rumApplicationId",
        "RUM application",
        "RUM Application",
        "rum",
    ),
    (
        "RunbookOwner:SendOwnerAddedNotification",
        "Runbook",
        "runbookId",
        "runbook",
        "Runbook",
        "runbooks",
    ),
    (
        "RunnerOwner:SendOwnerAddedNotification",
        "Runner",
        "runnerId",
        "Runner",
        "Runner",
        "runbooks/runners",
    ),
    (
        "ServerlessFunctionOwner:SendOwnerAddedNotification",
        "ServerlessFunction",
        "serverlessFunctionId",
        "serverless function",
        "Serverless Function",
        "serverless",
    ),
    (
        "ServiceOwner:SendOwnerAddedNotification",
        "Service",
        "serviceId",
        "service",
        "Service",
        "service",
    ),
    (
        "StorageArrayOwner:SendOwnerAddedNotification",
        "StorageArray",
        "storageArrayId",
        "storage array",
        "Storage Array",
        "storage-arrays",
    ),
    (
        "VMwareVCenterOwner:SendOwnerAddedNotification",
        "VMwareVCenter",
        "vmwareVCenterId",
        "VMware vCenter",
        "VMware vCenter",
        "vmware",
    ),
    (
        "WorkflowOwner:SendOwnerAddedNotification",
        "Workflow",
        "workflowId",
        "workflow",
        "Workflow",
        "workflows",
    ),
    (
        "XcpNgPoolOwner:SendOwnerAddedNotification",
        "XcpNgPool",
        "xcpNgPoolId",
        "XCP-ng pool",
        "XCP-ng Pool",
        "xcp-ng",
    ),
];

#[tokio::test]
async fn a_resources_new_owners_are_told_in_nodes_words() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    configure_smtp(&pool).await?;
    let (project_id, owner) = project_with_member(
        &pool,
        "Ana Lee",
        "ana@acme.test",
        EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED,
    )
    .await?;
    sqlx::query(r#"DELETE FROM "UserNotificationSetting" WHERE "userId" = $1"#)
        .bind(owner)
        .execute(&pool)
        .await?;
    reach_by_phone(
        &pool,
        project_id,
        owner,
        EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED,
    )
    .await?;
    let mail = Arc::new(RecordingMail::default());
    let deps = deps_with_mail(&pool, Arc::clone(&mail));
    for (job, table, record_column, noun, title, path) in RESOURCE_OWNER_JOBS {
        let record = insert_named(&pool, table, project_id, "prod-1").await?;
        let owner_table = format!("{table}OwnerUser");
        add_owner(
            &pool,
            &owner_table,
            record_column,
            "userId",
            project_id,
            record,
            owner,
        )
        .await?;
        run_job(&deps, job).await?;
        let sent = mail.take_sent();
        let email = email_to(&sent, "ana@acme.test").map_err(|e| format!("{job}: {e}"))?;
        assert_eq!(
            email.subject,
            format!("You have been added as an owner of the {noun} prod-1"),
            "{job}"
        );
        let link = format!("https://app.example.com/dashboard/{project_id}/{path}/{record}");
        assert!(email.html.contains(&link), "{job} links {link}");
        assert!(email.html.contains(title), "{job} names the {title}");
        let told: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "isOwnerNotified" FROM "{owner_table}" WHERE "{record_column}" = $1"#
        )))
        .bind(record)
        .fetch_one(&pool)
        .await?;
        assert!(told, "{job} marks the owner told");
    }
    let (texts, calls) = texts_and_calls(&pool, project_id).await?;
    let host_sentence = "You have been added as an owner of the host prod-1.";
    assert!(
        texts.contains(&ou_notifications::telephony_config::build_notification_sms(
            host_sentence
        )),
        "the SMS is Node's buildNotificationSms sentence: {texts:?}"
    );
    let call = format!(
        "This is a message from OneUptime. {host_sentence} To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
    );
    assert!(
        calls.iter().any(|data| data.contains(&call)),
        "the call says Node's words: {calls:?}"
    );
    let feed_items: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "HostFeed" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(feed_items, 0, "Node's owner-added jobs wrote no feed item");
    Ok(())
}

#[tokio::test]
async fn a_person_added_twice_to_a_record_is_told_once_and_a_non_member_never() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    configure_smtp(&pool).await?;
    let (project_id, owner) = project_with_member(
        &pool,
        "Ana Lee",
        "ana@acme.test",
        EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED,
    )
    .await?;
    let team: Uuid = sqlx::query_scalar(
        r#"SELECT "teamId" FROM "TeamMember" WHERE "userId" = $1 AND "projectId" = $2"#,
    )
    .bind(owner)
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let outsider = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, 'bo@else.test', 'Bo', $2, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(outsider)
    .bind(format!("bo-{}", outsider.simple()))
    .execute(&pool)
    .await?;
    let host = insert_named(&pool, "Host", project_id, "web-01").await?;
    add_owner(
        &pool,
        "HostOwnerTeam",
        "hostId",
        "teamId",
        project_id,
        host,
        team,
    )
    .await?;
    add_owner(
        &pool,
        "HostOwnerUser",
        "hostId",
        "userId",
        project_id,
        host,
        owner,
    )
    .await?;
    add_owner(
        &pool,
        "HostOwnerUser",
        "hostId",
        "userId",
        project_id,
        host,
        outsider,
    )
    .await?;
    let mail = Arc::new(RecordingMail::default());
    let deps = deps_with_mail(&pool, Arc::clone(&mail));
    run_job(&deps, "HostOwner:SendOwnerAddedNotification").await?;
    let sent = mail.take_sent();
    assert_eq!(
        sent.len(),
        1,
        "Ana is told once; Bo, not a member, is not told"
    );
    assert_eq!(sent[0].to, "ana@acme.test");
    let untold: i64 = sqlx::query_scalar(
        r#"SELECT (SELECT COUNT(*) FROM "HostOwnerTeam" WHERE "hostId" = $1 AND NOT "isOwnerNotified")
                + (SELECT COUNT(*) FROM "HostOwnerUser" WHERE "hostId" = $1 AND NOT "isOwnerNotified")"#,
    )
    .bind(host)
    .fetch_one(&pool)
    .await?;
    assert_eq!(untold, 0, "every row is marked told");
    Ok(())
}

#[tokio::test]
async fn records_with_their_own_words_tell_their_new_owners_as_node_did() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    configure_smtp(&pool).await?;
    let (project_id, owner) = project_with_member(
        &pool,
        "Ana Lee",
        "ana@acme.test",
        EVENT_INCIDENT_OWNER_ADDED,
    )
    .await?;
    reach_by_phone(&pool, project_id, owner, EVENT_INCIDENT_OWNER_ADDED).await?;
    for event_type in [
        EVENT_MONITOR_OWNER_ADDED,
        EVENT_SCHEDULED_MAINTENANCE_OWNER_ADDED,
        EVENT_STATUS_PAGE_OWNER_ADDED,
        EVENT_PROBE_OWNER_ADDED,
    ] {
        sqlx::query(
            r#"INSERT INTO "UserNotificationSetting" ("_id", "projectId", "userId", "eventType", "alertByEmail", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(owner)
        .bind(event_type)
        .execute(&pool)
        .await?;
    }
    let mail = Arc::new(RecordingMail::default());
    let deps = deps_with_mail(&pool, Arc::clone(&mail));

    // An incident: its number and title, in the subject, the SMS and the call.
    let incident = insert_row(&pool, "Incident", project_id, "title", "Payments down").await?;
    sqlx::query(r#"UPDATE "Incident" SET "incidentNumber" = 7 WHERE "_id" = $1"#)
        .bind(incident)
        .execute(&pool)
        .await?;
    add_owner(
        &pool,
        "IncidentOwnerUser",
        "incidentId",
        "userId",
        project_id,
        incident,
        owner,
    )
    .await?;
    run_job(&deps, "IncidentOwner:SendOwnerAddedEmail").await?;
    let sent = mail.take_sent();
    let email = email_to(&sent, "ana@acme.test")?;
    assert_eq!(
        email.subject,
        "You have been added as the owner of Incident #7 - Payments down"
    );
    let (texts, calls) = texts_and_calls(&pool, project_id).await?;
    assert!(
        texts.contains(&ou_notifications::telephony_config::build_notification_sms(
            "You have been added as the owner of the incident #7 (Payments down)."
        )),
        "the SMS is Node's: {texts:?} {calls:?}"
    );
    assert!(calls.iter().any(|data| data.contains(
        "This is a message from OneUptime. You have been added as the owner of the incident #7 (Payments down). To unsubscribe from this notification go to User Settings in OneUptime Dashboard.  Good bye."
    )));
    let feed_items: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentFeed" WHERE "incidentId" = $1 AND "incidentFeedEventType" = 'OwnerNotificationSent'"#,
    )
    .bind(incident)
    .fetch_one(&pool)
    .await?;
    assert_eq!(feed_items, 0, "Node wrote no feed item for an owner added");

    // A monitor: where it checks.
    let monitor = insert_named(&pool, "Monitor", project_id, "Checkout API").await?;
    sqlx::query(
        r#"UPDATE "Monitor" SET "monitorType" = 'API', "monitorSteps" = $2 WHERE "_id" = $1"#,
    )
    .bind(monitor)
    .bind(
        json!({"_type": "MonitorSteps", "value": {"monitorStepsInstanceArray": [
            {"_type": "MonitorStep", "value": {
                "monitorDestination": {"_type": "URL", "value": "https://api.acme.com/health"},
                "requestType": "POST"
            }}
        ]}}),
    )
    .execute(&pool)
    .await?;
    add_owner(
        &pool,
        "MonitorOwnerUser",
        "monitorId",
        "userId",
        project_id,
        monitor,
        owner,
    )
    .await?;
    run_job(&deps, "MonitorOwner:SendOwnerAddedEmail").await?;
    let sent = mail.take_sent();
    let email = email_to(&sent, "ana@acme.test")?;
    assert_eq!(
        email.subject,
        "You have been added as the owner of the monitor."
    );
    assert!(email.html.contains("https://api.acme.com/health"));

    // A scheduled maintenance event, a status page and a probe.
    let event = insert_row(
        &pool,
        "ScheduledMaintenance",
        project_id,
        "title",
        "DB upgrade",
    )
    .await?;
    sqlx::query(
        r#"UPDATE "ScheduledMaintenance" SET "scheduledMaintenanceNumber" = 3 WHERE "_id" = $1"#,
    )
    .bind(event)
    .execute(&pool)
    .await?;
    add_owner(
        &pool,
        "ScheduledMaintenanceOwnerUser",
        "scheduledMaintenanceId",
        "userId",
        project_id,
        event,
        owner,
    )
    .await?;
    run_job(&deps, "ScheduledMaintenanceOwner:SendOwnerAddedEmail").await?;
    let page = insert_named(&pool, "StatusPage", project_id, "Acme Status").await?;
    add_owner(
        &pool,
        "StatusPageOwnerUser",
        "statusPageId",
        "userId",
        project_id,
        page,
        owner,
    )
    .await?;
    run_job(&deps, "StatusPageOwner:SendOwnerAddedEmail").await?;
    let probe = insert_named(&pool, "Probe", project_id, "eu-west").await?;
    add_owner(
        &pool,
        "ProbeOwnerUser",
        "probeId",
        "userId",
        project_id,
        probe,
        owner,
    )
    .await?;
    run_job(&deps, "ProbeOwner:SendOwnerAddedEmail").await?;
    let subjects: Vec<String> = mail.take_sent().into_iter().map(|m| m.subject).collect();
    assert_eq!(
        subjects,
        vec![
            "You have been added as the owner of Scheduled Maintenance #3 - DB upgrade".to_string(),
            "You have been added as the owner of the status page.".to_string(),
            "[Probe] Owner of eu-west".to_string(),
        ]
    );

    // An SLO and a data table, told as Node's jobs told them.
    let slo = insert_named(
        &pool,
        "ServiceLevelObjective",
        project_id,
        "Checkout availability",
    )
    .await?;
    sqlx::query(
        r#"UPDATE "ServiceLevelObjective" SET "targetPercentage" = 99.9, "windowType" = 'Rolling', "windowDays" = 28 WHERE "_id" = $1"#,
    )
    .bind(slo)
    .execute(&pool)
    .await?;
    add_owner(
        &pool,
        "ServiceLevelObjectiveOwnerUser",
        "serviceLevelObjectiveId",
        "userId",
        project_id,
        slo,
        owner,
    )
    .await?;
    run_job(&deps, "SloOwners:SendOwnerAddedNotification").await?;
    let sent = mail.take_sent();
    let email = email_to(&sent, "ana@acme.test")?;
    assert_eq!(
        email.subject,
        "You have been added as the owner of the service level objective."
    );
    assert!(email
        .html
        .contains("Its objective is 99.9% over a rolling 28 days."));
    let table = insert_named(&pool, "DataAsset", project_id, "orders").await?;
    sqlx::query(r#"UPDATE "DataAsset" SET "schemaName" = 'public' WHERE "_id" = $1"#)
        .bind(table)
        .execute(&pool)
        .await?;
    add_owner(
        &pool,
        "DataAssetOwnerUser",
        "dataAssetId",
        "userId",
        project_id,
        table,
        owner,
    )
    .await?;
    run_job(&deps, "DataAssetOwner:SendOwnerAddedNotification").await?;
    let sent = mail.take_sent();
    let email = email_to(&sent, "ana@acme.test")?;
    assert_eq!(
        email.subject,
        "You have been added as an owner of the table public.orders"
    );
    Ok(())
}

// ============================================================================
// What a record's events tell its owners (#14567): created, state changed, a note posted,
// members added and an announcement, each with Node's one feed item
// ============================================================================

/// Node's `buildNotificationSms(sentence)`.
fn node_sms(sentence: &str) -> String {
    ou_notifications::telephony_config::build_notification_sms(sentence)
}

/// What Node's owner calls say around `sentence`.
fn node_call(sentence: &str) -> String {
    format!(
        "This is a message from OneUptime. {sentence} To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
    )
}

/// The one email to `address` whose subject is `subject`.
fn email_titled<'a>(
    sent: &'a [EmailMessage],
    address: &str,
    subject: &str,
) -> Result<&'a EmailMessage, String> {
    let matching: Vec<&EmailMessage> = sent
        .iter()
        .filter(|m| m.to == address && m.subject == subject)
        .collect();
    match matching.as_slice() {
        [message] => Ok(message),
        _ => Err(format!(
            "expected one email {subject:?} to {address}, got {:?}",
            sent.iter().map(|m| (&m.to, &m.subject)).collect::<Vec<_>>()
        )),
    }
}

/// Tells `user_id` of `event_type` by email, and by SMS and call too: they have a verified
/// phone already ([`reach_by_phone`]).
async fn tell_of(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    event_type: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting"
           ("_id", "projectId", "userId", "eventType", "alertByEmail", "alertBySMS", "alertByCall",
            "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, TRUE, TRUE, NOW(), NOW(), 1)
           ON CONFLICT DO NOTHING"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(event_type)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"UPDATE "UserNotificationSetting"
           SET "alertByEmail" = TRUE, "alertBySMS" = TRUE, "alertByCall" = TRUE
           WHERE "projectId" = $1 AND "userId" = $2 AND "eventType" = $3"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(event_type)
    .execute(pool)
    .await?;
    Ok(())
}

/// Another member of `project_id`'s owners team, with a verified address.
async fn another_member(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    email: &str,
) -> Result<Uuid, sqlx::Error> {
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(user_id)
    .bind(email)
    .bind(name)
    .bind(format!("user-{}", user_id.simple()))
    .execute(pool)
    .await?;
    let team_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Team" WHERE "projectId" = $1 AND "name" = 'Owners'"#,
    )
    .bind(project_id)
    .fetch_one(pool)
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
    .bind(email)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationEmailRollupSetting" ("_id", "projectId", "userId", "isEnabled", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(user_id)
}

/// A state of `table` named `name`, in `color`.
async fn state(
    pool: &PgPool,
    table: &str,
    project_id: Uuid,
    name: &str,
    color: &str,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let id = insert_named(pool, table, project_id, name).await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "{table}" SET "color" = $2 WHERE "_id" = $1"#
    )))
    .bind(id)
    .bind(color)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A state change of `record_id` (named by `record_column`) to `state_id` (`state_column`),
/// started `at`, and whether its owners were told of it.
#[allow(clippy::too_many_arguments)]
async fn state_change(
    pool: &PgPool,
    table: &str,
    project_id: Uuid,
    record_column: &str,
    record_id: Uuid,
    state_column: &str,
    state_id: Uuid,
    at: chrono::DateTime<Utc>,
    told: bool,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let id = insert_row(pool, table, project_id, "name", "").await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "{table}" SET "{record_column}" = $2, "{state_column}" = $3, "startsAt" = $4,
               "createdAt" = $4, "isOwnerNotified" = $5
           WHERE "_id" = $1"#
    )))
    .bind(id)
    .bind(record_id)
    .bind(state_id)
    .bind(at)
    .bind(told)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A note on `record_id` in `table`, saying `note`, published when it is a public one.
async fn note(
    pool: &PgPool,
    table: &str,
    project_id: Uuid,
    record_column: &str,
    record_id: Uuid,
    note: &str,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let id = insert_row(pool, table, project_id, "note", note).await?;
    let published = if table.contains("Public") {
        r#", "isPublished" = TRUE"#
    } else {
        ""
    };
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "{table}" SET "{record_column}" = $2, "isOwnerNotified" = FALSE{published}
           WHERE "_id" = $1"#
    )))
    .bind(id)
    .bind(record_id)
    .execute(pool)
    .await?;
    Ok(id)
}

/// The owner feed items of `record_id` in `table`: what each says, its details and colour.
async fn owner_feed(
    pool: &PgPool,
    table: &str,
    record_column: &str,
    record_id: Uuid,
) -> Result<Vec<(String, Option<String>, String)>, sqlx::Error> {
    let event_column = format!(
        "{}FeedEventType",
        record_column.strip_suffix("Id").unwrap_or(record_column)
    );
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "feedInfoInMarkdown", "moreInformationInMarkdown", "displayColor"
           FROM "{table}"
           WHERE "{record_column}" = $1 AND "{event_column}" = 'OwnerNotificationSent'
           ORDER BY "createdAt" ASC"#
    )))
    .bind(record_id)
    .fetch_all(pool)
    .await
}

/// That `user_id`'s on-call page of the record `column` names reached them.
async fn page_reached(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    column: &str,
    record_id: Uuid,
) -> Result<(), sqlx::Error> {
    let (log_id, log_timeline_id, user_log_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "projectId", "status", "statusMessage", "userNotificationEventType", "{column}", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Executing', 'Started', 'Incident Created', $3, 1, NOW(), NOW())"#
    )))
    .bind(log_id)
    .bind(project_id)
    .bind(record_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "projectId", "onCallDutyPolicyExecutionLogId", "userNotificationEventType", "status", "statusMessage", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'Incident Created', 'Executing', 'Paging', 1, NOW(), NOW())"#,
    )
    .bind(log_timeline_id)
    .bind(project_id)
    .bind(log_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "projectId", "userId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "status", "statusMessage", "userNotificationEventType", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, 'Executing', 'Paging', 'Incident Created', 1, NOW(), NOW())"#,
    )
    .bind(user_log_id)
    .bind(project_id)
    .bind(user_id)
    .bind(log_id)
    .bind(log_timeline_id)
    .execute(pool)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "UserOnCallLogTimeline" ("_id", "projectId", "userId", "userNotificationLogId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userNotificationEventType", "status", "statusMessage", "{column}", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, $6, 'Incident Created', 'Sent', 'Paged by email', $7, 1, NOW(), NOW())"#
    )))
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(user_log_id)
    .bind(log_id)
    .bind(log_timeline_id)
    .bind(record_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// The status and feed status of each owner `kind` of `event_id` tells.
async fn deliveries(
    pool: &PgPool,
    kind: &str,
    event_id: Uuid,
) -> Result<Vec<(Uuid, String, Option<String>)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "userId", "status", "feedStatus" FROM "OwnerNotificationDelivery"
           WHERE "kind" = $1 AND "eventId" = $2 ORDER BY "createdAt" ASC"#,
    )
    .bind(kind)
    .bind(event_id)
    .fetch_all(pool)
    .await
}

#[tokio::test]
async fn an_incidents_events_are_told_in_nodes_words_and_its_feed_names_whom_they_reached(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    configure_smtp(&pool).await?;
    let now = Utc::now();
    let (project_id, ana) = project_with_member(
        &pool,
        "Ana Lee",
        "ana@acme.test",
        EVENT_INCIDENT_CREATED_OWNER,
    )
    .await?;
    reach_by_phone(&pool, project_id, ana, EVENT_INCIDENT_CREATED_OWNER).await?;
    for event_type in [EVENT_INCIDENT_STATE_CHANGED, EVENT_INCIDENT_NOTE_POSTED] {
        tell_of(&pool, project_id, ana, event_type).await?;
    }
    // Bo has not turned on the notes.
    let bo = another_member(&pool, project_id, "Bo Chen", "bo@acme.test").await?;
    for event_type in [EVENT_INCIDENT_CREATED_OWNER, EVENT_INCIDENT_STATE_CHANGED] {
        tell_of(&pool, project_id, bo, event_type).await?;
    }
    let critical = state(&pool, "IncidentSeverity", project_id, "Critical", "#dc2626").await?;
    let investigating = state(
        &pool,
        "IncidentState",
        project_id,
        "Investigating",
        "#f59e0b",
    )
    .await?;
    let resolved = state(&pool, "IncidentState", project_id, "resolved", "#22c55e").await?;
    let incident = insert_row(&pool, "Incident", project_id, "title", "Payments down").await?;
    sqlx::query(
        r#"UPDATE "Incident" SET "incidentNumber" = 7, "incidentSeverityId" = $2,
               "currentIncidentStateId" = $3, "rootCause" = 'Disk **full**',
               "isOwnerNotifiedOfResourceCreation" = FALSE, "createdAt" = $4
           WHERE "_id" = $1"#,
    )
    .bind(incident)
    .bind(critical)
    .bind(investigating)
    .bind(Utc::now() - ChronoDuration::minutes(10))
    .execute(&pool)
    .await?;
    for owner in [ana, bo] {
        add_owner(
            &pool,
            "IncidentOwnerUser",
            "incidentId",
            "userId",
            project_id,
            incident,
            owner,
        )
        .await?;
    }
    // Bo was paged for the incident: he is not told again that it was created.
    page_reached(&pool, project_id, bo, "triggeredByIncidentId", incident).await?;
    let mail = Arc::new(RecordingMail::default());
    let deps = deps_with_mail(&pool, Arc::clone(&mail));

    // Created.
    run_job(&deps, "IncidentOwner:SendCreatedResourceEmail").await?;
    let sent = mail.take_sent();
    let email = email_titled(&sent, "ana@acme.test", "[New Incident #7] - Payments down")?;
    assert!(
        email
            .html
            .contains("Critical · Investigating · None · Disk full · Acme"),
        "the preheader sums up the severity, state, resources, root cause and project"
    );
    assert!(
        !sent.iter().any(|m| m.to == "bo@acme.test"),
        "the owner the page reached is not told again"
    );
    let (texts, calls) = texts_and_calls(&pool, project_id).await?;
    assert!(texts.contains(&node_sms("New incident created: #7 (Payments down).")));
    let call = node_call("New incident created: #7 (Payments down).");
    assert!(calls.iter().any(|data| data.contains(&call)), "{calls:?}");
    let feed = owner_feed(&pool, "IncidentFeed", "incidentId", incident).await?;
    assert_eq!(
        feed,
        vec![(
            "Owners were notified that this incident was created.".to_string(),
            Some(
                "- Ana Lee\n\nNot notified again, as the on-call page reached them: Bo Chen.\n"
                    .to_string()
            ),
            "#ffbf53".to_string(),
        )]
    );
    assert_eq!(
        deliveries(&pool, "IncidentCreated", incident).await?,
        vec![(ana, "Sent".to_string(), Some("Written".to_string()))]
    );

    // State changed, from Investigating to resolved.
    state_change(
        &pool,
        "IncidentStateTimeline",
        project_id,
        "incidentId",
        incident,
        "incidentStateId",
        investigating,
        now - ChronoDuration::minutes(30),
        true,
    )
    .await?;
    state_change(
        &pool,
        "IncidentStateTimeline",
        project_id,
        "incidentId",
        incident,
        "incidentStateId",
        resolved,
        now - ChronoDuration::minutes(2),
        false,
    )
    .await?;
    run_job(&deps, "IncidentOwner:SendStateChangeEmail").await?;
    let sent = mail.take_sent();
    let email = email_titled(
        &sent,
        "ana@acme.test",
        "[Resolved Incident #7] - Payments down",
    )?;
    assert!(
        email.html.contains("Was Investigating for 28"),
        "{}",
        email.html
    );
    let (texts, calls) = texts_and_calls(&pool, project_id).await?;
    let sentence = "Incident #7 (Payments down) state changed from Investigating to resolved.";
    assert!(texts.contains(&node_sms(
        "Incident #7 (Payments down) - state changed from Investigating to resolved."
    )));
    assert!(calls.iter().any(|data| data.contains(&node_call(sentence))));
    let feed = owner_feed(&pool, "IncidentFeed", "incidentId", incident).await?;
    assert_eq!(feed.len(), 2);
    assert_eq!(
        feed[1],
        (
            "Owners were notified that this incident is now **resolved**.".to_string(),
            Some(format!(
                "- [Ana Lee](https://app.example.com/dashboard/{project_id}/users/{ana})\n- [Bo Chen](https://app.example.com/dashboard/{project_id}/users/{bo})\n"
            )),
            "#3b82f6".to_string(),
        ),
        "a state change tells every owner, the one the page reached too, and its feed links \
         whom it told, as Node's getUserMarkdownString did"
    );

    // A private note.
    note(
        &pool,
        "IncidentInternalNote",
        project_id,
        "incidentId",
        incident,
        "Rolled back",
    )
    .await?;
    run_job(&deps, "IncidentOwner:SendsNotePostedEmail").await?;
    let sent = mail.take_sent();
    email_titled(
        &sent,
        "ana@acme.test",
        "[Update Incident #7] - Payments down",
    )?;
    let (_, calls) = texts_and_calls(&pool, project_id).await?;
    assert!(calls.iter().any(|data| data.contains(&node_call(
        "New note posted on incident #7 (Payments down). To see the note, go to OneUptime Dashboard."
    ))));
    let feed = owner_feed(&pool, "IncidentFeed", "incidentId", incident).await?;
    assert_eq!(
        feed[2],
        (
            "Owners were notified of the new private note.".to_string(),
            Some(
                "- Ana Lee\n\nNot notified, as this notification is off in their settings: Bo Chen.\n"
                    .to_string()
            ),
            "#3b82f6".to_string(),
        ),
        "the owner who has not turned the notes on is named apart, with why"
    );
    Ok(())
}

/// `user_id` given `role_id` on `incident_id`, and whether they were told of it.
async fn give_role(
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
    user_id: Uuid,
    role_id: Uuid,
    told: bool,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentMember" ("_id", "projectId", "incidentId", "userId", "incidentRoleId", "isMemberNotified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, $6, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(incident_id)
    .bind(user_id)
    .bind(role_id)
    .bind(told)
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn a_person_given_a_role_on_an_incident_is_told_in_nodes_words_and_no_feed_item_says_so(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    configure_smtp(&pool).await?;
    let (project_id, ana) = project_with_member(
        &pool,
        "Ana Lee",
        "ana@acme.test",
        EVENT_INCIDENT_MEMBER_ADDED,
    )
    .await?;
    reach_by_phone(&pool, project_id, ana, EVENT_INCIDENT_MEMBER_ADDED).await?;
    // Bo has not turned this notification on.
    let bo = another_member(&pool, project_id, "Bo Chen", "bo@acme.test").await?;
    let critical = state(&pool, "IncidentSeverity", project_id, "Critical", "#dc2626").await?;
    let investigating = state(
        &pool,
        "IncidentState",
        project_id,
        "Investigating",
        "#f59e0b",
    )
    .await?;
    let commander = insert_named(&pool, "IncidentRole", project_id, "Incident Commander").await?;
    let responder = insert_named(&pool, "IncidentRole", project_id, "Responder").await?;
    let incident = insert_row(&pool, "Incident", project_id, "title", "Payments down").await?;
    sqlx::query(
        r#"UPDATE "Incident" SET "incidentNumber" = 7, "incidentSeverityId" = $2,
               "currentIncidentStateId" = $3, "isOwnerNotifiedOfResourceCreation" = TRUE
           WHERE "_id" = $1"#,
    )
    .bind(incident)
    .bind(critical)
    .bind(investigating)
    .execute(&pool)
    .await?;
    let anas = give_role(&pool, project_id, incident, ana, commander, false).await?;
    let bos = give_role(&pool, project_id, incident, bo, responder, false).await?;
    let mail = Arc::new(RecordingMail::default());
    let deps = deps_with_mail(&pool, Arc::clone(&mail));

    run_job(&deps, "IncidentMember:SendMemberAddedEmail").await?;
    let sent = mail.take_sent();
    let email = email_titled(
        &sent,
        "ana@acme.test",
        "You have been assigned as Incident Commander to Incident #7 - Payments down",
    )?;
    for said in ["Incident Commander", "Investigating", "Critical"] {
        assert!(email.html.contains(said), "{said}: {}", email.html);
    }
    assert_eq!(sent.len(), 1, "Bo is not told of what he did not turn on");
    let bos_settings: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "UserNotificationSetting" WHERE "userId" = $1"#)
            .bind(bo)
            .fetch_one(&pool)
            .await?;
    assert_eq!(bos_settings, 0, "nor is it turned on for him");
    let sentence =
        "You have been assigned as Incident Commander to the incident #7 (Payments down).";
    let (texts, calls) = texts_and_calls(&pool, project_id).await?;
    assert_eq!(texts, [node_sms(sentence)]);
    assert!(
        calls.iter().any(|data| data.contains(&node_call(sentence))),
        "{calls:?}"
    );
    assert_eq!(
        deliveries(&pool, "IncidentMemberAdded", anas).await?,
        vec![(ana, "Sent".to_string(), Some("NotWritten".to_string()))]
    );
    for row in [anas, bos] {
        let told: bool = sqlx::query_scalar(
            r#"SELECT "isMemberNotified" FROM "IncidentMember" WHERE "_id" = $1"#,
        )
        .bind(row)
        .fetch_one(&pool)
        .await?;
        assert!(told, "a row is read once");
    }

    // A run took Ana's other role and stopped before telling her.
    let other = give_role(&pool, project_id, incident, ana, responder, true).await?;
    let stopped_at = Utc::now() - ChronoDuration::minutes(10);
    sqlx::query(
        r#"INSERT INTO "OwnerNotificationDelivery"
           ("_id", "version", "projectId", "kind", "resourceId", "eventId", "occurrence",
            "userId", "isProjectOwner", "status", "attempts", "attemptedAt", "feedStatus",
            "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'IncidentMemberAdded', $3, $4, 1, $5, FALSE, 'Pending', 1, $6,
                   'Pending', $6, $6)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(incident)
    .bind(other)
    .bind(ana)
    .bind(stopped_at)
    .execute(&pool)
    .await?;
    run_job(&deps, "IncidentMember:SendMemberAddedEmail").await?;
    let sent = mail.take_sent();
    email_titled(
        &sent,
        "ana@acme.test",
        "You have been assigned as Responder to Incident #7 - Payments down",
    )?;
    assert_eq!(sent.len(), 1);
    assert_eq!(
        deliveries(&pool, "IncidentMemberAdded", other).await?,
        vec![(ana, "Sent".to_string(), Some("NotWritten".to_string()))]
    );
    assert!(
        owner_feed(&pool, "IncidentFeed", "incidentId", incident)
            .await?
            .is_empty(),
        "as in Node, the incident's feed does not say so"
    );
    Ok(())
}

#[tokio::test]
async fn an_alerts_events_are_told_in_nodes_words_and_a_flapping_condition_is_called_out(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    configure_smtp(&pool).await?;
    let now = Utc::now();
    let (project_id, ana) =
        project_with_member(&pool, "Ana Lee", "ana@acme.test", EVENT_ALERT_CREATED_OWNER).await?;
    reach_by_phone(&pool, project_id, ana, EVENT_ALERT_CREATED_OWNER).await?;
    for event_type in [EVENT_ALERT_STATE_CHANGED, EVENT_ALERT_NOTE_POSTED] {
        tell_of(&pool, project_id, ana, event_type).await?;
    }
    let monitor = insert_named(&pool, "Monitor", project_id, "Checkout API").await?;
    let firing = state(&pool, "AlertState", project_id, "Firing", "#ef4444").await?;
    let resolved = state(&pool, "AlertState", project_id, "Resolved", "#22c55e").await?;
    // The same condition fired twice before in the last two hours.
    for _ in 0..2 {
        let earlier = insert_row(&pool, "Alert", project_id, "title", "CPU high").await?;
        sqlx::query(
            r#"UPDATE "Alert" SET "monitorId" = $2, "createdCriteriaId" = 'criteria-1',
                   "isOwnerNotifiedOfAlertCreation" = TRUE, "createdAt" = $3
               WHERE "_id" = $1"#,
        )
        .bind(earlier)
        .bind(monitor)
        .bind(Utc::now() - ChronoDuration::minutes(40))
        .execute(&pool)
        .await?;
    }
    let alert = insert_row(&pool, "Alert", project_id, "title", "CPU high").await?;
    sqlx::query(
        r#"UPDATE "Alert" SET "alertNumber" = 3, "monitorId" = $2, "createdCriteriaId" = 'criteria-1',
               "currentAlertStateId" = $3, "rootCause" = 'CPU **pegged**',
               "isOwnerNotifiedOfAlertCreation" = FALSE, "createdAt" = $4
           WHERE "_id" = $1"#,
    )
    .bind(alert)
    .bind(monitor)
    .bind(firing)
    .bind(Utc::now() - ChronoDuration::minutes(5))
    .execute(&pool)
    .await?;
    add_owner(
        &pool,
        "AlertOwnerUser",
        "alertId",
        "userId",
        project_id,
        alert,
        ana,
    )
    .await?;
    let mail = Arc::new(RecordingMail::default());
    let deps = deps_with_mail(&pool, Arc::clone(&mail));

    run_job(&deps, "AlertOwner:SendCreatedResourceEmail").await?;
    let sent = mail.take_sent();
    let email = email_titled(&sent, "ana@acme.test", "[New Alert #3] - CPU high")?;
    assert!(email
        .html
        .contains("This condition has fired 3 times in the last 2 hours."));
    assert!(
        email
            .html
            .contains("CPU pegged · Checkout API · 3 firings in 2h"),
        "the preheader names the root cause, the resource and the firings"
    );
    let (texts, calls) = texts_and_calls(&pool, project_id).await?;
    assert!(texts.contains(&node_sms("New alert created: #3 (CPU high).")));
    assert!(calls
        .iter()
        .any(|data| data.contains(&node_call("New alert created: #3 (CPU high)."))));
    let feed = owner_feed(&pool, "AlertFeed", "alertId", alert).await?;
    assert_eq!(
        feed,
        vec![(
            "Owners were notified that this alert was created.".to_string(),
            Some("- Ana Lee\n".to_string()),
            "#ffbf53".to_string(),
        )]
    );

    state_change(
        &pool,
        "AlertStateTimeline",
        project_id,
        "alertId",
        alert,
        "alertStateId",
        firing,
        now - ChronoDuration::minutes(5),
        true,
    )
    .await?;
    let change = state_change(
        &pool,
        "AlertStateTimeline",
        project_id,
        "alertId",
        alert,
        "alertStateId",
        resolved,
        now - ChronoDuration::minutes(1),
        false,
    )
    .await?;
    // As a change by hand is stored: with a link to the person who made it.
    sqlx::query(r#"UPDATE "AlertStateTimeline" SET "rootCause" = $2 WHERE "_id" = $1"#)
        .bind(change)
        .bind("Alert state created by [Bo Kim](https://ou.test/dashboard/p1/users/u1)")
        .execute(&pool)
        .await?;
    run_job(&deps, "AlertOwner:SendStateChangeEmail").await?;
    let sent = mail.take_sent();
    let email = email_titled(&sent, "ana@acme.test", "[Resolved Alert #3] - CPU high")?;
    assert!(email
        .html
        .contains("Resolved · Checkout API · Was Firing for 4"));
    let (_, cause) = email
        .html
        .split_once("Root Cause:")
        .ok_or("the email has a row for the cause")?;
    let (cause, _) = cause
        .split_once("Duration in Previous State:")
        .ok_or("the cause is told before how long it was Firing")?;
    assert!(cause.contains("Alert state created by"), "{cause}");
    assert!(cause.contains(">Bo Kim</a>"), "{cause}");
    let (texts, _) = texts_and_calls(&pool, project_id).await?;
    assert!(texts.contains(&node_sms(
        "Alert #3 (CPU high) - state changed from Firing to Resolved."
    )));

    // A note on an alert nobody owns any more: the project's owners are told in their place.
    sqlx::query(r#"DELETE FROM "AlertOwnerUser" WHERE "alertId" = $1"#)
        .bind(alert)
        .execute(&pool)
        .await?;
    note(
        &pool,
        "AlertInternalNote",
        project_id,
        "alertId",
        alert,
        "Scaled out",
    )
    .await?;
    run_job(&deps, "AlertOwner:SendsNotePostedEmail").await?;
    let sent = mail.take_sent();
    email_titled(&sent, "ana@acme.test", "[Update Alert #3] - CPU high")?;
    let feed = owner_feed(&pool, "AlertFeed", "alertId", alert).await?;
    assert_eq!(feed.len(), 3);
    assert_eq!(
        feed[2].0,
        "The Project Owners were notified of the new private note, as this alert has no owners yet."
    );
    Ok(())
}

#[tokio::test]
async fn an_episodes_events_are_told_in_nodes_words_and_new_members_in_one_notification(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    configure_smtp(&pool).await?;
    let now = Utc::now();
    let (project_id, ana) = project_with_member(
        &pool,
        "Ana Lee",
        "ana@acme.test",
        EVENT_INCIDENT_EPISODE_CREATED,
    )
    .await?;
    reach_by_phone(&pool, project_id, ana, EVENT_INCIDENT_EPISODE_CREATED).await?;
    for event_type in [
        EVENT_INCIDENT_EPISODE_NOTE_POSTED,
        EVENT_INCIDENT_ADDED_TO_EPISODE,
        EVENT_ALERT_EPISODE_STATE_CHANGED,
        EVENT_ALERT_EPISODE_NOTE_POSTED,
        EVENT_ALERT_ADDED_TO_EPISODE,
    ] {
        tell_of(&pool, project_id, ana, event_type).await?;
    }
    let episode = insert_row(
        &pool,
        "IncidentEpisode",
        project_id,
        "title",
        "Checkout errors",
    )
    .await?;
    sqlx::query(
        r#"UPDATE "IncidentEpisode" SET "episodeNumber" = 2, "isOwnerNotifiedOfEpisodeCreation" = FALSE
           WHERE "_id" = $1"#,
    )
    .bind(episode)
    .execute(&pool)
    .await?;
    add_owner(
        &pool,
        "IncidentEpisodeOwnerUser",
        "incidentEpisodeId",
        "userId",
        project_id,
        episode,
        ana,
    )
    .await?;
    let mail = Arc::new(RecordingMail::default());
    let deps = deps_with_mail(&pool, Arc::clone(&mail));

    run_job(&deps, "IncidentEpisodeOwner:SendCreatedResourceEmail").await?;
    let sent = mail.take_sent();
    email_titled(
        &sent,
        "ana@acme.test",
        "[New Incident Episode #2] - Checkout errors",
    )?;
    let (texts, calls) = texts_and_calls(&pool, project_id).await?;
    assert!(texts.contains(&node_sms(
        "New incident episode created: #2 (Checkout errors)."
    )));
    assert!(calls.iter().any(|data| data.contains(&node_call(
        "New incident episode created: #2 (Checkout errors)."
    ))));
    let feed = owner_feed(&pool, "IncidentEpisodeFeed", "incidentEpisodeId", episode).await?;
    assert_eq!(
        feed,
        vec![(
            "Owners were notified that this incident episode was created.".to_string(),
            Some("- Ana Lee\n".to_string()),
            "#ffbf53".to_string(),
        )]
    );

    // Two incidents added, one of them private: one notification of both, the private one's
    // title kept out of it.
    let mut members = Vec::new();
    for (number, title, private) in [(8, "Cart fails", false), (9, "Secret project", true)] {
        let incident = insert_row(&pool, "Incident", project_id, "title", title).await?;
        sqlx::query(
            r#"UPDATE "Incident" SET "incidentNumber" = $2, "isPrivate" = $3,
                   "isOwnerNotifiedOfResourceCreation" = TRUE WHERE "_id" = $1"#,
        )
        .bind(incident)
        .bind(number)
        .bind(private)
        .execute(&pool)
        .await?;
        let member = insert_row(&pool, "IncidentEpisodeMember", project_id, "name", "").await?;
        sqlx::query(
            r#"UPDATE "IncidentEpisodeMember" SET "incidentEpisodeId" = $2, "incidentId" = $3,
                   "isOwnerNotifiedOfIncidentAdded" = FALSE WHERE "_id" = $1"#,
        )
        .bind(member)
        .bind(episode)
        .bind(incident)
        .execute(&pool)
        .await?;
        members.push(member);
    }
    // The episodes `insert_row` made for the members are not told of.
    sqlx::query(
        r#"UPDATE "IncidentEpisodeMember" SET "isOwnerNotifiedOfIncidentAdded" = TRUE
           WHERE "projectId" = $1 AND "incidentEpisodeId" <> $2"#,
    )
    .bind(project_id)
    .bind(episode)
    .execute(&pool)
    .await?;
    run_job(&deps, "IncidentEpisodeOwner:SendIncidentAddedEmail").await?;
    let sent = mail.take_sent();
    let email = email_titled(
        &sent,
        "ana@acme.test",
        "[Episode #2] 2 new incidents added - Checkout errors",
    )?;
    assert!(email.html.contains("Cart fails"));
    assert!(
        !email.html.contains("Secret project"),
        "a private incident's title never goes into the email"
    );
    let (texts, _) = texts_and_calls(&pool, project_id).await?;
    assert!(texts.contains(&node_sms(
        "2 new incidents were added to incident episode #2 (Checkout errors)."
    )));
    let feed = owner_feed(&pool, "IncidentEpisodeFeed", "incidentEpisodeId", episode).await?;
    assert_eq!(
        feed[1],
        (
            "Owners were notified that 2 incidents were added to this episode.".to_string(),
            Some("- Ana Lee, told of 2 incidents\n".to_string()),
            "#ffbf53".to_string(),
        )
    );
    let untold: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentEpisodeMember"
           WHERE "_id" = ANY($1) AND NOT "isOwnerNotifiedOfIncidentAdded""#,
    )
    .bind(&members)
    .fetch_one(&pool)
    .await?;
    assert_eq!(untold, 0, "the batch is taken");

    // A public note.
    note(
        &pool,
        "IncidentEpisodePublicNote",
        project_id,
        "incidentEpisodeId",
        episode,
        "Fix rolling out",
    )
    .await?;
    run_job(&deps, "IncidentEpisodeOwner:SendsNotePostedEmail").await?;
    let sent = mail.take_sent();
    email_titled(
        &sent,
        "ana@acme.test",
        "[Update Incident Episode #2] - Checkout errors",
    )?;
    let feed = owner_feed(&pool, "IncidentEpisodeFeed", "incidentEpisodeId", episode).await?;
    assert_eq!(feed[2].0, "Owners were notified of the new public note.");

    // An alert episode's state change, note and new alert.
    let alert_episode =
        insert_row(&pool, "AlertEpisode", project_id, "title", "Disk pressure").await?;
    sqlx::query(
        r#"UPDATE "AlertEpisode" SET "episodeNumber" = 5, "isOwnerNotifiedOfEpisodeCreation" = TRUE
           WHERE "_id" = $1"#,
    )
    .bind(alert_episode)
    .execute(&pool)
    .await?;
    add_owner(
        &pool,
        "AlertEpisodeOwnerUser",
        "alertEpisodeId",
        "userId",
        project_id,
        alert_episode,
        ana,
    )
    .await?;
    let acknowledged = state(&pool, "AlertState", project_id, "Acknowledged", "#f59e0b").await?;
    state_change(
        &pool,
        "AlertEpisodeStateTimeline",
        project_id,
        "alertEpisodeId",
        alert_episode,
        "alertStateId",
        acknowledged,
        now - ChronoDuration::minutes(1),
        false,
    )
    .await?;
    run_job(&deps, "AlertEpisodeOwner:SendStateChangeEmail").await?;
    let sent = mail.take_sent();
    email_titled(
        &sent,
        "ana@acme.test",
        "[Acknowledged Alert Episode #5] - Disk pressure",
    )?;
    let (texts, _) = texts_and_calls(&pool, project_id).await?;
    assert!(texts.contains(&node_sms(
        "Alert Episode #5 (Disk pressure) - state changed to Acknowledged."
    )));
    note(
        &pool,
        "AlertEpisodeInternalNote",
        project_id,
        "alertEpisodeId",
        alert_episode,
        "Cleaning up",
    )
    .await?;
    run_job(&deps, "AlertEpisodeOwner:SendsNotePostedEmail").await?;
    let sent = mail.take_sent();
    email_titled(
        &sent,
        "ana@acme.test",
        "[Update Alert Episode #5] - Disk pressure",
    )?;
    let alert = insert_row(&pool, "Alert", project_id, "title", "Disk 90%").await?;
    sqlx::query(
        r#"UPDATE "Alert" SET "alertNumber" = 12, "isOwnerNotifiedOfAlertCreation" = TRUE
           WHERE "_id" = $1"#,
    )
    .bind(alert)
    .execute(&pool)
    .await?;
    let member = insert_row(&pool, "AlertEpisodeMember", project_id, "name", "").await?;
    sqlx::query(
        r#"UPDATE "AlertEpisodeMember" SET "alertEpisodeId" = $2, "alertId" = $3,
               "isOwnerNotifiedOfAlertAdded" = FALSE WHERE "_id" = $1"#,
    )
    .bind(member)
    .bind(alert_episode)
    .bind(alert)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "AlertEpisodeMember" SET "isOwnerNotifiedOfAlertAdded" = TRUE
           WHERE "projectId" = $1 AND "alertEpisodeId" <> $2"#,
    )
    .bind(project_id)
    .bind(alert_episode)
    .execute(&pool)
    .await?;
    run_job(&deps, "AlertEpisodeOwner:SendAlertAddedEmail").await?;
    let sent = mail.take_sent();
    let email = email_titled(
        &sent,
        "ana@acme.test",
        "[Episode #5] 1 new alert added - Disk pressure",
    )?;
    assert!(email.html.contains("Disk 90%"));
    let feed = owner_feed(&pool, "AlertEpisodeFeed", "alertEpisodeId", alert_episode).await?;
    let said: Vec<&str> = feed.iter().map(|(info, _, _)| info.as_str()).collect();
    assert_eq!(
        said,
        [
            "Owners were notified that this alert episode is now **Acknowledged**.",
            "Owners were notified of the new private note.",
            "Owners were notified that 1 alert was added to this episode.",
        ]
    );
    assert_eq!(feed[2].1.as_deref(), Some("- Ana Lee, told of 1 alert\n"));
    Ok(())
}

#[tokio::test]
async fn a_maintenance_events_owners_are_told_in_nodes_words_and_its_feed_names_them() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    configure_smtp(&pool).await?;
    let now = Utc::now();
    let (project_id, ana) = project_with_member(
        &pool,
        "Ana Lee",
        "ana@acme.test",
        EVENT_SCHEDULED_MAINTENANCE_CREATED,
    )
    .await?;
    reach_by_phone(&pool, project_id, ana, EVENT_SCHEDULED_MAINTENANCE_CREATED).await?;
    for event_type in [
        EVENT_SCHEDULED_MAINTENANCE_STATE_CHANGED,
        EVENT_SCHEDULED_MAINTENANCE_NOTE_POSTED,
    ] {
        tell_of(&pool, project_id, ana, event_type).await?;
    }
    let scheduled = state(
        &pool,
        "ScheduledMaintenanceState",
        project_id,
        "Scheduled",
        "#6b7280",
    )
    .await?;
    let ongoing = state(
        &pool,
        "ScheduledMaintenanceState",
        project_id,
        "ongoing",
        "#f59e0b",
    )
    .await?;
    let event = insert_row(
        &pool,
        "ScheduledMaintenance",
        project_id,
        "title",
        "DB upgrade",
    )
    .await?;
    sqlx::query(
        r#"UPDATE "ScheduledMaintenance" SET "scheduledMaintenanceNumber" = 3,
               "currentScheduledMaintenanceStateId" = $2, "isOwnerNotifiedOfResourceCreation" = FALSE
           WHERE "_id" = $1"#,
    )
    .bind(event)
    .bind(scheduled)
    .execute(&pool)
    .await?;
    add_owner(
        &pool,
        "ScheduledMaintenanceOwnerUser",
        "scheduledMaintenanceId",
        "userId",
        project_id,
        event,
        ana,
    )
    .await?;
    let mail = Arc::new(RecordingMail::default());
    let deps = deps_with_mail(&pool, Arc::clone(&mail));

    run_job(&deps, "ScheduledMaintenanceOwner:SendCreatedResourceEmail").await?;
    let sent = mail.take_sent();
    email_titled(
        &sent,
        "ana@acme.test",
        "[Created Scheduled Maintenance #3] - DB upgrade",
    )?;
    let (texts, calls) = texts_and_calls(&pool, project_id).await?;
    assert!(texts.contains(&node_sms(
        "New maintenance event created - #3 (DB upgrade)."
    )));
    assert!(calls.iter().any(|data| data.contains(&node_call(
        "New maintenance event created #3 (DB upgrade). To view this event, go to OneUptime Dashboard."
    ))));

    state_change(
        &pool,
        "ScheduledMaintenanceStateTimeline",
        project_id,
        "scheduledMaintenanceId",
        event,
        "scheduledMaintenanceStateId",
        scheduled,
        now - ChronoDuration::minutes(60),
        true,
    )
    .await?;
    state_change(
        &pool,
        "ScheduledMaintenanceStateTimeline",
        project_id,
        "scheduledMaintenanceId",
        event,
        "scheduledMaintenanceStateId",
        ongoing,
        now - ChronoDuration::minutes(1),
        false,
    )
    .await?;
    run_job(&deps, "ScheduledMaintenanceOwner:SendStateChangeEmail").await?;
    let sent = mail.take_sent();
    email_titled(
        &sent,
        "ana@acme.test",
        "[Ongoing Scheduled Maintenance #3] - DB upgrade",
    )?;
    let (texts, calls) = texts_and_calls(&pool, project_id).await?;
    assert!(texts.contains(&node_sms(
        "Maintenance event - #3 (DB upgrade), state changed from Scheduled to ongoing."
    )));
    assert!(calls.iter().any(|data| data.contains(&node_call(
        "Maintenance event #3 (DB upgrade) state changed from Scheduled to ongoing. To view this event, go to OneUptime Dashboard."
    ))));

    note(
        &pool,
        "ScheduledMaintenancePublicNote",
        project_id,
        "scheduledMaintenanceId",
        event,
        "Upgrade **started**",
    )
    .await?;
    run_job(&deps, "ScheduledMaintenanceOwner:SendsNotePostedEmail").await?;
    let sent = mail.take_sent();
    let email = email_titled(
        &sent,
        "ana@acme.test",
        "[Update Scheduled Maintenance #3] - DB upgrade",
    )?;
    assert!(email.html.contains("<strong>started</strong>"));
    let (texts, _) = texts_and_calls(&pool, project_id).await?;
    assert!(texts.contains(&node_sms(
        "New note posted on maintenance event - #3 (DB upgrade)."
    )));

    let feed = owner_feed(
        &pool,
        "ScheduledMaintenanceFeed",
        "scheduledMaintenanceId",
        event,
    )
    .await?;
    assert_eq!(
        feed,
        vec![
            (
                "Owners were notified that this maintenance event was created.".to_string(),
                Some("- Ana Lee\n".to_string()),
                "#ffbf53".to_string(),
            ),
            (
                "Owners were notified that this maintenance event is now **ongoing**.".to_string(),
                Some(format!(
                    "- [Ana Lee](https://app.example.com/dashboard/{project_id}/users/{ana})\n"
                )),
                "#3b82f6".to_string(),
            ),
            (
                "Owners were notified of the new public note.".to_string(),
                Some("- Ana Lee\n".to_string()),
                "#3b82f6".to_string(),
            ),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn monitors_and_status_pages_are_told_in_nodes_words_and_write_no_feed_item() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    configure_smtp(&pool).await?;
    let now = Utc::now();
    let (project_id, ana) =
        project_with_member(&pool, "Ana Lee", "ana@acme.test", EVENT_MONITOR_CREATED).await?;
    reach_by_phone(&pool, project_id, ana, EVENT_MONITOR_CREATED).await?;
    for event_type in [
        EVENT_MONITOR_STATUS_CHANGED,
        EVENT_STATUS_PAGE_CREATED,
        EVENT_STATUS_PAGE_ANNOUNCEMENT_CREATED,
    ] {
        tell_of(&pool, project_id, ana, event_type).await?;
    }
    let operational = state(&pool, "MonitorStatus", project_id, "Operational", "#22c55e").await?;
    let offline = state(&pool, "MonitorStatus", project_id, "Offline", "#ef4444").await?;
    let monitor = insert_named(&pool, "Monitor", project_id, "Checkout API").await?;
    sqlx::query(
        r#"UPDATE "Monitor" SET "isOwnerNotifiedOfResourceCreation" = FALSE WHERE "_id" = $1"#,
    )
    .bind(monitor)
    .execute(&pool)
    .await?;
    add_owner(
        &pool,
        "MonitorOwnerUser",
        "monitorId",
        "userId",
        project_id,
        monitor,
        ana,
    )
    .await?;
    let mail = Arc::new(RecordingMail::default());
    let deps = deps_with_mail(&pool, Arc::clone(&mail));

    run_job(&deps, "MonitorOwner:SendCreatedResourceEmail").await?;
    let sent = mail.take_sent();
    email_titled(&sent, "ana@acme.test", "[Created Monitor] Checkout API")?;
    let (texts, calls) = texts_and_calls(&pool, project_id).await?;
    assert!(texts.contains(&node_sms("New monitor created - Checkout API.")));
    assert!(calls
        .iter()
        .any(|data| data.contains(&node_call("New monitor was created Checkout API."))));

    state_change(
        &pool,
        "MonitorStatusTimeline",
        project_id,
        "monitorId",
        monitor,
        "monitorStatusId",
        operational,
        now - ChronoDuration::minutes(20),
        true,
    )
    .await?;
    state_change(
        &pool,
        "MonitorStatusTimeline",
        project_id,
        "monitorId",
        monitor,
        "monitorStatusId",
        offline,
        now - ChronoDuration::minutes(1),
        false,
    )
    .await?;
    run_job(&deps, "MonitorOwner:SendStatusChangeEmail").await?;
    let sent = mail.take_sent();
    let email = email_titled(&sent, "ana@acme.test", "[Offline Monitor] Checkout API")?;
    assert!(email
        .html
        .contains("Operational → Offline · Was Operational for 19"));
    let (texts, calls) = texts_and_calls(&pool, project_id).await?;
    assert!(texts.contains(&node_sms(
        "Checkout API status changed from Operational to Offline."
    )));
    assert!(calls.iter().any(|data| data.contains(
        "This is a message from OneUptime. Checkout API status changed from Operational to Offline.  To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
    )));
    assert!(
        owner_feed(&pool, "MonitorFeed", "monitorId", monitor)
            .await?
            .is_empty(),
        "Node's monitor jobs wrote no feed item"
    );
    let feed_statuses: Vec<Option<String>> = sqlx::query_scalar(
        r#"SELECT "feedStatus" FROM "OwnerNotificationDelivery" WHERE "resourceId" = $1"#,
    )
    .bind(monitor)
    .fetch_all(&pool)
    .await?;
    assert!(feed_statuses
        .iter()
        .all(|status| status.as_deref() == Some("NotWritten")));

    let page = insert_named(&pool, "StatusPage", project_id, "Acme Status").await?;
    add_owner(
        &pool,
        "StatusPageOwnerUser",
        "statusPageId",
        "userId",
        project_id,
        page,
        ana,
    )
    .await?;
    run_job(&deps, "StatusPageOwner:SendCreatedResourceEmail").await?;
    let sent = mail.take_sent();
    email_titled(&sent, "ana@acme.test", "[Created Status Page] Acme Status")?;
    let (texts, calls) = texts_and_calls(&pool, project_id).await?;
    assert!(texts.contains(&node_sms("New status page created - Acme Status.")));
    assert!(calls.iter().any(|data| data.contains(
        "This is a message from OneUptime.  New status page created Acme Status.  To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
    )));

    let announcement = insert_row(
        &pool,
        "StatusPageAnnouncement",
        project_id,
        "title",
        "Planned upgrade",
    )
    .await?;
    sqlx::query(
        r#"UPDATE "StatusPageAnnouncement" SET "description" = 'Zero **downtime**',
               "isOwnerNotified" = FALSE WHERE "_id" = $1"#,
    )
    .bind(announcement)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AnnouncementStatusPage" ("announcementId", "statusPageId") VALUES ($1, $2)"#,
    )
    .bind(announcement)
    .bind(page)
    .execute(&pool)
    .await?;
    run_job(&deps, "StatusPageOwner:SendAnnouncementCreatedEmail").await?;
    let sent = mail.take_sent();
    let email = email_titled(&sent, "ana@acme.test", "[Announcement] Planned upgrade")?;
    let announcement_url = format!(
        "https://app.example.com/dashboard/{project_id}/status-pages/announcements/{announcement}"
    );
    assert!(email.html.contains("Acme Status"), "{}", email.html);
    assert!(
        email
            .html
            .contains("A new announcement has been posted on: Acme Status"),
        "{}",
        email.html
    );
    assert!(email.html.contains(&announcement_url), "{}", email.html);
    assert!(email.html.contains("View Announcement"), "{}", email.html);
    assert!(!email.html.contains("Shows From"), "{}", email.html);
    let (texts, calls) = texts_and_calls(&pool, project_id).await?;
    assert!(texts.contains(&node_sms(
        "New announcement posted on Status Page Acme Status - Planned upgrade."
    )));
    assert!(calls.iter().any(|data| data.contains(
        "This is a message from OneUptime.  New announcement posted on Status Page Acme Status, Planned upgrade.  To unsubscribe"
    )));

    // An announcement scheduled for later tells owners on every channel that it is scheduled and
    // from when it shows in their time zone, and links to the announcement (#20902).
    sqlx::query(r#"UPDATE "User" SET "timezone" = 'America/New_York', "clockFormat" = '12h' WHERE "_id" = $1"#)
        .bind(ana)
        .execute(&pool)
        .await?;
    let scheduled = insert_row(
        &pool,
        "StatusPageAnnouncement",
        project_id,
        "title",
        "Next week network upgrade",
    )
    .await?;
    let future_show = chrono::Utc::now() + chrono::Duration::days(7);
    sqlx::query(
        r#"UPDATE "StatusPageAnnouncement"
           SET "description" = 'Scheduled work',
               "showAnnouncementAt" = $2,
               "isOwnerNotified" = FALSE
           WHERE "_id" = $1"#,
    )
    .bind(scheduled)
    .bind(future_show)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AnnouncementStatusPage" ("announcementId", "statusPageId") VALUES ($1, $2)"#,
    )
    .bind(scheduled)
    .bind(page)
    .execute(&pool)
    .await?;
    run_job(&deps, "StatusPageOwner:SendAnnouncementCreatedEmail").await?;
    let sent = mail.take_sent();
    let email = email_titled(
        &sent,
        "ana@acme.test",
        "[Scheduled Announcement] Next week network upgrade",
    )?;
    let scheduled_url = format!(
        "https://app.example.com/dashboard/{project_id}/status-pages/announcements/{scheduled}"
    );
    assert!(
        email
            .html
            .contains("A new announcement has been scheduled for: Acme Status"),
        "{}",
        email.html
    );
    assert!(email.html.contains("Shows From"), "{}", email.html);
    assert!(
        email.html.contains("EST") || email.html.contains("EDT"),
        "{}",
        email.html
    );
    assert!(email.html.contains(&scheduled_url), "{}", email.html);
    assert!(email.html.contains("View Announcement"), "{}", email.html);
    let (texts, calls) = texts_and_calls(&pool, project_id).await?;
    assert!(
        texts.iter().any(|text| {
            text.contains("New announcement scheduled on Status Page Acme Status - Next week network upgrade. Shows from ")
                && (text.contains("EST") || text.contains("EDT"))
        }),
        "{texts:?}"
    );
    assert!(
        calls.iter().any(|data| {
            data.contains("New announcement scheduled on Status Page Acme Status, Next week network upgrade, starting ")
                && (data.contains("EST") || data.contains("EDT"))
        }),
        "{calls:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_stopped_runs_owners_are_told_and_one_feed_item_names_everyone_told() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    configure_smtp(&pool).await?;
    let now = Utc::now();
    let (project_id, ana) = project_with_member(
        &pool,
        "Ana Lee",
        "ana@acme.test",
        EVENT_INCIDENT_STATE_CHANGED,
    )
    .await?;
    let bo = another_member(&pool, project_id, "Bo Chen", "bo@acme.test").await?;
    tell_of(&pool, project_id, bo, EVENT_INCIDENT_STATE_CHANGED).await?;
    let incident = insert_row(&pool, "Incident", project_id, "title", "Payments down").await?;
    sqlx::query(
        r#"UPDATE "Incident" SET "incidentNumber" = 7, "isOwnerNotifiedOfResourceCreation" = TRUE
           WHERE "_id" = $1"#,
    )
    .bind(incident)
    .execute(&pool)
    .await?;
    for owner in [ana, bo] {
        add_owner(
            &pool,
            "IncidentOwnerUser",
            "incidentId",
            "userId",
            project_id,
            incident,
            owner,
        )
        .await?;
    }
    let acknowledged = state(
        &pool,
        "IncidentState",
        project_id,
        "Acknowledged",
        "#f59e0b",
    )
    .await?;
    // A run took the state change, told Ana and stopped before Bo; nothing moved since.
    let change = state_change(
        &pool,
        "IncidentStateTimeline",
        project_id,
        "incidentId",
        incident,
        "incidentStateId",
        acknowledged,
        now - ChronoDuration::minutes(10),
        true,
    )
    .await?;
    let stopped_at = now - ChronoDuration::minutes(10);
    for (order, owner, status) in [(0, ana, "Sent"), (1, bo, "Pending")] {
        let written_at = stopped_at + ChronoDuration::seconds(order);
        sqlx::query(
            r#"INSERT INTO "OwnerNotificationDelivery"
               ("_id", "version", "projectId", "kind", "resourceId", "eventId", "occurrence",
                "userId", "isProjectOwner", "status", "attempts", "attemptedAt", "feedStatus",
                "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'IncidentStateChanged', $3, $4, 1, $5, FALSE, $6, 1, $7,
                       'Pending', $8, $8)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(incident)
        .bind(change)
        .bind(owner)
        .bind(status)
        .bind(stopped_at)
        .bind(written_at)
        .execute(&pool)
        .await?;
    }
    // A maintenance event whose run told its owner and stopped before the feed item.
    let event = insert_row(
        &pool,
        "ScheduledMaintenance",
        project_id,
        "title",
        "DB upgrade",
    )
    .await?;
    sqlx::query(
        r#"UPDATE "ScheduledMaintenance" SET "isOwnerNotifiedOfResourceCreation" = TRUE WHERE "_id" = $1"#,
    )
    .bind(event)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OwnerNotificationDelivery"
           ("_id", "version", "projectId", "kind", "resourceId", "eventId", "occurrence",
            "userId", "isProjectOwner", "status", "attempts", "attemptedAt", "feedStatus",
            "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'ScheduledMaintenanceCreated', $3, $3, 1, $4, FALSE, 'Sent', 1, $5,
                   'Pending', $5, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(event)
    .bind(ana)
    .bind(stopped_at)
    .execute(&pool)
    .await?;
    let mail = Arc::new(RecordingMail::default());
    let deps = deps_with_mail(&pool, Arc::clone(&mail));

    run_job(&deps, "IncidentOwner:SendStateChangeEmail").await?;
    let sent: Vec<String> = mail.take_sent().into_iter().map(|m| m.to).collect();
    assert_eq!(sent, ["bo@acme.test"], "only the owner left untold is told");
    let feed = owner_feed(&pool, "IncidentFeed", "incidentId", incident).await?;
    assert_eq!(
        feed,
        vec![(
            "Owners were notified that this incident is now **Acknowledged**.".to_string(),
            Some(format!(
                "- [Ana Lee](https://app.example.com/dashboard/{project_id}/users/{ana})\n- [Bo Chen](https://app.example.com/dashboard/{project_id}/users/{bo})\n"
            )),
            "#3b82f6".to_string(),
        )],
        "one feed item names everyone told, those the stopped run told first"
    );
    let settled = deliveries(&pool, "IncidentStateChanged", change).await?;
    assert!(settled
        .iter()
        .all(|(_, status, feed)| status == "Sent" && feed.as_deref() == Some("Written")));

    run_job(&deps, "ScheduledMaintenanceOwner:SendCreatedResourceEmail").await?;
    assert!(mail.take_sent().is_empty(), "nobody is told twice");
    let feed = owner_feed(
        &pool,
        "ScheduledMaintenanceFeed",
        "scheduledMaintenanceId",
        event,
    )
    .await?;
    assert_eq!(
        feed,
        vec![(
            "Owners were notified that this maintenance event was created.".to_string(),
            Some("- Ana Lee\n".to_string()),
            "#ffbf53".to_string(),
        )],
        "the feed item the stopped run left unwritten is written once"
    );
    run_job(&deps, "IncidentOwner:SendStateChangeEmail").await?;
    assert_eq!(
        owner_feed(&pool, "IncidentFeed", "incidentId", incident)
            .await?
            .len(),
        1,
        "a later run writes no second item"
    );
    Ok(())
}
