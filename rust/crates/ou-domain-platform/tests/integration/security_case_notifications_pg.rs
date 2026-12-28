//! Security case notifications on a test PostgreSQL, as the server runs them (#14511): a case
//! written through its hooks queues its notices on the worker queue, the server's registry runs
//! `SecurityCases:SendNotification` and `SecurityCases:CheckResponseTargets` with the platform's
//! executor, and each test looks at what was done - the emails people got, the settings they were
//! given, the lines on the case's timeline, the posts to its channels, the jobs queued and the
//! columns claimed - never at what a job reported.
//!
//! The project: Ana (Security Admin) opens and changes the cases; Ben (on SOC) hears of Critical
//! cases only; Eve (on SOC) chose nothing - High and above; Fay (on SOC) switched every channel
//! of new cases off; Cy is a project member with no role that reads cases.

use crate::common::stored_jobs::StoredJobs;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_base_api::pg_auth::props_of_person_in_project;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, PlaybookApproval, WorkspaceChannelNameSource, WorkspaceChannelsCreated,
    WorkspaceEventType, WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessagesOfMany,
    WorkspaceMessaging, WorkspacePostedMessage, WorkspaceRecord, WorkspaceRecordChannel,
    WorkspaceUpdateKind,
};
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy,
};
use ou_domain_platform::security_case_notifications::{
    EVENT_SECURITY_CASE_ASSIGNED, EVENT_SECURITY_CASE_OPENED, SECURITY_CASE_NOTIFICATION_JOB,
};
use ou_domain_platform::security_case_targets::check_due_cases;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_jobs::PgJobQueue;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry, JobExecutionResult};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::notices_on_their_way;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

mod kept;
mod who_hears;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "security-case-notifications-test-secret";
const CHECK_JOB: &str = "SecurityCases:CheckResponseTargets";

// ---------------------------------------------------------------------------------------
// Mail that is kept, and channel posts that are kept
// ---------------------------------------------------------------------------------------

#[derive(Debug, Default)]
struct Mailbox(Mutex<Vec<EmailMessage>>);

