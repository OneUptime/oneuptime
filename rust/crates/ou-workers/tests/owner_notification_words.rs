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
    EVENT_ALERT_CREATED_OWNER, EVENT_INCIDENT_CREATED_OWNER, EVENT_INCIDENT_OWNER_ADDED,
    EVENT_MONITOR_OWNER_ADDED, EVENT_PROBE_OWNER_ADDED, EVENT_SCHEDULED_MAINTENANCE_OWNER_ADDED,
    EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED, EVENT_STATUS_PAGE_OWNER_ADDED,
};
use ou_workers::{register_executors, WorkerRuntime};
use parking_lot::Mutex;
use serde_json::json;
use sqlx::PgPool;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A mail transport that keeps every email it is handed.
#[derive(Debug, Default)]
struct RecordingMail {
    sent: Mutex<Vec<EmailMessage>>,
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
    Ok(registry
        .resolve(spec)
        .execute(spec, &ctx)
        .await?
        .records_processed)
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

    let alert_id = insert_row(&pool, "Alert", project_id, "title", "Pod restarting").await?;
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
