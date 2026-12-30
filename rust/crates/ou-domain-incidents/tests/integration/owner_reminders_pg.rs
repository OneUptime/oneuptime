//! The unresolved reminders as the server runs them: `ou_domain_incidents`' executor over
//! `ou-workers`' catalog, on a database seeded the way the product writes it. Each test looks
//! at what the reminder did - the email the owner got, the delivery rows, the feed item, the
//! post to the record's channels, the reminder moved on, the workflows that watch it - and not
//! at what the job reported.

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, Uri};
use axum::response::IntoResponse;
use axum::{Json, Router};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::service::{RecordingWorkflowEmitter, WorkflowTriggerEvent};
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::workspace_messaging::{
    WorkspaceButton, WorkspaceEventType, WorkspaceMessageBlocks, WorkspaceMessaging, WorkspaceType,
    WorkspaceUpdateKind,
};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use ou_notifications::workspace_user_groups::TeamsAppCredentials;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::notices_on_their_way;
use ou_workers::user_notifications::{
    EVENT_ALERT_REMINDER, EVENT_INCIDENT_REMINDER, EVENT_SCHEDULED_MAINTENANCE_REMINDER,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

mod what_ends_them;
mod whom_cards_name;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const INCIDENT_JOB: &str = "IncidentOwner:SendUnresolvedReminderNotification";
const ALERT_JOB: &str = "AlertOwner:SendUnresolvedReminderNotification";
const MAINTENANCE_JOB: &str = "ScheduledMaintenanceOwner:SendUnresolvedReminderNotification";

/// The emails a reminder sent, as the mail server would have received them.
#[derive(Debug, Default)]
struct Mailbox {
    sent: Mutex<Vec<EmailMessage>>,
    /// Whether the mail server takes none now.
    is_away: AtomicBool,
}

impl Mailbox {
    fn take(&self) -> Vec<EmailMessage> {
        std::mem::take(&mut *self.sent.lock())
    }
}

#[derive(Debug)]
struct ToMailbox(Arc<Mailbox>);

#[async_trait]
impl MailTransport for ToMailbox {
    fn provider_name(&self) -> &'static str {
        "Mailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        if self.0.is_away.load(Ordering::SeqCst) {
            let why = "The mail server did not answer.";
            return Err(EmailError::Transport(why.to_string()));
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

/// The On Update workflows a reminder's move started: the record's own, not those the rows the
/// job writes beside it - its email's log, its feed card - start as any row made through the
/// service does.
fn record_updates(workflows: &RecordingWorkflowEmitter) -> Vec<WorkflowTriggerEvent> {
    workflows
        .events()
        .into_iter()
        .filter(|event| event.trigger == "on-update")
        .collect()
}

fn deps(
    pool: &PgPool,
    mailbox: &Arc<Mailbox>,
    channels: &Arc<RecordedChannels>,
    workflows: &Arc<RecordingWorkflowEmitter>,
) -> ExecutorDeps {
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            workflow_emitter: Some(workflows.clone()),
            ..PgServiceConfig::default()
        },
    ));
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
    let workspace: Arc<dyn WorkspaceMessaging> = channels.clone();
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
    .with_workspace_messaging(workspace)
}

/// Runs `job` as the server's registry resolves it, until all are told: how many records it
/// reminded of.
async fn run(deps: &ExecutorDeps, job: &str) -> TestResult<u64> {
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_workers::register_executors(&mut registry, deps);
    ou_domain_incidents::register_executors(&mut registry, deps);
    let spec = find_job_spec(job, false).ok_or("the job is in the catalog")?;
    assert!(registry.runs(spec), "{job} runs on the server");
    let ctx = WorkerJobContext::new(job, spec.queue, json!({}), JobDeadline::none());
    let ran = registry.resolve(spec).execute(spec, &ctx).await?;
    notices_on_their_way::finish().await;
    Ok(ran.records_processed)
}

/// A project whose member Ana Owner has her reminders of `event_type` sent by email.
async fn seed_project(pool: &PgPool, event_type: &str) -> TestResult<(Uuid, Uuid)> {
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

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Acme', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project_id)
    .bind(format!("acme-{}", project_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, 'ana@acme.test', 'Ana Owner', $2, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(user_id)
    .bind(format!("ana-{}", user_id.simple()))
    .execute(pool)
    .await?;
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
           VALUES ($1, $2, $3, 'ana@acme.test', TRUE, '000000', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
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

async fn insert_state(
    pool: &PgPool,
    table: &str,
    project_id: Uuid,
    name: &str,
    order: i32,
    flag: &str,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    // An alert's states have no slug.
    let (slug_column, slug_value) = if table == "AlertState" {
        ("", "")
    } else {
        (r#", "slug""#, ", $6")
    };
    let query = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ("_id", "projectId", "name", "color", "order", "{flag}", "createdAt", "updatedAt", "version"{slug_column})
           VALUES ($1, $2, $3, '#ef4444', $4, $5, NOW(), NOW(), 1{slug_value})"#
    )))
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(order)
    .bind(true);
    let query = if table == "AlertState" {
        query
    } else {
        query.bind(name.to_lowercase())
    };
    query.execute(pool).await?;
    Ok(id)
}

/// The reminder columns of `table`'s record `id`.
async fn reminder_columns(
    pool: &PgPool,
    table: &str,
    id: Uuid,
) -> TestResult<(Option<DateTime<Utc>>, Option<i32>)> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "nextReminderNotificationAt", "reminderNotificationSentCount" FROM "{table}" WHERE "_id" = $1"#
    )))
    .bind(id)
    .fetch_one(pool)
    .await?;
    Ok((
        row.try_get("nextReminderNotificationAt")?,
        row.try_get("reminderNotificationSentCount")?,
    ))
}