impl Mailbox {
    fn take(&self) -> Vec<EmailMessage> {
        std::mem::take(&mut *self.0.lock())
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
        self.0 .0.lock().push(message.clone());
        Ok(None)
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

/// The messages posted to the cases' channels.
#[derive(Debug, Default)]
struct Channels(Mutex<Vec<WorkspaceMessage>>);

impl Channels {
    fn take(&self) -> Vec<WorkspaceMessage> {
        std::mem::take(&mut *self.0.lock())
    }
}

#[async_trait]
impl WorkspaceMessaging for Channels {
    async fn open_record_channels(
        &self,
        _record: &WorkspaceRecord,
        _name: &WorkspaceChannelNameSource,
        _is_private: bool,
    ) -> WorkspaceChannelsCreated {
        WorkspaceChannelsCreated::default()
    }

    async fn open_channels_for_rules_that_now_match(
        &self,
        _record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        Vec::new()
    }

    async fn note_members_not_added(
        &self,
        _record: &WorkspaceRecord,
        _members: &[ChannelMembersNotAdded],
    ) {
    }

    async fn post_message(&self, message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        self.0.lock().push(message.clone());
        Vec::new()
    }

    async fn post_messages_together(&self, _messages: &WorkspaceMessagesOfMany) {}

    async fn invite_users(
        &self,
        _record: &WorkspaceRecord,
        _user_ids: &[String],
        _reason: WorkspaceInviteReason,
    ) {
    }

    async fn invite_teams(&self, _record: &WorkspaceRecord, _team_ids: &[String]) {}

    async fn archive_record_channels(&self, _record: &WorkspaceRecord, _markdown: &str) {}

    async fn refresh_channel_topic(&self, _record: &WorkspaceRecord) {}

    async fn refresh_announcement_card(&self, _record: &WorkspaceRecord) {}

    async fn post_playbook_approval(&self, _approval: &PlaybookApproval) -> usize {
        0
    }

    async fn refresh_playbook_approvals(&self, _project_id: &str, _run_id: &str) {}
}

// ---------------------------------------------------------------------------------------
// The project
// ---------------------------------------------------------------------------------------

struct World {
    pool: PgPool,
    service: Arc<PgService>,
    mailbox: Arc<Mailbox>,
    channels: Arc<Channels>,
    deps: ExecutorDeps,
    worker: StoredJobs,
    project: Uuid,
    critical: Uuid,
    high: Uuid,
    medium: Uuid,
    soc: Uuid,
    ana: Uuid,
    ben: Uuid,
    eve: Uuid,
    fay: Uuid,
    cy: Uuid,
}

fn email_of(name: &str) -> String {
    format!("{}@acme.example.com", name.to_lowercase())
}

async fn team(pool: &PgPool, project: Uuid, name: &str, permission: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .bind(format!("team-{}", id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "scope", "isBlockPermission", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, 'All', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(id)
    .bind(permission)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A member of `team`, with the verified address their notifications go to.
async fn person(pool: &PgPool, project: Uuid, team: Uuid, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "isEmailVerified", "timezone", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, 'Europe/Berlin', NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(name)
    .bind(email_of(name.split(' ').next().unwrap_or(name)))
    .bind(format!("usr-{}", id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team)
    .bind(id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "projectId", "userId", "email", "isVerified", "verificationCode", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, 'verified', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(id)
    .bind(email_of(name.split(' ').next().unwrap_or(name)))
    .execute(pool)
    .await?;
    Ok(id)
}

#[allow(clippy::too_many_arguments)]
async fn priority(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    color: &str,
    flag: &str,
    order: i16,
    acknowledge_within: Option<i32>,
    contain_within: Option<i32>,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let sql = format!(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "{flag}", "order",
               "acknowledgeWithinInMinutes", "containWithinInMinutes", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, TRUE, $6, $7, $8, NOW(), NOW())"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(name.to_lowercase())
        .bind(color)
        .bind(order)
        .bind(acknowledge_within)
        .bind(contain_within)
        .execute(pool)
        .await?;
    Ok(id)
}

async fn status(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    flag: &str,
    order: i16,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let sql = format!(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "{flag}", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, '#3b82f6', TRUE, $5, NOW(), NOW())"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(name.to_lowercase())
        .bind(order)
        .execute(pool)
        .await?;
    Ok(id)
}

async fn setting(
    pool: &PgPool,
    project: Uuid,
    user: Uuid,
    event_type: &str,
    email_on: bool,
    minimum: Option<Uuid>,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting" ("_id", "projectId", "userId", "eventType", "alertByEmail",
               "minimumSecurityCasePriorityId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, $6, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(user)
    .bind(event_type)
    .bind(email_on)
    .bind(minimum)
    .execute(pool)
    .await?;
    Ok(())
}

/// The server's own mail settings, as an install that sends email has them.
async fn mail_server(pool: &PgPool) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version",
               "emailServerType", "smtpHost", "smtpPort", "smtpFromEmail", "smtpFromName")
           VALUES ($1, NOW(), NOW(), 1, 'Custom SMTP', 'smtp.example.com', 587,
                   'security@example.com', 'OneUptime')
           ON CONFLICT ("_id") DO UPDATE SET
               "emailServerType" = EXCLUDED."emailServerType", "smtpHost" = EXCLUDED."smtpHost",
               "smtpPort" = EXCLUDED."smtpPort", "smtpFromEmail" = EXCLUDED."smtpFromEmail",
               "smtpFromName" = EXCLUDED."smtpFromName""#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    Ok(())
}

/// A server on `pool`: the service that runs the cases' hooks, and what its jobs run with. What it
/// sends is kept in `mailbox` and `channels`.
fn server(
    pool: &PgPool,
    mailbox: &Arc<Mailbox>,
    channels: &Arc<Channels>,
) -> TestResult<(Arc<PgService>, ExecutorDeps)> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            hooks,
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
        "https://oneuptime.example.com/admin".to_string(),
    ));
    let workspace: Arc<dyn WorkspaceMessaging> = channels.clone();
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_env(EnvSource::from_pairs([
        ("HOST", "oneuptime.example.com"),
        ("HTTP_PROTOCOL", "https"),
    ]))
    .with_mail_service(mail)
    .with_workspace_messaging(workspace);
    Ok((service, deps))
}

async fn world(pool: &PgPool) -> TestResult<World> {
    mail_server(pool).await?;
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "securityCaseNumberPrefix", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Acme', $2, 'SEC-', NOW(), NOW())"#,
    )
    .bind(project)
    .bind(format!("acme-{}", project.simple()))
    .execute(pool)
    .await?;
    let critical = priority(
        pool,
        project,
        "Critical",
        "#ef4444",
        "isCriticalPriority",
        1,
        Some(15),
        Some(240),
    )
    .await?;
    let high = priority(
        pool,
        project,
        "High",
        "#f97316",
        "isHighPriority",
        2,
        Some(60),
        Some(1440),
    )
    .await?;
    let medium = priority(
        pool,
        project,
        "Medium",
        "#eab308",
        "isMediumPriority",
        3,
        Some(720),
        None,
    )
    .await?;
    priority(
        pool,
        project,
        "Low",
        "#3b82f6",
        "isLowPriority",
        4,
        None,
        None,
    )
    .await?;
    status(pool, project, "New", "isNewStatus", 1).await?;
    status(pool, project, "Investigating", "isAcknowledgedStatus", 2).await?;
    status(pool, project, "Contained", "isContainedStatus", 3).await?;
    status(pool, project, "Closed", "isClosedStatus", 4).await?;

    let security = team(pool, project, "Security", "SecurityAdmin").await?;
    let soc = team(pool, project, "SOC", "SecurityMember").await?;
    let everyone = team(pool, project, "Everyone", "ProjectMember").await?;
    let ana = person(pool, project, security, "Ana Lee").await?;
    let ben = person(pool, project, soc, "Ben Ito").await?;
    let eve = person(pool, project, soc, "Eve Park").await?;
    let fay = person(pool, project, soc, "Fay Diaz").await?;
    let cy = person(pool, project, everyone, "Cy Moss").await?;
    // Ben hears of Critical cases only; Fay switched every channel of new cases off.
    setting(
        pool,
        project,
        ben,
        EVENT_SECURITY_CASE_OPENED,
        true,
        Some(critical),
    )
    .await?;
    setting(pool, project, fay, EVENT_SECURITY_CASE_OPENED, false, None).await?;

    let mailbox = Arc::new(Mailbox::default());
    let channels = Arc::new(Channels::default());
    let (service, deps) = server(pool, &mailbox, &channels)?;
    Ok(World {
        pool: pool.clone(),
        service,
        mailbox,
        channels,
        worker: StoredJobs::new(&deps).await?,
        deps,
        project,
        critical,
        high,
        medium,
        soc,
        ana,
        ben,
        eve,
        fay,
        cy,
    })
}

impl World {
    /// What `user` may do in the project, as the server reads it for them.
    async fn props(&self, user: Uuid) -> TestResult<InteractionProps> {
        Ok(
            props_of_person_in_project(&self.pool, &user.to_string(), &self.project.to_string())
                .await?,
        )
    }