async fn make_due(pool: &PgPool, table: &str, id: Uuid) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "{table}" SET "nextReminderNotificationAt" = NOW() - INTERVAL '1 minute' WHERE "_id" = $1"#
    )))
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// The feed items of `feed` about `id`, oldest first: what each says, and what it says beside.
async fn feed(
    pool: &PgPool,
    feed: &str,
    column: &str,
    id: Uuid,
) -> TestResult<Vec<(String, Option<String>)>> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "feedInfoInMarkdown", "moreInformationInMarkdown" FROM "{feed}"
           WHERE "{column}" = $1
           ORDER BY "createdAt" ASC, "postedAt" ASC"#
    )))
    .bind(id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get("feedInfoInMarkdown")?,
                row.try_get("moreInformationInMarkdown")?,
            ))
        })
        .collect()
}

/// The delivery rows of a reminder of `id`: `(occurrence, status, feedStatus)`, in order.
async fn deliveries(pool: &PgPool, id: Uuid) -> TestResult<Vec<(i32, String, Option<String>)>> {
    let rows = sqlx::query(
        r#"SELECT "occurrence", "status", "feedStatus" FROM "OwnerNotificationDelivery"
           WHERE "resourceId" = $1 ORDER BY "occurrence" ASC"#,
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get("occurrence")?,
                row.try_get("status")?,
                row.try_get("feedStatus")?,
            ))
        })
        .collect()
}

#[tokio::test]
async fn an_incident_reminder_tells_its_owner_writes_its_card_and_posts_it_as_the_rule_asks(
) -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, ana) = seed_project(&pool, EVENT_INCIDENT_REMINDER).await?;
    let created = insert_state(
        &pool,
        "IncidentState",
        project_id,
        "Created",
        1,
        "isCreatedState",
    )
    .await?;
    insert_state(
        &pool,
        "IncidentState",
        project_id,
        "Acknowledged",
        2,
        "isAcknowledgedState",
    )
    .await?;
    let resolved = insert_state(
        &pool,
        "IncidentState",
        project_id,
        "Resolved",
        3,
        "isResolvedState",
    )
    .await?;
    let severity = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Sev 1', 'sev-1', '#dc2626', 1, NOW(), NOW(), 1)"#,
    )
    .bind(severity)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let incident = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident"
           ("_id", "projectId", "title", "slug", "incidentNumber", "currentIncidentStateId",
            "incidentSeverityId", "declaredAt", "nextReminderNotificationAt", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Payments down', 'payments-down', 7, $3, $4, NOW() - INTERVAL '2 hours',
                   NOW() - INTERVAL '1 minute', NOW() - INTERVAL '2 hours', NOW(), 1)"#,
    )
    .bind(incident)
    .bind(project_id)
    .bind(created)
    .bind(severity)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerUser" ("_id", "projectId", "incidentId", "userId", "isOwnerNotified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(incident)
    .bind(ana)
    .execute(&pool)
    .await?;
    let (status, monitor) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "isOperationalState", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Operational', 'operational', '#22c55e', 1, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(status)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Checkout API', 'checkout-api', 'Website', $3, NOW(), NOW(), 1)"#,
    )
    .bind(monitor)
    .bind(project_id)
    .bind(status)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(incident)
        .bind(monitor)
        .execute(&pool)
        .await?;
    // A service it affects too: the card names every kind of resource, not the monitors alone.
    let payments = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Payments API', 'payments-api', NOW(), NOW(), 1)"#,
    )
    .bind(payments)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentService" ("incidentId", "serviceId") VALUES ($1, $2)"#)
        .bind(incident)
        .bind(payments)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentPublicNote" ("_id", "projectId", "incidentId", "note", "postedAt", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'Rolled back the deploy.', NOW() - INTERVAL '30 minutes', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(incident)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentVideoCall" ("_id", "projectId", "incidentId", "provider", "joinUrl", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'Zoom', 'https://zoom.us/j/123', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(incident)
    .execute(&pool)
    .await?;
    let rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentReminderRule"
           ("_id", "projectId", "name", "order", "isEnabled", "reminderIntervalInMinutes",
            "stopRemindersOnState", "reminderTarget", "reminderMessage", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Every half hour', 1, TRUE, 30, 'Resolved', 'OwnersAndWorkspaceChannels',
                   'Post an update in the channel.', NOW(), NOW(), 1)"#,
    )
    .bind(rule)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let mailbox = Arc::new(Mailbox::default());
    let channels = Arc::new(RecordedChannels::default());
    let workflows = Arc::new(RecordingWorkflowEmitter::default());
    let deps = deps(&pool, &mailbox, &channels, &workflows);
    let link = format!("https://app.example.com/dashboard/{project_id}/incidents/{incident}");

    // 1. Its owner is told, by the reminder email, and the reminder moves on.
    let before = Utc::now();
    assert_eq!(run(&deps, INCIDENT_JOB).await?, 1);
    let emails = mailbox.take();
    assert_eq!(emails.len(), 1, "{emails:?}");
    assert_eq!(emails[0].to, "ana@acme.test");
    assert_eq!(
        emails[0].subject,
        "[Reminder] Incident #7 is still Created - Payments down"
    );
    assert!(
        emails[0]
            .html
            .contains("is still open and needs your attention"),
        "the reminder template is sent"
    );
    let (next_at, sent) = reminder_columns(&pool, "Incident", incident).await?;
    assert_eq!(sent, Some(1));
    let next_at = next_at.ok_or("the next reminder is set")?;
    assert!(next_at >= before + ChronoDuration::minutes(30));
    assert!(next_at <= Utc::now() + ChronoDuration::minutes(30));
    assert_eq!(
        deliveries(&pool, incident).await?,
        [(1, "Sent".to_string(), Some("Written".to_string()))]
    );
    // The move starts the incident's On Update workflows that watch the reminder, and only
    // those.
    let started = record_updates(&workflows);
    assert_eq!(started.len(), 1, "{started:?}");
    assert_eq!(
        (
            started[0].table_name.as_str(),
            started[0].trigger.as_str(),
            started[0].record_id.clone(),
            started[0].tenant_id.clone(),
            started[0].heard_only_where_watched,
        ),
        (
            "Incident",
            "on-update",
            incident.to_string(),
            Some(project_id.to_string()),
            true
        )
    );
    let mut watched: Vec<&str> = started[0].data.keys().map(String::as_str).collect();
    watched.sort_unstable();
    assert_eq!(
        watched,
        [
            "nextReminderNotificationAt",
            "reminderNotificationSentCount"
        ]
    );
    assert_eq!(started[0].data["reminderNotificationSentCount"], json!(1));

    // 2. Its card says whom it told, in Node's words, and is posted to its channels.
    let items = feed(&pool, "IncidentFeed", "incidentId", incident).await?;
    assert_eq!(items.len(), 1, "{items:?}");
    let (card, notified) = &items[0];
    let opening = format!(
        "🔔 **Reminder sent to owners of [Incident #7]({link})**: **Payments down**\n\nThis incident is still **Created** (**Sev 1**) and has been open for **2\u{a0}hours"
    );
    assert!(card.starts_with(&opening), "{card}");
    assert!(
        card.ends_with(
            "**.\n\n🌎 **Affected Resources**: Checkout API, Payments API\n\n📝 **Latest Update** (Public note, 30 minutes ago):\nRolled back the deploy.\n\n📞 **Incident Bridge** (Zoom meeting): **[Join the call](https://zoom.us/j/123)**\n\nPost an update in the channel."
        ),
        "{card}"
    );
    assert_eq!(
        notified.as_deref(),
        Some(
            format!(
                "**Notified:** [Ana Owner](https://app.example.com/dashboard/{project_id}/users/{ana})\n"
            )
            .as_str()
        )
    );
    let posted = channels.posted();
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0].record.event_type, WorkspaceEventType::Incident);
    assert_eq!(posted[0].record.id, incident.to_string());
    assert_eq!(posted[0].record.project_id, project_id.to_string());
    assert_eq!(
        posted[0].update_kinds,
        Some(vec![WorkspaceUpdateKind::Reminders])
    );
    assert_eq!(&posted[0].markdown, card);
    // With Join call, Add Note and View Incident under it, in Slack and in Microsoft Teams.
    let both = vec![WorkspaceType::Slack, WorkspaceType::MicrosoftTeams];
    assert_eq!(
        posted[0].blocks,
        [WorkspaceMessageBlocks::Buttons(vec![
            WorkspaceButton {
                title: "📞 Join call".to_string(),
                url: Some("https://zoom.us/j/123".to_string()),
                action_id: "JoinVideoCall".to_string(),
                value: String::new(),
                is_primary: true,
                workspaces: both.clone(),
            },
            WorkspaceButton {
                title: "📄 Add Note".to_string(),
                url: None,
                action_id: "AddIncidentNote".to_string(),
                value: incident.to_string(),
                is_primary: false,
                workspaces: both.clone(),
            },
            WorkspaceButton {
                title: "🔗 View Incident".to_string(),
                url: Some(link.clone()),
                action_id: "ViewIncident".to_string(),
                value: incident.to_string(),
                is_primary: false,
                workspaces: both,
            },
        ])]
    );

    // 3. Not due again yet: nothing more is sent.
    assert_eq!(run(&deps, INCIDENT_JOB).await?, 0);
    assert!(mailbox.take().is_empty());
    assert_eq!(
        feed(&pool, "IncidentFeed", "incidentId", incident)
            .await?
            .len(),
        1
    );

    // 4. A rule for the owners only tells them and posts nothing.
    sqlx::query(
        r#"UPDATE "IncidentReminderRule" SET "reminderTarget" = 'OwnersOnly' WHERE "_id" = $1"#,
    )
    .bind(rule)
    .execute(&pool)
    .await?;
    make_due(&pool, "Incident", incident).await?;
    assert_eq!(run(&deps, INCIDENT_JOB).await?, 1);
    assert_eq!(mailbox.take().len(), 1);
    assert_eq!(
        channels.posted().len(),
        1,
        "an owners-only reminder is not posted"
    );
    assert_eq!(
        feed(&pool, "IncidentFeed", "incidentId", incident)
            .await?
            .len(),
        2
    );
    assert_eq!(
        reminder_columns(&pool, "Incident", incident).await?.1,
        Some(2)
    );

    // 5. A rule for the channels only tells no owner, and posts a status check-in.
    sqlx::query(
        r#"UPDATE "IncidentReminderRule" SET "reminderTarget" = 'WorkspaceChannelsOnly' WHERE "_id" = $1"#,
    )
    .bind(rule)
    .execute(&pool)
    .await?;
    make_due(&pool, "Incident", incident).await?;
    assert_eq!(run(&deps, INCIDENT_JOB).await?, 1);
    assert!(mailbox.take().is_empty(), "no owner is told");
    let items = feed(&pool, "IncidentFeed", "incidentId", incident).await?;
    assert_eq!(items.len(), 3);
    assert!(
        items[2].0.starts_with(&format!(
            "🔔 **Incident status check-in for [Incident #7]({link})**: **Payments down**"
        )),
        "{}",
        items[2].0
    );
    assert_eq!(items[2].1, None);
    let posted = channels.posted();
    assert_eq!(posted.len(), 2);
    assert_eq!(posted[1].markdown, items[2].0);
    assert_eq!(
        reminder_columns(&pool, "Incident", incident).await?.1,
        Some(3)
    );
    assert_eq!(
        deliveries(&pool, incident).await?.len(),
        2,
        "no owner was to be told"
    );

    // 6. A run that stopped after moving a reminder on left its owner untold: the next run
    // tells her, once.
    sqlx::query(
        r#"UPDATE "IncidentReminderRule" SET "reminderTarget" = 'OwnersAndWorkspaceChannels' WHERE "_id" = $1"#,
    )
    .bind(rule)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OwnerNotificationDelivery"
           ("_id", "version", "projectId", "kind", "resourceId", "eventId", "occurrence", "userId",
            "isProjectOwner", "status", "attempts", "attemptedAt", "feedStatus", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'IncidentReminder', $3, $3, 4, $4, FALSE, 'Pending', 0,
                   NOW() - INTERVAL '5 minutes', 'Pending', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(incident)
    .bind(ana)
    .execute(&pool)
    .await?;
    assert_eq!(run(&deps, INCIDENT_JOB).await?, 1);
    let emails = mailbox.take();
    assert_eq!(emails.len(), 1);
    assert_eq!(
        deliveries(&pool, incident).await?.last(),
        Some(&(4, "Sent".to_string(), Some("Written".to_string())))
    );
    assert_eq!(
        feed(&pool, "IncidentFeed", "incidentId", incident)
            .await?
            .len(),
        4
    );
    assert_eq!(run(&deps, INCIDENT_JOB).await?, 0, "told once");
    assert!(mailbox.take().is_empty());

    // 7. Resolved: its reminders stop, and what a stopped run left for it is given up.
    sqlx::query(r#"UPDATE "Incident" SET "currentIncidentStateId" = $2 WHERE "_id" = $1"#)
        .bind(incident)
        .bind(resolved)
        .execute(&pool)
        .await?;
    make_due(&pool, "Incident", incident).await?;
    sqlx::query(
        r#"INSERT INTO "OwnerNotificationDelivery"
           ("_id", "version", "projectId", "kind", "resourceId", "eventId", "occurrence", "userId",
            "isProjectOwner", "status", "attempts", "attemptedAt", "feedStatus", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'IncidentReminder', $3, $3, 5, $4, FALSE, 'Pending', 0,
                   NOW() - INTERVAL '5 minutes', 'Pending', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(incident)
    .bind(ana)
    .execute(&pool)
    .await?;
    assert_eq!(run(&deps, INCIDENT_JOB).await?, 0);
    assert!(mailbox.take().is_empty());
    assert_eq!(reminder_columns(&pool, "Incident", incident).await?.0, None);
    // Stopping them starts the workflows that watch the next reminder, with none.
    let started = record_updates(&workflows);
    let stopped = started
        .last()
        .ok_or("the stop started the watching workflows")?;
    assert_eq!(
        Value::Object(stopped.data.clone()),
        json!({ "nextReminderNotificationAt": null })
    );
    assert!(stopped.heard_only_where_watched);
    assert_eq!(
        deliveries(&pool, incident).await?.last(),
        Some(&(5, "Failed".to_string(), Some("NotWritten".to_string())))
    );
    assert_eq!(
        feed(&pool, "IncidentFeed", "incidentId", incident)
            .await?
            .len(),
        4
    );
    Ok(())
}

#[tokio::test]
async fn alert_and_maintenance_reminders_tell_their_owners_and_post_their_cards() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, ana) = seed_project(&pool, EVENT_ALERT_REMINDER).await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting" ("_id", "projectId", "userId", "eventType", "alertByEmail", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(ana)
    .bind(EVENT_SCHEDULED_MAINTENANCE_REMINDER)
    .execute(&pool)
    .await?;
    let mailbox = Arc::new(Mailbox::default());
    let channels = Arc::new(RecordedChannels::default());
    let workflows = Arc::new(RecordingWorkflowEmitter::default());
    let deps = deps(&pool, &mailbox, &channels, &workflows);

    // An alert, owned by Ana.
    let created = insert_state(
        &pool,
        "AlertState",
        project_id,
        "Created",
        1,
        "isCreatedState",
    )
    .await?;
    insert_state(
        &pool,
        "AlertState",
        project_id,
        "Resolved",
        2,
        "isResolvedState",
    )
    .await?;
    let severity = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Critical', 'critical', '#dc2626', 1, NOW(), NOW(), 1)"#,
    )
    .bind(severity)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let alert = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert"
           ("_id", "projectId", "title", "alertNumber", "currentAlertStateId", "alertSeverityId",
            "nextReminderNotificationAt", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Disk full', 3, $3, $4, NOW() - INTERVAL '1 minute',
                   NOW() - INTERVAL '3 hours', NOW(), 1)"#,
    )
    .bind(alert)
    .bind(project_id)
    .bind(created)
    .bind(severity)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertOwnerUser" ("_id", "projectId", "alertId", "userId", "isOwnerNotified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(alert)
    .bind(ana)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertReminderRule" ("_id", "projectId", "name", "order", "isEnabled", "reminderIntervalInMinutes", "stopRemindersOnState", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Hourly', 1, TRUE, 60, 'Resolved', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    assert_eq!(run(&deps, ALERT_JOB).await?, 1);
    let emails = mailbox.take();
    assert_eq!(emails.len(), 1, "{emails:?}");
    assert_eq!(
        emails[0].subject,
        "[Reminder] Alert #3 is still Created - Disk full"
    );
    let items = feed(&pool, "AlertFeed", "alertId", alert).await?;
    assert_eq!(items.len(), 1, "{items:?}");
    let link = format!("https://app.example.com/dashboard/{project_id}/alerts/{alert}");
    assert!(
        items[0].0.starts_with(&format!(
            "🔔 **Reminder sent to owners of [Alert #3]({link})**: This alert is still **Created** and has been open for **3\u{a0}hours"
        )),
        "{}",
        items[0].0
    );
    let posted = channels.posted();
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0].record.event_type, WorkspaceEventType::Alert);
    assert_eq!(
        posted[0].update_kinds,
        Some(vec![WorkspaceUpdateKind::Reminders])
    );
    assert_eq!(reminder_columns(&pool, "Alert", alert).await?.1, Some(1));
    let started = record_updates(&workflows);
    assert_eq!(
        started
            .iter()
            .map(|event| (event.table_name.as_str(), event.record_id.clone()))
            .collect::<Vec<_>>(),
        [("Alert", alert.to_string())]
    );
    assert!(started[0].heard_only_where_watched);

    // A maintenance event, owned by Ana, whose rule waits for it to start.
    let scheduled = insert_state(
        &pool,
        "ScheduledMaintenanceState",
        project_id,
        "Scheduled",
        1,
        "isScheduledState",
    )
    .await?;
    let ongoing = insert_state(
        &pool,
        "ScheduledMaintenanceState",
        project_id,
        "Ongoing",
        2,
        "isOngoingState",
    )
    .await?;
    insert_state(
        &pool,
        "ScheduledMaintenanceState",
        project_id,
        "Ended",
        3,
        "isEndedState",
    )
    .await?;
    let event = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance"
           ("_id", "projectId", "title", "slug", "scheduledMaintenanceNumber", "currentScheduledMaintenanceStateId",
            "startsAt", "endsAt", "nextReminderNotificationAt", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Database upgrade', 'database-upgrade', 2, $3, NOW() + INTERVAL '2 hours',
                   NOW() + INTERVAL '4 hours', NOW() - INTERVAL '1 minute', NOW() - INTERVAL '1 day', NOW(), 1)"#,
    )
    .bind(event)
    .bind(project_id)
    .bind(scheduled)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceOwnerUser" ("_id", "projectId", "scheduledMaintenanceId", "userId", "isOwnerNotified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(event)
    .bind(ana)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceReminderRule" ("_id", "projectId", "name", "order", "isEnabled", "reminderIntervalInMinutes", "stopRemindersOnState", "remindWhileScheduled", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'While it runs', 1, TRUE, 15, 'Ended', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Not started yet: put off until it starts, nobody told.
    assert_eq!(run(&deps, MAINTENANCE_JOB).await?, 0);
    assert!(mailbox.take().is_empty());
    let (next_at, sent) = reminder_columns(&pool, "ScheduledMaintenance", event).await?;
    assert_eq!(sent, None);
    let next_at = next_at.ok_or("put off, not stopped")?;
    assert!(next_at > Utc::now() + ChronoDuration::minutes(2 * 60 + 10));
    // Put off, its next reminder moved: the workflows watching it start, sent nothing new.
    let started = record_updates(&workflows);
    let put_off = started
        .last()
        .ok_or("the move started the watching workflows")?;
    assert_eq!(
        (put_off.table_name.as_str(), put_off.record_id.clone()),
        ("ScheduledMaintenance", event.to_string())
    );
    assert_eq!(
        put_off.data.keys().map(String::as_str).collect::<Vec<_>>(),
        ["nextReminderNotificationAt"]
    );

    // Started: Ana is told.
    sqlx::query(
        r#"UPDATE "ScheduledMaintenance"
           SET "startsAt" = NOW() - INTERVAL '20 minutes', "currentScheduledMaintenanceStateId" = $2,
               "nextReminderNotificationAt" = NOW() - INTERVAL '1 minute'
           WHERE "_id" = $1"#,
    )
    .bind(event)
    .bind(ongoing)
    .execute(&pool)
    .await?;
    assert_eq!(run(&deps, MAINTENANCE_JOB).await?, 1);
    let emails = mailbox.take();
    assert_eq!(emails.len(), 1, "{emails:?}");
    assert_eq!(
        emails[0].subject,
        "[Reminder] Scheduled Maintenance #2 is still Ongoing - Database upgrade"
    );
    let items = feed(
        &pool,
        "ScheduledMaintenanceFeed",
        "scheduledMaintenanceId",
        event,
    )
    .await?;
    assert_eq!(items.len(), 1, "{items:?}");
    let link = format!(
        "https://app.example.com/dashboard/{project_id}/scheduled-maintenance-events/{event}"
    );
    assert!(
        items[0].0.starts_with(&format!(
            "🔔 **Reminder sent to owners of [Scheduled Maintenance #2]({link})**: This scheduled maintenance is still **Ongoing** and has been open for **20\u{a0}minutes"
        )),
        "{}",
        items[0].0
    );
    let posted = channels.posted();
    assert_eq!(posted.len(), 2);
    assert_eq!(
        posted[1].record.event_type,
        WorkspaceEventType::ScheduledMaintenance
    );
    Ok(())
}