    /// Opens a case as `by` (OneUptime when none), through the case's hooks.
    async fn open(&self, by: Option<Uuid>, data: Value) -> TestResult<Uuid> {
        let mut record: PgRow = Map::new();
        record.insert("projectId".into(), json!(self.project.to_string()));
        if let Value::Object(fields) = data {
            record.extend(fields);
        }
        let props = match by {
            Some(user) => self.props(user).await?,
            None => InteractionProps::root(),
        };
        let created = self
            .service
            .create(
                find_table("SecurityCase").ok_or("SecurityCase")?,
                record,
                &props,
                Vec::new(),
            )
            .await?;
        let id = created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or("the case has an id")?;
        Ok(id)
    }

    /// Changes a case as `by`, through the case's hooks.
    async fn change(&self, by: Uuid, case: Uuid, data: Value) -> TestResult {
        let Value::Object(fields) = data else {
            return Err("an object".into());
        };
        self.service
            .update_one_by_id(
                find_table("SecurityCase").ok_or("SecurityCase")?,
                case,
                fields,
                None,
                &self.props(by).await?,
            )
            .await?;
        Ok(())
    }

    /// The notices queued since the last look: each one's data and how long it waits, in
    /// seconds; the queue is emptied.
    async fn queued_notices(&self) -> TestResult<Vec<(Value, f64)>> {
        let rows: Vec<(Value, f64)> = sqlx::query_as(
            r#"SELECT "payload", EXTRACT(EPOCH FROM ("available_at" - "created_at"))::float8 FROM "ou_jobs" ORDER BY "id""#,
        )
        .fetch_all(&self.pool)
        .await?;
        sqlx::query(r#"DELETE FROM "ou_jobs""#)
            .execute(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .filter(|(payload, _)| payload["jobName"] == SECURITY_CASE_NOTIFICATION_JOB)
            .map(|(payload, wait)| (payload["data"].clone(), wait))
            .collect())
    }

    /// Runs `job` with `data`, handed over as the queue does, as the server's registry resolves
    /// it, until what it tells people is sent.
    async fn run(&self, job: &str, data: Value) -> Result<JobExecutionResult, HandlerError> {
        let mut registry = DomainExecutorRegistry::ported_only();
        ou_workers::register_executors(&mut registry, &self.deps);
        ou_domain_platform::register_executors(&mut registry, &self.deps);
        let spec = find_job_spec(job, false)
            .ok_or_else(|| HandlerError::Failed(format!("{job} is in the catalog")))?;
        assert!(registry.runs(spec), "{job} runs on the server");
        let entry = json!({ "jobName": job, "data": data });
        let ctx = WorkerJobContext::new(job, spec.queue, entry, JobDeadline::none());
        let ended = registry.resolve(spec).execute(spec, &ctx).await;
        notices_on_their_way::finish().await;
        ended
    }

    /// Has the worker send the notices queued since the last look; the queue is emptied.
    async fn send_queued(&self) -> TestResult<usize> {
        let ends = self.worker.run(SECURITY_CASE_NOTIFICATION_JOB).await?;
        assert!(ends.iter().all(Result::is_ok), "{ends:?}");
        notices_on_their_way::finish().await;
        self.queued_notices().await?;
        Ok(ends.len())
    }

    /// The case's timeline: each entry's kind, Markdown, more information and color.
    async fn feed(&self, case: Uuid) -> TestResult<Vec<(String, String, Option<String>, String)>> {
        Ok(sqlx::query_as(
            r#"SELECT "securityCaseFeedEventType", "feedInfoInMarkdown", "moreInformationInMarkdown", "displayColor"
               FROM "SecurityCaseFeed" WHERE "securityCaseId" = $1 ORDER BY "createdAt", "_id""#,
        )
        .bind(case)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The timeline's entries of `kind`.
    async fn feed_of(
        &self,
        case: Uuid,
        kind: &str,
    ) -> TestResult<Vec<(String, Option<String>, String)>> {
        Ok(self
            .feed(case)
            .await?
            .into_iter()
            .filter(|(event, ..)| event == kind)
            .map(|(_, info, more, color)| (info, more, color))
            .collect())
    }

    async fn at(&self, case: Uuid, column: &str) -> TestResult<Option<DateTime<Utc>>> {
        let sql = format!(r#"SELECT "{column}" FROM "SecurityCase" WHERE "_id" = $1"#);
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(case)
            .fetch_one(&self.pool)
            .await?)
    }
}

/// Who `mail` went to, sorted.
fn recipients(mail: &[EmailMessage]) -> Vec<String> {
    let mut to: Vec<String> = mail.iter().map(|m| m.to.clone()).collect();
    to.sort();
    to
}

fn to(names: &[&str]) -> Vec<String> {
    let mut to: Vec<String> = names.iter().map(|name| email_of(name)).collect();
    to.sort();
    to
}

// ---------------------------------------------------------------------------------------
// A case at somebody's priority
// ---------------------------------------------------------------------------------------

/// What the case's hook keeps between its stages is its own: a change whose own misc data carries
/// the hook's key changes what its data names, and nothing else.
#[tokio::test]
async fn a_case_s_stamps_come_from_its_hook_never_the_request() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    let case = w
        .open(
            Some(w.ana),
            json!({"title": "Brute force", "securityCasePriorityId": w.high.to_string()}),
        )
        .await?;
    let description: Option<String> =
        sqlx::query_scalar(r#"SELECT "description" FROM "SecurityCase" WHERE "_id" = $1"#)
            .bind(case)
            .fetch_one(&pool)
            .await?;

    // Ana renames it, with the case hook's key in the write's misc data.
    let mut renamed = UpdateBy::by_id(
        case,
        json!({"title": "Brute force from one address"})
            .as_object()
            .cloned()
            .unwrap_or_default(),
        w.props(w.ana).await?,
    );
    renamed.misc_data_props = json!({
        "__ou_security_case_stamps": {"closedAt": "2001-01-01T00:00:00.000Z", "description": "Planted"}
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    assert_eq!(
        w.service
            .update_by(find_table("SecurityCase").ok_or("SecurityCase")?, renamed)
            .await?,
        1
    );
    let (title, description_after): (String, Option<String>) =
        sqlx::query_as(r#"SELECT "title", "description" FROM "SecurityCase" WHERE "_id" = $1"#)
            .bind(case)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        (title.as_str(), description_after),
        ("Brute force from one address", description)
    );
    assert_eq!(w.at(case, "closedAt").await?, None);
    Ok(())
}

#[tokio::test]
async fn a_new_case_is_told_to_whoever_its_priority_reaches_once_and_a_rise_to_the_rest(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;

    // Ana opens a High case: its notice waits a moment, and she is not told of her own case.
    let case = w
        .open(
            Some(w.ana),
            json!({"title": "Brute force from 198.51.100.4", "securityCasePriorityId": w.high.to_string(),
                   "entities": [{"type": "IP Address", "value": "198.51.100.4"}], "mitreTactics": ["TA0006"]}),
        )
        .await?;
    let notices = w.queued_notices().await?;
    assert_eq!(notices.len(), 1, "{notices:?}");
    let (data, wait) = &notices[0];
    assert_eq!(data["kind"], "PriorityReached");
    assert_eq!(data["securityCaseId"], case.to_string());
    assert_eq!(data["actorUserId"], w.ana.to_string());
    assert!((14.0..=16.0).contains(wait), "waits 15 seconds: {wait}");

    w.run(SECURITY_CASE_NOTIFICATION_JOB, data.clone()).await?;
    // Eve chose nothing: High and above. Ben hears of Critical only, Fay switched it off, Cy
    // cannot read cases, and Ana opened it.
    let mail = w.mailbox.take();
    assert_eq!(recipients(&mail), to(&["eve"]));
    assert_eq!(
        mail[0].subject,
        "[SEC-1] New High security case: Brute force from 198.51.100.4"
    );
    assert!(mail[0]
        .html
        .contains("A new High security case opened in Acme. Nobody may be on it yet."));
    assert!(mail[0]
        .html
        .contains("you are told about cases at your chosen priority: High and above."));
    assert!(mail[0].html.contains("198.51.100.4 (IP Address)"));
    assert!(mail[0].html.contains("TA0006 Credential Access"));
    assert!(mail[0].html.contains(&format!(
        "https://oneuptime.example.com/dashboard/{}/security-events/cases/{case}",
        w.project
    )));
    assert!(w.at(case, "acknowledgeDueAt").await?.is_some());
    let told: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "notifiedSecurityCasePriorityId" FROM "SecurityCase" WHERE "_id" = $1"#,
    )
    .bind(case)
    .fetch_one(&pool)
    .await?;
    assert_eq!(told, Some(w.high));
    // Eve was given every security case setting, email and push on, before she was told.
    let seeded: Vec<(String, bool, bool)> = sqlx::query_as(
        r#"SELECT "eventType", "alertByEmail", "alertByPush" FROM "UserNotificationSetting"
           WHERE "userId" = $1 AND "projectId" = $2 ORDER BY "eventType""#,
    )
    .bind(w.eve)
    .bind(w.project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(seeded.len(), 7, "{seeded:?}");
    assert!(seeded.iter().all(|(_, email, push)| *email && *push));
    // The timeline names who was told, never their address.
    assert_eq!(
        w.feed_of(case, "Notification").await?,
        vec![(
            "🔔 Notified 1 person of this new **High** case.".to_string(),
            Some("- Eve Park".to_string()),
            "#6b7280".to_string()
        )]
    );
    let posted = w.channels.take();
    assert_eq!(posted.len(), 1);
    assert_eq!(
        posted[0].record.event_type,
        WorkspaceEventType::SecurityCase
    );
    assert_eq!(
        posted[0].update_kinds,
        Some(vec![WorkspaceUpdateKind::PriorityReached])
    );
    assert!(
        posted[0]
            .markdown
            .starts_with("🛡️ **New High security case**\n\n**[SEC-1]("),
        "{}",
        posted[0].markdown
    );
    assert_eq!(
        posted[0].notification_text.as_deref(),
        Some("New High security case SEC-1: Brute force from 198.51.100.4")
    );

    // The same rise handed to a second worker finds it claimed: nobody is told twice.
    w.run(SECURITY_CASE_NOTIFICATION_JOB, data.clone()).await?;
    assert!(w.mailbox.take().is_empty());
    assert_eq!(w.feed_of(case, "Notification").await?.len(), 1);

    // Ana raises it to Critical: news to Ben only - Eve heard of it at High.
    w.change(
        w.ana,
        case,
        json!({"securityCasePriorityId": w.critical.to_string()}),
    )
    .await?;
    assert_eq!(w.send_queued().await?, 1);
    let mail = w.mailbox.take();
    assert_eq!(recipients(&mail), to(&["ben"]));
    assert_eq!(
        mail[0].subject,
        "[SEC-1] Security case is now Critical: Brute force from 198.51.100.4"
    );
    assert!(mail[0]
        .html
        .contains("you are told about cases at your chosen priority: Critical only."));
    assert_eq!(
        w.feed_of(case, "Notification")
            .await?
            .last()
            .map(|(info, ..)| info.clone()),
        Some("🔔 Notified 1 person that this case is now **Critical**.".to_string())
    );

    // A fall tells nobody, and queues nothing.
    w.change(
        w.ana,
        case,
        json!({"securityCasePriorityId": w.medium.to_string()}),
    )
    .await?;
    assert!(w.queued_notices().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn nobody_is_told_of_the_setup_tests_case_nor_of_a_closed_or_held_one() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;

    // The setup test's case: nothing is queued, and no target is set on it.
    let setup = w
        .open(
            None,
            json!({"title": "Setup test", "securityCasePriorityId": w.critical.to_string(),
                           "groupingKey": "entity:203.0.113.77"}),
        )
        .await?;
    assert!(w.queued_notices().await?.is_empty());
    assert_eq!(w.at(setup, "acknowledgeDueAt").await?, None);
    assert_eq!(w.at(setup, "nextTargetCheckAt").await?, None);
    // Its notice, queued anyway, tells nobody.
    w.run(
        SECURITY_CASE_NOTIFICATION_JOB,
        json!({"kind": "PriorityReached", "projectId": w.project.to_string(), "securityCaseId": setup.to_string()}),
    )
    .await?;
    assert!(w.mailbox.take().is_empty());

    // A case held while OneUptime AI responds first is told when the hold ends, not now.
    let held = w
        .open(
            None,
            json!({"title": "Held", "securityCasePriorityId": w.critical.to_string()}),
        )
        .await?;
    sqlx::query(r#"UPDATE "SecurityCase" SET "aiHoldOutcome" = 'Holding' WHERE "_id" = $1"#)
        .bind(held)
        .execute(&pool)
        .await?;
    w.send_queued().await?;
    assert!(w.mailbox.take().is_empty());

    // Once the hold ends with an alerting outcome (`TimeRanOut`), people at that priority are told
    // why now, and the case's notified priority is claimed so a second run tells nobody.
    sqlx::query(
        r#"UPDATE "SecurityCase" SET "aiHoldOutcome" = 'TimeRanOut', "aiHoldEndedAt" = NOW() WHERE "_id" = $1"#,
    )
    .bind(held)
    .execute(&pool)
    .await?;
    w.run(
        SECURITY_CASE_NOTIFICATION_JOB,
        json!({"kind": "PriorityReached", "projectId": w.project.to_string(), "securityCaseId": held.to_string()}),
    )
    .await?;
    let ended_mail = w.mailbox.take();
    assert_eq!(recipients(&ended_mail), to(&["ana", "ben", "eve"]));
    assert!(ended_mail.iter().all(|m| m
        .html
        .contains("OneUptime AI responded first but did not finish")));
    w.channels.take();

    // A closed case is told to nobody.
    let closed = w
        .open(
            None,
            json!({"title": "Closed", "securityCasePriorityId": w.critical.to_string()}),
        )
        .await?;
    w.queued_notices().await?;
    let closed_status: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "SecurityCaseStatus" WHERE "projectId" = $1 AND "isClosedStatus""#,
    )
    .bind(w.project)
    .fetch_one(&pool)
    .await?;
    sqlx::query(r#"UPDATE "SecurityCase" SET "securityCaseStatusId" = $2 WHERE "_id" = $1"#)
        .bind(closed)
        .bind(closed_status)
        .execute(&pool)
        .await?;
    w.run(
        SECURITY_CASE_NOTIFICATION_JOB,
        json!({"kind": "PriorityReached", "projectId": w.project.to_string(), "securityCaseId": closed.to_string()}),
    )
    .await?;
    assert!(w.mailbox.take().is_empty());

    // A StepRegressed job whose step check is not present (or no longer Regressed) tells nobody.
    w.run(
        SECURITY_CASE_NOTIFICATION_JOB,
        json!({"kind": "StepRegressed", "projectId": w.project.to_string(),
               "securityCaseId": held.to_string(),
               "stepKey": "contain:block-ip:203.0.113.99",
               "stepTitle": "Block 203.0.113.99"}),
    )
    .await?;
    assert!(w.mailbox.take().is_empty());
    // The approval of a step whose run waits no more - decided, cancelled, or gone - asks nobody.
    w.run(
        SECURITY_CASE_NOTIFICATION_JOB,
        json!({"kind": "ApprovalRequested", "projectId": w.project.to_string(),
               "securityCaseId": held.to_string(), "runId": Uuid::new_v4().to_string()}),
    )
    .await?;
    assert!(w.mailbox.take().is_empty());
    // A kind nobody knows is dropped, as Node drops it.
    w.run(
        SECURITY_CASE_NOTIFICATION_JOB,
        json!({"kind": "PagedNow", "projectId": w.project.to_string(), "securityCaseId": held.to_string()}),
    )
    .await?;
    assert!(w.mailbox.take().is_empty());
    Ok(())
}

// ---------------------------------------------------------------------------------------
// A case assigned, a task handed over, OneUptime AI handing a case to people
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn a_case_assigned_to_a_team_or_a_person_is_told_to_them_and_nobody_else() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    let case = w
        .open(
            Some(w.ana),
            json!({"title": "Suspicious login", "securityCasePriorityId": w.medium.to_string()}),
        )
        .await?;
    w.queued_notices().await?;

    // Ana hands it to SOC: its members are told, and she is not.
    w.change(w.ana, case, json!({"assignedToTeamId": w.soc.to_string()}))
        .await?;
    let notices = w.queued_notices().await?;
    assert_eq!(notices.len(), 1);
    assert_eq!(
        notices[0].0,
        json!({"kind": "Assigned", "projectId": w.project.to_string(), "securityCaseId": case.to_string(),
               "teamId": w.soc.to_string(), "actorUserId": w.ana.to_string()})
    );
    w.run(SECURITY_CASE_NOTIFICATION_JOB, notices[0].0.clone())
        .await?;
    let mail = w.mailbox.take();
    // Fay switched off new cases only: an assignment reaches her.
    assert_eq!(recipients(&mail), to(&["ben", "eve", "fay"]));
    assert!(mail
        .iter()
        .all(|m| m.subject == "[SEC-1] Security case assigned to SOC: Suspicious login"));
    assert!(mail[0]
        .html
        .contains("Ana Lee assigned this Medium security case to SOC, a team you are on."));
    let assigned_feed = w.feed_of(case, "Notification").await?;
    assert_eq!(assigned_feed.len(), 1);
    assert_eq!(
        assigned_feed[0].0,
        "🔔 Notified 3 people that this case is assigned to them or to **SOC**."
    );
    let names = assigned_feed[0].1.clone().unwrap_or_default();
    for name in ["- Ben Ito", "- Eve Park", "- Fay Diaz"] {
        assert!(names.contains(name), "{names}");
    }
    assert!(!names.contains('@'), "{names}");
    let posted = w.channels.take();
    assert_eq!(posted.len(), 1);
    assert_eq!(
        posted[0].update_kinds,
        Some(vec![WorkspaceUpdateKind::Assigned])
    );
    assert!(posted[0]
        .markdown
        .starts_with("👤 **Security case assigned to SOC**"));

    // A case Ana opens already assigned to Eve tells Eve it is hers, and its priority's people
    // that it opened.
    let opened_assigned = w
        .open(
            Some(w.ana),
            json!({"title": "Phishing report", "securityCasePriorityId": w.medium.to_string(),
                   "assignedToUserId": w.eve.to_string()}),
        )
        .await?;
    let notices = w.queued_notices().await?;
    assert_eq!(
        notices
            .iter()
            .map(|(data, _)| data["kind"].clone())
            .collect::<Vec<_>>(),
        vec![json!("PriorityReached"), json!("Assigned")]
    );
    assert!(w.at(opened_assigned, "acknowledgedAt").await?.is_some());
    w.run(SECURITY_CASE_NOTIFICATION_JOB, notices[1].0.clone())
        .await?;
    let mail = w.mailbox.take();
    assert_eq!(recipients(&mail), to(&["eve"]));
    assert_eq!(
        mail[0].subject,
        "[SEC-2] Security case assigned to you: Phishing report"
    );

    // Then to Eve herself: she is told it is hers.
    w.change(w.ana, case, json!({"assignedToUserId": w.eve.to_string()}))
        .await?;
    assert_eq!(w.send_queued().await?, 1);
    let mail = w.mailbox.take();
    assert_eq!(recipients(&mail), to(&["eve"]));
    assert_eq!(
        mail[0].subject,
        "[SEC-1] Security case assigned to you: Suspicious login"
    );

    // A notice for somebody it is no longer assigned to is not news.
    w.run(
        SECURITY_CASE_NOTIFICATION_JOB,
        json!({"kind": "Assigned", "projectId": w.project.to_string(), "securityCaseId": case.to_string(),
               "userId": w.ben.to_string()}),
    )
    .await?;
    assert!(w.mailbox.take().is_empty());

    // Assigned to Cy, who cannot read cases: he is not told.
    w.change(w.ana, case, json!({"assignedToUserId": w.cy.to_string()}))
        .await?;
    w.send_queued().await?;
    assert!(w.mailbox.take().is_empty());
    let settings: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "UserNotificationSetting" WHERE "userId" = $1 AND "eventType" = $2"#,
    )
    .bind(w.cy)
    .bind(EVENT_SECURITY_CASE_ASSIGNED)
    .fetch_one(&pool)
    .await?;
    assert_eq!(settings, 0, "nothing is set up for whoever is not told");

    // A task handed to Ben is told to him, with the case's Tasks page.
    let task = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseTask" ("_id", "version", "projectId", "securityCaseId", "title", "isDone", "assignedToUserId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Rotate the SSH keys', FALSE, $4, NOW(), NOW())"#,
    )
    .bind(task)
    .bind(w.project)
    .bind(case)
    .bind(w.ben)
    .execute(&pool)
    .await?;
    w.run(
        SECURITY_CASE_NOTIFICATION_JOB,
        json!({"kind": "TaskAssigned", "projectId": w.project.to_string(), "securityCaseId": case.to_string(),
               "taskId": task.to_string(), "userId": w.ben.to_string(), "actorUserId": w.ana.to_string()}),
    )
    .await?;
    let mail = w.mailbox.take();
    assert_eq!(recipients(&mail), to(&["ben"]));
    assert_eq!(mail[0].subject, "[SEC-1] Task for you: Rotate the SSH keys");
    assert!(mail[0]
        .html
        .contains("Ana Lee assigned you a task on this Medium security case."));
    assert!(mail[0]
        .html
        .contains(&format!("/security-events/cases/{case}/tasks")));
    assert_eq!(
        w.feed_of(case, "Notification")
            .await?
            .last()
            .map(|(info, ..)| info.clone()),
        Some("🔔 Notified 1 person of the task **Rotate the SSH keys**.".to_string())
    );

    // OneUptime AI hands the case to people: the people on it are told why.
    w.change(w.ana, case, json!({"assignedToUserId": Value::Null}))
        .await?;
    w.queued_notices().await?;
    w.run(
        SECURITY_CASE_NOTIFICATION_JOB,
        json!({"kind": "AiHandedOff", "projectId": w.project.to_string(), "securityCaseId": case.to_string(),
               "reason": "HighestPriority"}),
    )
    .await?;
    let mail = w.mailbox.take();
    assert_eq!(recipients(&mail), to(&["ben", "eve", "fay"]));
    assert!(mail
        .iter()
        .all(|m| m.subject == "[SEC-1] OneUptime AI handed this case to people"));
    assert!(mail[0]
        .html
        .contains("The case is at your highest priority, so a person takes it."));
    let posted = w.channels.take();
    assert_eq!(
        posted.last().and_then(|p| p.update_kinds.clone()),
        Some(vec![WorkspaceUpdateKind::Ai])
    );
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Response targets
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn a_case_about_to_miss_its_target_is_said_once_then_missed_and_its_people_are_told(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    // A Critical case nobody took on, opened 13 minutes ago: its 15-minute acknowledge target
    // is in its last fifth.
    let case = w
        .open(None, json!({"title": "Ransomware note on db-1", "securityCasePriorityId": w.critical.to_string()}))
        .await?;
    w.queued_notices().await?;
    sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "createdAt" = "createdAt" - INTERVAL '13 minutes',
               "acknowledgeDueAt" = "acknowledgeDueAt" - INTERVAL '13 minutes',
               "containDueAt" = "containDueAt" - INTERVAL '13 minutes',
               "nextTargetCheckAt" = "nextTargetCheckAt" - INTERVAL '13 minutes'
           WHERE "_id" = $1"#,
    )
    .bind(case)
    .execute(&pool)
    .await?;
    let due = w.at(case, "acknowledgeDueAt").await?.ok_or("a due time")?;

    w.run(CHECK_JOB, json!({})).await?;
    assert!(w.at(case, "acknowledgeWarnedAt").await?.is_some());
    assert_eq!(w.at(case, "acknowledgeMissedAt").await?, None);
    // Its next look is the due time itself.
    assert_eq!(w.at(case, "nextTargetCheckAt").await?, Some(due));
    assert_eq!(w.at(case, "nextDueAt").await?, Some(due));
    assert_eq!(
        w.feed_of(case, "ResponseTarget").await?,
        vec![(
            "⏰ About to miss its **acknowledge** target of 15 minutes: 2 minutes left."
                .to_string(),
            None,
            "#ffbf53".to_string()
        )]
    );
    let notices = w.queued_notices().await?;
    assert_eq!(
        notices
            .iter()
            .map(|(data, _)| data.clone())
            .collect::<Vec<_>>(),
        vec![
            json!({"kind": "TargetAlert", "projectId": w.project.to_string(), "securityCaseId": case.to_string(),
                    "target": "Acknowledge", "alertKind": "AtRisk"})
        ]
    );
    w.run(SECURITY_CASE_NOTIFICATION_JOB, notices[0].0.clone())
        .await?;
    // Nobody is on it: the people told about Critical cases - Ana and Eve (High and above),
    // Ben (Critical only); not Fay, who hears of no new case, nor Cy.
    let mail = w.mailbox.take();
    assert_eq!(recipients(&mail), to(&["ana", "ben", "eve"]));
    assert!(mail
        .iter()
        .all(|m| m.subject
            == "[SEC-1] About to miss its acknowledge target: Ransomware note on db-1"));
    let ben = mail
        .iter()
        .find(|m| m.to == email_of("ben"))
        .ok_or("Ben's email")?;
    assert!(ben.html.contains("Nobody is on this case yet, and you are told about cases at your chosen priority: Critical only."));
    assert!(ben.html.contains("Acknowledge within 15 minutes"));
    // In his own time zone: Berlin.
    assert!(ben.html.contains("CET"), "{}", ben.html);
    assert_eq!(
        w.feed_of(case, "Notification")
            .await?
            .last()
            .map(|(info, _, color)| (info.clone(), color.clone())),
        Some((
            "🔔 Notified 3 people that this case is about to miss its **acknowledge** target."
                .to_string(),
            "#ffbf53".to_string()
        ))
    );
    let posted = w.channels.take();
    assert_eq!(
        posted.last().and_then(|p| p.update_kinds.clone()),
        Some(vec![WorkspaceUpdateKind::ResponseTargets])
    );

    // Checked again before it is due: said once.
    w.run(CHECK_JOB, json!({})).await?;
    assert_eq!(w.feed_of(case, "ResponseTarget").await?.len(), 1);
    assert!(w.queued_notices().await?.is_empty());

    // Past its due time: missed, said again, and the contain target is looked at next.
    let later = Utc::now() + ChronoDuration::minutes(3);
    check_due_cases(&pool, &w.service, later).await?;
    assert_eq!(
        w.at(case, "acknowledgeMissedAt")
            .await?
            .map(|at| at.timestamp()),
        Some(later.timestamp())
    );
    let lines = w.feed_of(case, "ResponseTarget").await?;
    assert_eq!(
        lines.last(),
        Some(&(
            "🚨 Missed its **acknowledge** target of 15 minutes.".to_string(),
            None,
            "#ef4444".to_string()
        ))
    );
    let contain_due = w
        .at(case, "containDueAt")
        .await?
        .ok_or("a contain due time")?;
    assert_eq!(
        w.at(case, "nextTargetCheckAt").await?,
        Some(contain_due - ChronoDuration::minutes(48))
    );
    let notices = w.queued_notices().await?;
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].0["alertKind"], "Missed");
    w.run(SECURITY_CASE_NOTIFICATION_JOB, notices[0].0.clone())
        .await?;
    let mail = w.mailbox.take();
    assert_eq!(recipients(&mail), to(&["ana", "ben", "eve"]));
    assert!(mail
        .iter()
        .all(|m| m.subject == "[SEC-1] Missed its acknowledge target: Ransomware note on db-1"));

    // Taken on since: an alert queued before is not news.
    w.change(w.ana, case, json!({"assignedToUserId": w.ben.to_string()}))
        .await?;
    w.queued_notices().await?;
    w.run(SECURITY_CASE_NOTIFICATION_JOB, notices[0].0.clone())
        .await?;
    assert!(w.mailbox.take().is_empty());

    // A closed case has nothing left to say: its check time is cleared.
    let closed = w
        .open(
            None,
            json!({"title": "Closed one", "securityCasePriorityId": w.critical.to_string()}),
        )
        .await?;
    w.queued_notices().await?;
    sqlx::query(
        r#"UPDATE "SecurityCase" SET "closedAt" = NOW(), "nextTargetCheckAt" = NOW() - INTERVAL '1 minute' WHERE "_id" = $1"#,
    )
    .bind(closed)
    .execute(&pool)
    .await?;
    w.run(CHECK_JOB, json!({})).await?;
    assert_eq!(w.at(closed, "nextTargetCheckAt").await?, None);
    assert_eq!(w.at(closed, "nextDueAt").await?, None);
    assert!(w.feed_of(closed, "ResponseTarget").await?.is_empty());
    assert!(w.queued_notices().await?.is_empty());
    let _ = w.fay;
    Ok(())
}