/// Two alerts are due, and the owners of one cannot be read: that reminder stays due and comes
/// with the next run, once, and the other alert's is not held up (#17768).
#[tokio::test]
async fn a_reminder_whose_owners_cannot_be_read_comes_with_the_next_run() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project, ana) = seed_project(&pool, EVENT_ALERT_REMINDER).await?;
    let mailbox = Arc::new(Mailbox::default());
    let channels = Arc::new(RecordedChannels::default());
    let workflows = Arc::new(RecordingWorkflowEmitter::default());
    let deps = deps(&pool, &mailbox, &channels, &workflows);
    let subjects = || -> Vec<String> {
        let emails = mailbox.take().into_iter();
        emails.map(|email| email.subject).collect()
    };

    let table = "AlertState";
    let created = insert_state(&pool, table, project, "Created", 1, "isCreatedState").await?;
    insert_state(&pool, table, project, "Resolved", 2, "isResolvedState").await?;
    let (disk, memory) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"WITH severity AS (
               INSERT INTO "AlertSeverity" ("projectId", "name", "slug", "color", "order", "version")
               VALUES ($1, 'Critical', 'critical', '#dc2626', 1, 1) RETURNING "_id"
           ),
           rule AS (
               INSERT INTO "AlertReminderRule" ("projectId", "name", "order", "isEnabled",
                   "reminderIntervalInMinutes", "stopRemindersOnState", "version")
               VALUES ($1, 'Hourly', 1, TRUE, 60, 'Resolved', 1)
           )
           INSERT INTO "Alert" ("_id", "projectId", "title", "alertNumber", "currentAlertStateId",
               "alertSeverityId", "nextReminderNotificationAt", "version")
           SELECT a.id, $1, a.title, a.number, $2, s."_id", NOW() - INTERVAL '1 minute', 1
           FROM severity s, (VALUES ($3::uuid, 'Disk full', 3), ($4::uuid, 'Out of memory', 4))
               AS a (id, title, number)"#,
    )
    .bind(project)
    .bind(created)
    .bind(disk)
    .bind(memory)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertOwnerUser" ("projectId", "alertId", "userId", "isOwnerNotified", "version")
           SELECT $1, alert, $2, TRUE, 1 FROM UNNEST($3::uuid[]) alert"#,
    )
    .bind(project)
    .bind(ana)
    .bind(vec![disk, memory])
    .execute(&pool)
    .await?;

    for statement in [
        r#"ALTER TABLE "AlertOwnerUser" RENAME TO "AlertOwnerUserKept""#.to_string(),
        format!(
            r#"CREATE FUNCTION is_readable(alert uuid) RETURNS boolean LANGUAGE plpgsql AS $$
               BEGIN
                   IF alert = '{disk}' THEN
                       RAISE EXCEPTION 'the test fails this read';
                   END IF;
                   RETURN TRUE;
               END $$"#
        ),
        r#"CREATE VIEW "AlertOwnerUser" AS
           SELECT * FROM "AlertOwnerUserKept" WHERE is_readable("alertId")"#
            .to_string(),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&pool)
            .await?;
    }
    assert_eq!(run(&deps, ALERT_JOB).await?, 1);
    let of_memory = "[Reminder] Alert #4 is still Created - Out of memory";
    assert_eq!(subjects(), [of_memory]);
    let (due, sent) = reminder_columns(&pool, "Alert", disk).await?;
    assert!(
        due.is_some_and(|due| due < Utc::now()) && sent.is_none(),
        "{due:?}: {sent:?}"
    );

    for statement in [
        r#"DROP VIEW "AlertOwnerUser""#,
        r#"ALTER TABLE "AlertOwnerUserKept" RENAME TO "AlertOwnerUser""#,
    ] {
        sqlx::query(statement).execute(&pool).await?;
    }
    assert_eq!(run(&deps, ALERT_JOB).await?, 1);
    let of_disk = "[Reminder] Alert #3 is still Created - Disk full";
    assert_eq!(subjects(), [of_disk]);
    assert_eq!(reminder_columns(&pool, "Alert", disk).await?.1, Some(1));
    assert_eq!(run(&deps, ALERT_JOB).await?, 0);
    assert!(subjects().is_empty());
    Ok(())
}

/// An incident reminder posted through the real Teams workspace engine renders an Adaptive Card
/// whose `Add Note` `Action.Submit` carries `AddIncidentNote` for that incident (the payload the
/// Microsoft Teams bot route opens the note card on).
#[tokio::test]
async fn an_incident_reminder_posts_a_teams_adaptive_card_with_add_note_button() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project_id, _ana) = seed_project(&pool, EVENT_INCIDENT_REMINDER).await?;
    let created = insert_state(
        &pool,
        "IncidentState",
        project_id,
        "Created",
        1,
        "isCreatedState",
    )
    .await?;
    let _resolved = insert_state(
        &pool,
        "IncidentState",
        project_id,
        "Resolved",
        2,
        "isResolvedState",
    )
    .await?;
    let severity = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Sev 1', 'sev-1', '#dc2626', 1, NOW(), NOW(), 1)"#,
    )
    .bind(severity)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let incident = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident"
           ("_id", "projectId", "title", "slug", "incidentNumber", "incidentNumberWithPrefix",
            "currentIncidentStateId", "incidentSeverityId", "declaredAt",
            "nextReminderNotificationAt", "reminderNotificationSentCount", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Checkout outage', 'checkout-outage', 11, '#11', $3, $4,
                   NOW() - INTERVAL '1 hour', NOW() - INTERVAL '1 minute', 0,
                   NOW() - INTERVAL '1 hour', NOW(), 1)"#,
    )
    .bind(incident)
    .bind(project_id)
    .bind(created)
    .bind(severity)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentReminderRule"
           ("_id", "projectId", "name", "order", "isEnabled", "reminderIntervalInMinutes",
            "stopRemindersOnState", "reminderTarget", "reminderMessage", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Channels check-in', 1, TRUE, 30, 'Resolved', 'WorkspaceChannelsOnly',
                   'Share current status.', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    let posted_cards: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let app =
        Router::new()
            .fallback(
                |State(cards): State<Arc<Mutex<Vec<Value>>>>,
                 method: Method,
                 uri: Uri,
                 body: Bytes| async move {
                    let path = uri.path();
                    if method == Method::POST && path.ends_with("/oauth2/v2.0/token") {
                        return Json(json!({ "access_token": "bot-token", "expires_in": 3599 }))
                            .into_response();
                    }
                    if method == Method::POST && path.starts_with("/v3/conversations/") {
                        if let Ok(parsed) = serde_json::from_slice::<Value>(&body) {
                            cards.lock().push(parsed);
                        }
                        return Json(json!({ "id": "activity-1" })).into_response();
                    }
                    Json(json!({})).into_response()
                },
            )
            .with_state(Arc::clone(&posted_cards));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let tenant = "11111111-2222-4333-8444-555555555555";
    let team_id = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
           ("_id", "projectId", "workspaceType", "authToken", "workspaceProjectId", "miscData",
            "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'MicrosoftTeams', 'graph-token', $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(tenant)
    .bind(json!({
        "botId": "app-id",
        "teamId": team_id,
        "installedTeams": {
            team_id: {
                "graphTeamId": team_id,
                "teamsThreadId": "19:team@thread.tacv2",
                "name": "Ops",
                "serviceUrl": base,
            }
        }
    }))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationRule"
           ("_id", "projectId", "name", "eventType", "workspaceType", "notificationRule",
            "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Teams reminders', 'Incident', 'MicrosoftTeams', $3, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!({
        "shouldPostToExistingChannel": true,
        "existingChannelNames": "ops",
        "updateKinds": ["Reminders"]
    }))
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "Incident" SET "postUpdatesToWorkspaceChannels" = $2 WHERE "_id" = $1"#)
        .bind(incident)
        .bind(json!([{
            "id": "19:ops@thread.tacv2",
            "name": "ops",
            "workspaceType": "MicrosoftTeams",
            "teamId": team_id
        }]))
        .execute(&pool)
        .await?;

    let mailbox = Arc::new(Mailbox::default());
    let channels = Arc::new(RecordedChannels::default());
    let workflows = Arc::new(RecordingWorkflowEmitter::default());
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            workflow_emitter: Some(workflows.clone()),
            ..PgServiceConfig::default()
        },
    ));
    let mut teams = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    teams.sign_in_origin_override = Some(base.clone());
    teams.graph_origin_override = Some(base.clone());
    let engine = Arc::new(
        LiveWorkspaceMessaging::new(
            pool.clone(),
            Arc::clone(&service),
            "https://app.example.com",
        )
        .with_teams_client(teams)
        .with_teams_app(TeamsAppCredentials::from_settings(|name| {
            Some(
                match name {
                    "MICROSOFT_TEAMS_APP_CLIENT_ID" => "app-id",
                    "MICROSOFT_TEAMS_APP_CLIENT_SECRET" => "app-secret",
                    _ => tenant,
                }
                .to_string(),
            )
        }))
        .with_ssrf_policy(SsrfPolicy {
            allow_private_networks: true,
            allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
            ..SsrfPolicy::default()
        })
        .with_topic_settle_time(Duration::ZERO),
    );
    let deps = deps(&pool, &mailbox, &channels, &workflows)
        .with_workspace_messaging(engine as Arc<dyn WorkspaceMessaging>);

    assert_eq!(run(&deps, INCIDENT_JOB).await?, 1);

    let activities = posted_cards.lock().clone();
    assert_eq!(activities.len(), 1, "{activities:?}");
    let card = &activities[0]["attachments"][0]["content"];
    let actions = card["actions"]
        .as_array()
        .ok_or("Teams reminder card has actions")?;
    assert!(
        actions.iter().any(|action| {
            action["type"] == "Action.Submit"
                && action["title"] == "📄 Add Note"
                && action["data"]
                    == json!({
                        "action": "AddIncidentNote",
                        "actionValue": incident.to_string()
                    })
        }),
        "Teams reminder Adaptive Card must attach AddIncidentNote Action.Submit: {card}"
    );
    Ok(())
}

/// #21655: when a scheduled maintenance event with a `remindWhileScheduled = false` rule is
/// manually started before its planned `startsAt`, moving it to Ongoing pulls
/// `nextReminderNotificationAt` forward from `startsAt + interval` to `now + interval`, and the
/// reminder job sends reminders once due without deferring back to `startsAt + interval`.
#[tokio::test]
async fn maintenance_started_early_by_hand_reminds_owners_before_planned_starts_at() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, ana) = seed_project(&pool, EVENT_SCHEDULED_MAINTENANCE_REMINDER).await?;

    let scheduled = insert_state(
        &pool,
        "ScheduledMaintenanceState",
        project_id,
        "Scheduled",
        1,
        "isScheduledState",
    )
    .await?;
    let ongoing = insert_state(
        &pool,
        "ScheduledMaintenanceState",
        project_id,
        "Ongoing",
        2,
        "isOngoingState",
    )
    .await?;
    let verifying = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState"
           ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Verifying', 'verifying', '#3b82f6', 3, NOW(), NOW(), 1)"#,
    )
    .bind(verifying)
    .bind(project_id)
    .execute(&pool)
    .await?;
    insert_state(
        &pool,
        "ScheduledMaintenanceState",
        project_id,
        "Ended",
        4,
        "isEndedState",
    )
    .await?;

    let event = Uuid::new_v4();
    let planned_start = Utc::now() + ChronoDuration::minutes(90);
    let planned_end = planned_start + ChronoDuration::hours(2);
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance"
           ("_id", "projectId", "title", "slug", "scheduledMaintenanceNumber",
            "currentScheduledMaintenanceStateId", "startsAt", "endsAt",
            "nextReminderNotificationAt", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Early start upgrade', 'early-start-upgrade', 11, $3, $4, $5,
                   $4 + INTERVAL '5 minutes', NOW(), NOW(), 1)"#,
    )
    .bind(event)
    .bind(project_id)
    .bind(scheduled)
    .bind(planned_start)
    .bind(planned_end)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceOwnerUser"
           ("_id", "projectId", "scheduledMaintenanceId", "userId", "isOwnerNotified",
            "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(event)
    .bind(ana)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceReminderRule"
           ("_id", "projectId", "name", "order", "isEnabled", "reminderIntervalInMinutes",
            "stopRemindersOnState", "remindWhileScheduled", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'While in progress', 1, TRUE, 5, 'Ended', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Register full incidents hooks so moving the event to Ongoing triggers
    // `ScheduledMaintenanceStateTimelineHooks` -> `stop_or_restart_reminders`.
    let mut hooks = ou_db_pg::PgHookRegistry::new();
    ou_domain_incidents::hooks::register_model_hooks(
        &mut hooks,
        &ou_domain_incidents::hooks::IncidentsHookDeps::default().with_postgres(pool.clone()),
    )?;
    let hooked_service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let sm_table = ou_db_pg::find_table("ScheduledMaintenance").ok_or("ScheduledMaintenance")?;
    let mut tenant_root = ou_db_pg::InteractionProps::root();
    tenant_root.tenant_id = Some(project_id.to_string());
    let before_start = Utc::now();
    hooked_service
        .update_one_by_id(
            sm_table,
            event,
            serde_json::Map::from_iter([(
                "currentScheduledMaintenanceStateId".to_string(),
                json!(ongoing.to_string()),
            )]),
            None,
            &tenant_root,
        )
        .await?;

    // Transitioning to Ongoing must pull `nextReminderNotificationAt` from `startsAt + 5m`
    // (~95m ahead) forward to `now + 5m`.
    let (pulled_at, _) = reminder_columns(&pool, "ScheduledMaintenance", event).await?;
    let pulled_at = pulled_at.ok_or("expected nextReminderNotificationAt after Ongoing")?;
    assert!(
        pulled_at >= before_start + ChronoDuration::minutes(4)
            && pulled_at <= Utc::now() + ChronoDuration::minutes(6),
        "expected nextReminderNotificationAt ~5m from now (not ~95m at startsAt+5m), got {pulled_at}"
    );

    // Moving Ongoing -> custom post-ongoing state Verifying must NOT push back an already-sooner
    // reminder.
    let sooner = Utc::now() + ChronoDuration::minutes(2);
    sqlx::query(
        r#"UPDATE "ScheduledMaintenance" SET "nextReminderNotificationAt" = $2 WHERE "_id" = $1"#,
    )
    .bind(event)
    .bind(sooner)
    .execute(&pool)
    .await?;
    hooked_service
        .update_one_by_id(
            sm_table,
            event,
            serde_json::Map::from_iter([(
                "currentScheduledMaintenanceStateId".to_string(),
                json!(verifying.to_string()),
            )]),
            None,
            &tenant_root,
        )
        .await?;
    let (after_verifying, _) = reminder_columns(&pool, "ScheduledMaintenance", event).await?;
    assert_eq!(
        after_verifying.map(|t| t.timestamp_micros()),
        Some(sooner.timestamp_micros())
    );

    // When `nextReminderNotificationAt` comes due while `startsAt` is still ~90 minutes in the
    // future, the reminder job MUST send the reminder instead of deferring to `startsAt + 5m`.
    sqlx::query(
        r#"UPDATE "ScheduledMaintenance"
           SET "nextReminderNotificationAt" = NOW() - INTERVAL '1 minute'
           WHERE "_id" = $1"#,
    )
    .bind(event)
    .execute(&pool)
    .await?;
    let mailbox = Arc::new(Mailbox::default());
    let channels = Arc::new(RecordedChannels::default());
    let workflows = Arc::new(RecordingWorkflowEmitter::default());
    let deps = deps(&pool, &mailbox, &channels, &workflows);
    assert_eq!(run(&deps, MAINTENANCE_JOB).await?, 1);
    let emails = mailbox.take();
    assert_eq!(emails.len(), 1, "{emails:?}");
    let (next_after_send, sent_count) =
        reminder_columns(&pool, "ScheduledMaintenance", event).await?;
    assert_eq!(sent_count, Some(1));
    assert!(
        next_after_send.is_some_and(|t| t <= Utc::now() + ChronoDuration::minutes(6)),
        "next reminder after send must be ~5m from now, not startsAt+5m: {next_after_send:?}"
    );
    Ok(())
}
