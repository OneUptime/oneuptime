//! Live PostgreSQL + mock HTTP server effect tests for:
//! 1. `SecurityCases:SendAiWeeklyDigest` (weekly digest computation, ProjectOwner + SecurityAdmin
//!    recipient filtering excluding ProjectAdmin / read-blocked roles, silent when empty).
//! 2. `SecurityCases:WorkCasesWithAi` (due case CAS lease + `SecurityCaseResponse` `AIRun` +
//!    `AIInvestigation` job enqueue, skipping already-active runs, and `ProductOff` hand-off/finish).
//! 3. All 4 Security Case AI HTTP routes (`ai-triage/start`, `ai-response/start`,
//!    `ai-response/actions/:actionId/approve`, `ai-response/actions/:actionId/decline`) including
//!    RBAC, `TakeCase`, `MarkStepDone`, `OfferRuleException`, and exact Node refusals.
//! 4. `SecurityCases:SendNotification` remaining 5 gaps:
//!    - `StepRegressed` (per-recipient timezone & 12h/24h clock + feed item)
//!    - End of OneUptime AI's hold (`Resolved`, `TakenByPerson`, `NeedsApproval` + `HandedOff`)
//!    - Approval email evidence (`approvalAction`, `stepTargets`, `approvalLeftAlone`,
//!      `approvalEvidence`, `approvalUndo`)
//!    - Approval Slack & Microsoft Teams direct messages with signed Approve / Reject buttons +
//!      kept in `WorkspaceLiveMessage`
//!    - Browser Web Push persistence (`requireInteraction`) & per-case replacement (`tag`),
//!      decrypted end-to-end with RFC 8291 (`aes128gcm`)!
use crate::common;
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State as AxumState;
use axum::http::{Method, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, PlaybookApproval, WorkspaceChannelNameSource, WorkspaceChannelsCreated,
    WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessagesOfMany, WorkspaceMessaging,
    WorkspacePostedMessage, WorkspaceRecord, WorkspaceRecordChannel, WorkspaceUpdateKind,
};
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_case_ai_hold::{
    on_case_opened, review as review_ai_hold_case, AiHoldSkip,
};
use ou_domain_platform::security_case_ai_response::{
    ResponseNotStartedCode, ACTION_NOT_FOUND_MESSAGE, ACTION_NOT_WAITING_MESSAGE,
    EXCEPTION_MISSING_VALUE_MESSAGE,
};
use ou_domain_platform::security_case_ai_runs::{ai_step_changed, AiStep, AiStepStarter};
use ou_domain_platform::security_case_ingest::SecurityDetectionSignal;
use ou_domain_platform::security_case_notifications::{
    self, step_regressed_job, NotificationRun, EVENT_SECURITY_CASE_OPENED,
    EVENT_SECURITY_CASE_TASK_ASSIGNED, EVENT_SECURITY_PLAYBOOK_APPROVAL,
};
use ou_domain_platform::security_case_step_checks::response_plan::USER_CONTAINMENT_ACTIONS;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_signals::entities::SecurityEntity;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryOAuthProvider, PlatformConfig, PlatformDomainState,
    PlatformStore,
};
use ou_domain_platform::testing::security_case_ai_project::{AiProject, Answer};
use ou_jobs::PgJobQueue;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::messaging_push::UnifiedPushDeviceKeys;
use ou_notifications::owed_emails::send_queued_emails;
use ou_notifications::playbook_approval::{read_value, ApprovalSigningKey, APPROVE, REJECT};
use ou_notifications::push_support::generate_vapid_key_pair;
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::fake_microsoft::FakeMicrosoft;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use ou_notifications::workspace_user_groups::TeamsAppCredentials;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::user_notifications::{ChannelDispatcher, UserNotificationService};
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::future::IntoFuture;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "sec-cases-ai-notify-test-secret-0123456789abcdef";
const NBSP: &str = "\u{00a0}";

// ---------------------------------------------------------------------------------------
// Shared test harness helpers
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

#[derive(Debug, Default)]
struct RecordingChannels(Mutex<Vec<WorkspaceMessage>>);

impl RecordingChannels {
    fn take(&self) -> Vec<WorkspaceMessage> {
        std::mem::take(&mut *self.0.lock())
    }
}

#[async_trait]
impl WorkspaceMessaging for RecordingChannels {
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

async fn ensure_mail_server(pool: &PgPool) -> TestResult {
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

fn build_mail_service(service: Arc<PgService>, mailbox: Arc<Mailbox>) -> Arc<MailService> {
    Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(service)),
        Arc::new(ToMailbox(mailbox)),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://oneuptime.example.com/admin".to_owned(),
    ))
}

fn build_hooked_service(pool: &PgPool) -> TestResult<Arc<PgService>> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_owned(),
            hooks,
            ..PgServiceConfig::default()
        },
    )))
}

fn build_deps(
    pool: &PgPool,
    service: Arc<PgService>,
    mail: Arc<MailService>,
    workspace: Arc<dyn WorkspaceMessaging>,
    env: EnvSource,
) -> ExecutorDeps {
    ExecutorDeps::new(
        pool.clone(),
        service,
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_env(env)
    .with_mail_service(mail)
    .with_workspace_messaging(workspace)
}

async fn run_executor_job(
    deps: &ExecutorDeps,
    job_name: &str,
    payload: Value,
) -> TestResult<ou_workers::catalog::JobExecutionResult> {
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_workers::register_executors(&mut registry, deps);
    ou_domain_platform::register_executors(&mut registry, deps);
    let spec = find_job_spec(job_name, false).ok_or_else(|| format!("unknown job {job_name}"))?;
    let ctx = WorkerJobContext::new(spec.name, spec.queue, payload, JobDeadline::none());
    Ok(registry.resolve(spec).execute(spec, &ctx).await?)
}

/// Runs a case's notification `data`, until what it tells people is sent.
async fn run_job_with_notifications(
    deps: &ExecutorDeps,
    notifications: UserNotificationService,
    data: &Value,
) -> Result<NotificationRun, String> {
    let run =
        security_case_notifications::run_job_with_notifications(deps, notifications, data).await;
    ou_workers::notices_on_their_way::finish().await;
    run
}

async fn seed_project(
    pool: &PgPool,
    name: &str,
) -> TestResult<(Uuid, Uuid, Uuid, Uuid, Uuid, Uuid)> {
    ensure_mail_server(pool).await?;
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "name", "slug", "isBlocked", "enableAi",
               "enableAutomaticSecurityCaseResponse", "createdAt", "updatedAt", "version"
           )
           VALUES ($1, $2, $3, FALSE, TRUE, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(project_id)
    .bind(name)
    .bind(format!("proj-{}", project_id.simple()))
    .execute(pool)
    .await?;

    let status_new = Uuid::new_v4();
    let status_closed = Uuid::new_v4();
    for (id, name, is_new, is_closed, order) in [
        (status_new, "New", true, false, 1),
        (status_closed, "Closed", false, true, 4),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityCaseStatus" (
                   "_id", "projectId", "name", "slug", "color", "order",
                   "isNewStatus", "isClosedStatus", "createdAt", "updatedAt", "version"
               )
               VALUES ($1, $2, $3, $4, '#6b7280', $5, $6, $7, NOW(), NOW(), 1)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("st-{}", id.simple()))
        .bind(order)
        .bind(is_new)
        .bind(is_closed)
        .execute(pool)
        .await?;
    }

    let prio_critical = Uuid::new_v4();
    let prio_high = Uuid::new_v4();
    let prio_medium = Uuid::new_v4();
    for (id, name, order, color, is_crit, is_high, is_med) in [
        (prio_critical, "Critical", 1, "#ef4444", true, false, false),
        (prio_high, "High", 2, "#f97316", false, true, false),
        (prio_medium, "Medium", 3, "#eab308", false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityCasePriority" (
                   "_id", "projectId", "name", "slug", "color", "order",
                   "isCriticalPriority", "isHighPriority", "isMediumPriority",
                   "createdAt", "updatedAt", "version"
               )
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, NOW(), NOW(), 1)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("pr-{}", id.simple()))
        .bind(color)
        .bind(order)
        .bind(is_crit)
        .bind(is_high)
        .bind(is_med)
        .execute(pool)
        .await?;
    }

    Ok((
        project_id,
        status_new,
        status_closed,
        prio_critical,
        prio_high,
        prio_medium,
    ))
}

async fn seed_llm_provider(pool: &PgPool, project_id: Uuid) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "LlmProvider" (
               "_id", "projectId", "name", "slug", "llmType", "modelName",
               "isDefault", "isGlobalLlm", "createdAt", "updatedAt", "version"
           )
           VALUES ($1, $2, 'Test OpenAI', $3, 'OpenAI', 'gpt-4o', TRUE, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(format!("llm-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_team_with_permissions(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    permissions: &[(&str, bool)],
) -> TestResult<Uuid> {
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(name)
    .bind(format!("team-{}", team_id.simple()))
    .execute(pool)
    .await?;
    for (perm, is_block) in permissions {
        sqlx::query(
            r#"INSERT INTO "TeamPermission" (
                   "_id", "projectId", "teamId", "permission", "scope",
                   "isBlockPermission", "createdAt", "updatedAt", "version"
               )
               VALUES ($1, $2, $3, $4, 'All', $5, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(*perm)
        .bind(*is_block)
        .execute(pool)
        .await?;
    }
    Ok(team_id)
}

async fn seed_member(
    pool: &PgPool,
    project_id: Uuid,
    team_id: Uuid,
    name: &str,
    email: &str,
    timezone: &str,
    clock_format: Option<&str>,
) -> TestResult<Uuid> {
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" (
               "_id", "name", "email", "slug", "isEmailVerified",
               "timezone", "clockFormat", "createdAt", "updatedAt", "version"
           )
           VALUES ($1, $2, $3, $4, TRUE, $5, $6, NOW(), NOW(), 1)"#,
    )
    .bind(user_id)
    .bind(name)
    .bind(email)
    .bind(format!("usr-{}", user_id.simple()))
    .bind(timezone)
    .bind(clock_format)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (
               "_id", "projectId", "teamId", "userId", "hasAcceptedInvitation",
               "createdAt", "updatedAt", "version"
           )
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserEmail" (
               "_id", "projectId", "userId", "email", "isVerified", "verificationCode",
               "createdAt", "updatedAt", "version"
           )
           VALUES ($1, $2, $3, $4, TRUE, 'verified', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(email)
    .execute(pool)
    .await?;
    Ok(user_id)
}

async fn insert_case(
    pool: &PgPool,
    project_id: Uuid,
    status_id: Uuid,
    priority_id: Uuid,
    number: &str,
    title: &str,
) -> TestResult<Uuid> {
    let case_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCase" (
               "_id", "projectId", "caseNumber", "caseNumberWithPrefix", "title",
               "securityCaseStatusId", "securityCasePriorityId", "detectionCount",
               "createdAt", "updatedAt", "version"
           )
           VALUES ($1, $2, 1, $3, $4, $5, $6, 1, NOW(), NOW(), 1)"#,
    )
    .bind(case_id)
    .bind(project_id)
    .bind(number)
    .bind(title)
    .bind(status_id)
    .bind(priority_id)
    .execute(pool)
    .await?;
    Ok(case_id)
}

// ---------------------------------------------------------------------------------------
// 1. SecurityCases:SendAiWeeklyDigest
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn weekly_digest_computes_metrics_filters_owners_and_security_admins_and_is_silent_when_empty(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mailbox = Arc::new(Mailbox::default());
    let channels = Arc::new(RecordingChannels::default());
    let service = build_hooked_service(&pool)?;
    let mail = build_mail_service(Arc::clone(&service), Arc::clone(&mailbox));
    let env = EnvSource::from_pairs([
        ("ENCRYPTION_SECRET", SECRET),
        ("HOST", "oneuptime.example.com"),
        ("HTTP_PROTOCOL", "https"),
    ]);
    let deps = build_deps(
        &pool,
        service,
        mail,
        Arc::clone(&channels) as Arc<dyn WorkspaceMessaging>,
        env,
    );

    let (project_id, status_new, _status_closed, _critical, _high, medium) =
        seed_project(&pool, "Acme Sec").await?;

    let owner_team =
        seed_team_with_permissions(&pool, project_id, "Owners", &[("ProjectOwner", false)]).await?;
    let sec_admin_team =
        seed_team_with_permissions(&pool, project_id, "SecAdmins", &[("SecurityAdmin", false)])
            .await?;
    let proj_admin_team =
        seed_team_with_permissions(&pool, project_id, "ProjAdmins", &[("ProjectAdmin", false)])
            .await?;
    let analyst_team =
        seed_team_with_permissions(&pool, project_id, "Analysts", &[("SecurityAnalyst", false)])
            .await?;
    let blocked_admin_team = seed_team_with_permissions(
        &pool,
        project_id,
        "BlockedSecAdmins",
        &[("SecurityAdmin", false), ("ReadSecurityCase", true)],
    )
    .await?;

    let _owner = seed_member(
        &pool,
        project_id,
        owner_team,
        "Owner One",
        "owner@acme.test",
        "UTC",
        None,
    )
    .await?;
    let _sec_admin = seed_member(
        &pool,
        project_id,
        sec_admin_team,
        "Sec Admin",
        "secadmin@acme.test",
        "UTC",
        None,
    )
    .await?;
    let _proj_admin = seed_member(
        &pool,
        project_id,
        proj_admin_team,
        "Proj Admin",
        "projadmin@acme.test",
        "UTC",
        None,
    )
    .await?;
    let _analyst = seed_member(
        &pool,
        project_id,
        analyst_team,
        "Analyst",
        "analyst@acme.test",
        "UTC",
        None,
    )
    .await?;
    let _blocked = seed_member(
        &pool,
        project_id,
        blocked_admin_team,
        "Blocked",
        "blocked@acme.test",
        "UTC",
        None,
    )
    .await?;

    // Silent when no AI activity happened in the week.
    let res = run_executor_job(&deps, "SecurityCases:SendAiWeeklyDigest", json!({})).await?;
    assert_eq!(res.records_processed, 0);
    assert!(mailbox.take().is_empty());

    // Populate real cases & AI actions inside the past 7 days (plus one older case outside the window).
    let now = Utc::now();
    let d1 = now - ChronoDuration::days(3);
    let d2 = now - ChronoDuration::days(2);
    let d3 = now - ChronoDuration::days(1);
    let old = now - ChronoDuration::days(14);

    let c1 = insert_case(
        &pool,
        project_id,
        status_new,
        medium,
        "SEC-1",
        "Resolved hold",
    )
    .await?;
    sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "createdAt" = $2, "aiTookCaseAt" = $3, "containedAt" = $4,
               "aiHoldOutcome" = 'Resolved', "aiHoldEndedAt" = $5
           WHERE "_id" = $1"#,
    )
    .bind(c1)
    .bind(d1)
    .bind(d1 + ChronoDuration::minutes(1))
    .bind(d1 + ChronoDuration::minutes(4))
    .bind(d1 + ChronoDuration::minutes(5))
    .execute(&pool)
    .await?;

    let c2 = insert_case(
        &pool,
        project_id,
        status_new,
        medium,
        "SEC-2",
        "Handed hold",
    )
    .await?;
    sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "createdAt" = $2, "aiTookCaseAt" = $3, "containedAt" = $4,
               "aiHoldOutcome" = 'NeedsApproval', "aiHoldEndedAt" = $5
           WHERE "_id" = $1"#,
    )
    .bind(c2)
    .bind(d2)
    .bind(d2 + ChronoDuration::minutes(1))
    .bind(d2 + ChronoDuration::minutes(10))
    .bind(d2 + ChronoDuration::minutes(2))
    .execute(&pool)
    .await?;

    let c3 = insert_case(&pool, project_id, status_new, medium, "SEC-3", "Paged hold").await?;
    sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "createdAt" = $2, "aiHoldOutcome" = 'PageNow', "aiHoldEndedAt" = $3
           WHERE "_id" = $1"#,
    )
    .bind(c3)
    .bind(d3)
    .bind(d3 + ChronoDuration::minutes(3))
    .execute(&pool)
    .await?;

    // Outside 7-day window: must NOT be counted.
    let c_old = insert_case(&pool, project_id, status_new, medium, "SEC-0", "Old case").await?;
    sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "createdAt" = $2, "aiHoldOutcome" = 'Resolved', "aiHoldEndedAt" = $3
           WHERE "_id" = $1"#,
    )
    .bind(c_old)
    .bind(old)
    .bind(old + ChronoDuration::minutes(2))
    .execute(&pool)
    .await?;

    // AI actions inside the week.
    sqlx::query(
        r#"INSERT INTO "SecurityCaseAiAction" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "securityCaseId",
               "kind", "status", "reason", "askedAt", "decidedAt", "doneAt", "undoneAt"
           ) VALUES
             ($1, $10, $10, 1, $4, $5, 'BlockAddress', 'Undone', 'Approved', $6, $7, $8, $9),
             ($2, $10, $10, 1, $4, $5, 'LiftBlock', 'Done', 'OnItsOwn', $6, NULL, $8, NULL),
             ($3, $10, $10, 1, $4, $5, 'HandToPeople', 'Done', 'HandedOff', NULL, NULL, $8, $9)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(c2)
    .bind(d2 + ChronoDuration::minutes(1))
    .bind(d2 + ChronoDuration::minutes(6))
    .bind(d2 + ChronoDuration::minutes(7))
    .bind(d2 + ChronoDuration::minutes(20))
    .bind(d2 + ChronoDuration::minutes(20))
    .execute(&pool)
    .await?;

    // The weekly run leaves a job for each project. While something of the digest cannot be read
    // that job fails, so that it is tried again, and nobody gets the half of it (#18860).
    let digest = "SecurityCases:SendAiWeeklyDigest";
    let res = run_executor_job(&deps, digest, json!({})).await?;
    assert_eq!(res.records_processed, 1);
    let job: Value = sqlx::query_scalar(
        r#"DELETE FROM "ou_jobs" WHERE "payload" ->> 'jobName' = $1 RETURNING "payload""#,
    )
    .bind(digest)
    .fetch_one(&pool)
    .await?;
    assert_eq!(job["data"]["projectId"], json!(project_id));
    sqlx::query(r#"ALTER TABLE "SecurityCaseAiAction" RENAME TO "AwayForAMoment""#)
        .execute(&pool)
        .await?;
    let failed = run_executor_job(&deps, digest, job.clone()).await;
    assert!(failed.is_err(), "{failed:?}");
    sqlx::query(r#"ALTER TABLE "AwayForAMoment" RENAME TO "SecurityCaseAiAction""#)
        .execute(&pool)
        .await?;
    let mail = deps.effective_mail_service();
    assert_eq!(send_queued_emails(&pool, &mail).await?, 0);

    let res = run_executor_job(&deps, digest, job).await?;
    assert_eq!(res.records_processed, 2);
    assert!(mailbox.take().is_empty(), "the emails wait in the queue");
    assert_eq!(send_queued_emails(&pool, &mail).await?, 2);

    let sent = mailbox.take();
    let mut to: Vec<String> = sent.iter().map(|m| m.to.clone()).collect();
    to.sort();
    assert_eq!(to, vec!["owner@acme.test", "secadmin@acme.test"]);
    for msg in &sent {
        assert_eq!(
            msg.subject,
            "What OneUptime AI did on security cases this week"
        );
        assert!(msg.html.contains(&format!(
            "Responded first to 3{NBSP}cases: 1 resolved with nobody alerted, 1 handed to people, 1 taken or paged by a person."
        )));
        assert!(msg.html.contains(&format!(
            "Time to contain: 7{NBSP}minutes at the median, over the 2{NBSP}cases it worked that were contained."
        )));
        assert!(msg.html.contains(&format!(
            "Blocks: 1{NBSP}address blocked, 2{NBSP}blocks lifted again."
        )));
        assert!(msg.html.contains(&format!(
            "Approvals: 2{NBSP}steps asked of a person, 1 answered after 5{NBSP}minutes at the median."
        )));
        assert!(msg.html.contains(&format!(
            "Undone by a person: 1{NBSP}step of OneUptime AI&#39;s."
        )));
        assert!(msg
            .html
            .contains(&format!("/{project_id}/security-events/overview")));
    }

    Ok(())
}

// ---------------------------------------------------------------------------------------
// 2. SecurityCases:WorkCasesWithAi
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn work_cases_with_ai_starts_due_looks_skips_active_and_stops_all_when_product_off(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mailbox = Arc::new(Mailbox::default());
    let channels = Arc::new(RecordingChannels::default());
    let service = build_hooked_service(&pool)?;
    let mail = build_mail_service(Arc::clone(&service), Arc::clone(&mailbox));
    let deps = build_deps(
        &pool,
        Arc::clone(&service),
        Arc::clone(&mail),
        Arc::clone(&channels) as Arc<dyn WorkspaceMessaging>,
        EnvSource::from_pairs([("ENCRYPTION_SECRET", SECRET)]),
    );

    let (project_id, status_new, status_closed, _critical, _high, medium) =
        seed_project(&pool, "Work AI").await?;
    seed_llm_provider(&pool, project_id).await?;

    let now = Utc::now();
    let due_case = insert_case(&pool, project_id, status_new, medium, "SEC-10", "Due look").await?;
    let future_case = insert_case(
        &pool,
        project_id,
        status_new,
        medium,
        "SEC-11",
        "Future look",
    )
    .await?;
    let busy_case = insert_case(
        &pool,
        project_id,
        status_new,
        medium,
        "SEC-12",
        "Already running",
    )
    .await?;

    sqlx::query(
        r#"UPDATE "SecurityCase" SET "aiResponseState" = 'Working', "aiNextLookAt" = $2 WHERE "_id" = $1"#,
    )
    .bind(due_case)
    .bind(now - ChronoDuration::minutes(2))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"UPDATE "SecurityCase" SET "aiResponseState" = 'WaitingForPeople', "aiNextLookAt" = $2 WHERE "_id" = $1"#,
    )
    .bind(future_case)
    .bind(now + ChronoDuration::minutes(10))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"UPDATE "SecurityCase" SET "aiResponseState" = 'Working', "aiNextLookAt" = $2 WHERE "_id" = $1"#,
    )
    .bind(busy_case)
    .bind(now - ChronoDuration::minutes(1))
    .execute(&pool)
    .await?;

    // Seed an active Running AIRun on busy_case so WorkCasesWithAi must NOT queue a duplicate.
    let existing_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status",
               "attemptCount", "handedBackCount", "codeFixRecommendation",
               "triggeredBySecurityCaseId"
           )
           VALUES ($1, 1, $2, 'SecurityCaseResponse', 'Running', 1, 0, 'NotRecommended', $3)"#,
    )
    .bind(existing_run)
    .bind(project_id)
    .bind(busy_case)
    .execute(&pool)
    .await?;

    let res = run_executor_job(&deps, "SecurityCases:WorkCasesWithAi", json!({})).await?;
    assert_eq!(res.records_processed, 1);

    // due_case got a real Queued SecurityCaseResponse AIRun + leased aiNextLookAt + ou_jobs job.
    let due_runs: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "AIRun"
           WHERE "projectId" = $1 AND "runType" = 'SecurityCaseResponse'
             AND "triggeredBySecurityCaseId" = $2 AND "status" = 'Queued'"#,
    )
    .bind(project_id)
    .bind(due_case)
    .fetch_all(&pool)
    .await?;
    assert_eq!(due_runs.len(), 1);

    let queued_jobs: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ou_jobs" WHERE "queue" = 'AIInvestigation' AND "payload"->>'runId' = $1"#,
    )
    .bind(due_runs[0].to_string())
    .fetch_one(&pool)
    .await?;
    assert_eq!(queued_jobs, 1);

    let leased_at: chrono::DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "aiNextLookAt" FROM "SecurityCase" WHERE "_id" = $1"#)
            .bind(due_case)
            .fetch_one(&pool)
            .await?;
    assert!(leased_at > now + ChronoDuration::minutes(3));

    // future_case & busy_case got zero new runs.
    let future_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AIRun" WHERE "triggeredBySecurityCaseId" = $1"#,
    )
    .bind(future_case)
    .fetch_one(&pool)
    .await?;
    assert_eq!(future_count, 0);

    let busy_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AIRun" WHERE "triggeredBySecurityCaseId" = $1"#,
    )
    .bind(busy_case)
    .fetch_one(&pool)
    .await?;
    assert_eq!(busy_count, 1);

    // ProductOff: switch SecurityEvents off on server -> active open cases go to HandedToPeople
    // with reason ProductOff, closed cases become Finished, zero new runs queued.
    let closed_case = insert_case(
        &pool,
        project_id,
        status_closed,
        medium,
        "SEC-13",
        "Closed active",
    )
    .await?;
    sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "aiResponseState" = 'Working', "aiNextLookAt" = $2, "closedAt" = NOW()
           WHERE "_id" = $1"#,
    )
    .bind(closed_case)
    .bind(now + ChronoDuration::minutes(2))
    .execute(&pool)
    .await?;

    let off_deps = build_deps(
        &pool,
        service,
        mail,
        channels,
        EnvSource::from_pairs([
            ("ENCRYPTION_SECRET", SECRET),
            ("SERVER_PRODUCTS", "monitors"),
        ]),
    );
    let off_res = run_executor_job(&off_deps, "SecurityCases:WorkCasesWithAi", json!({})).await?;
    assert_eq!(off_res.records_processed, 0);

    let (due_state, due_reason, due_next): (
        Option<String>,
        Option<String>,
        Option<chrono::DateTime<Utc>>,
    ) = sqlx::query_as(
        r#"SELECT "aiResponseState", "aiHandOffReason", "aiNextLookAt"
               FROM "SecurityCase" WHERE "_id" = $1"#,
    )
    .bind(due_case)
    .fetch_one(&pool)
    .await?;
    assert_eq!(due_state.as_deref(), Some("HandedToPeople"));
    assert_eq!(due_reason.as_deref(), Some("ProductOff"));
    assert!(due_next.is_none());

    let handoff_actions: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityCaseAiAction"
           WHERE "securityCaseId" = $1 AND "kind" = 'HandToPeople' AND "handOffReason" = 'ProductOff'"#,
    )
    .bind(due_case)
    .fetch_one(&pool)
    .await?;
    assert_eq!(handoff_actions, 1);

    let (closed_state, closed_next): (Option<String>, Option<chrono::DateTime<Utc>>) =
        sqlx::query_as(
            r#"SELECT "aiResponseState", "aiNextLookAt" FROM "SecurityCase" WHERE "_id" = $1"#,
        )
        .bind(closed_case)
        .fetch_one(&pool)
        .await?;
    assert_eq!(closed_state.as_deref(), Some("Finished"));
    assert!(closed_next.is_none());

    Ok(())
}

// ---------------------------------------------------------------------------------------
// 3 & 4. All 4 HTTP routes: ai-triage/start, ai-response/start, actions/:id/{approve,decline}
// ---------------------------------------------------------------------------------------

async fn build_live_router(pool: &PgPool) -> TestResult<(Router, Arc<PgService>)> {
    let service = build_hooked_service(pool)?;
    let cfg = PlatformConfig {
        encryption_secret: SECRET.to_owned(),
        ..PlatformConfig::default()
    };
    let store: Arc<dyn PlatformStore> = Arc::new(PgPlatformStore::new(pool.clone(), &cfg));
    let state = Arc::new(
        PlatformDomainState::with_components(
            cfg,
            store,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
        )
        .with_hooked_service(Arc::clone(&service)),
    );
    Ok((common::router(state), service))
}

#[tokio::test]
async fn ai_triage_start_and_ai_response_start_routes_enforce_checks_and_queue_real_runs(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (router, _service) = build_live_router(&pool).await?;
    let (project_id, status_new, status_closed, critical, _high, medium) =
        seed_project(&pool, "Route AI").await?;
    let team =
        seed_team_with_permissions(&pool, project_id, "Sec", &[("SecurityAdmin", false)]).await?;
    let user_id = seed_member(
        &pool,
        project_id,
        team,
        "Ana",
        "ana@route.test",
        "UTC",
        None,
    )
    .await?;
    let user_str = user_id.to_string();
    let project_str = project_id.to_string();
    let auth = common::user_headers(&user_str, &project_str);

    let case_id = insert_case(&pool, project_id, status_new, medium, "SEC-20", "SSH spray").await?;

    // Bad UUID refused with Node's exact message.
    let bad_id = common::send(
        &router,
        Method::POST,
        "/api/security-case/not-a-uuid/ai-triage/start",
        &auth,
        None,
    )
    .await?;
    assert_eq!(bad_id.status, StatusCode::BAD_REQUEST);
    assert!(bad_id.text()?.contains("A valid case ID is required."));

    // Missing LlmProvider refused cleanly.
    let no_llm = common::send(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/ai-triage/start"),
        &auth,
        None,
    )
    .await?;
    assert_eq!(no_llm.status, StatusCode::BAD_REQUEST);
    assert!(no_llm.text()?.contains("No LLM provider is set up"));

    // Add LlmProvider -> ai-triage/start queues real Investigation AIRun + ou_jobs row!
    seed_llm_provider(&pool, project_id).await?;
    let started_triage = common::send(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/ai-triage/start"),
        &auth,
        None,
    )
    .await?;
    assert_eq!(started_triage.status, StatusCode::OK);
    let triage_run_id = Uuid::parse_str(
        started_triage.json()?["runId"]
            .as_str()
            .ok_or("missing triage runId")?,
    )?;
    let triage_status: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "AIRun" WHERE "_id" = $1 AND "runType" = 'Investigation'"#,
    )
    .bind(triage_run_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(triage_status, "Queued");

    // Duplicate triage while active refused.
    let dup_triage = common::send(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/ai-triage/start"),
        &auth,
        None,
    )
    .await?;
    assert_eq!(dup_triage.status, StatusCode::BAD_REQUEST);
    assert!(dup_triage
        .text()?
        .contains("OneUptime AI is already triaging this case."));

    // ai-response/start: refuses untriaged case.
    let not_triaged = common::send(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/ai-response/start"),
        &auth,
        None,
    )
    .await?;
    assert_eq!(not_triaged.status, StatusCode::BAD_REQUEST);
    assert!(not_triaged
        .text()?
        .contains(ResponseNotStartedCode::NotTriaged.message()));

    // Refuses steering text.
    sqlx::query(
        r#"UPDATE "SecurityCase" SET "aiVerdict" = 'Likely Malicious', "aiTriagePromptInjectionSuspected" = TRUE WHERE "_id" = $1"#,
    )
    .bind(case_id)
    .execute(&pool)
    .await?;
    let steering = common::send(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/ai-response/start"),
        &auth,
        None,
    )
    .await?;
    assert_eq!(steering.status, StatusCode::BAD_REQUEST);
    assert!(steering
        .text()?
        .contains(ResponseNotStartedCode::SteeringText.message()));

    // Refuses Inconclusive verdict.
    sqlx::query(
        r#"UPDATE "SecurityCase" SET "aiVerdict" = 'Inconclusive', "aiTriagePromptInjectionSuspected" = FALSE WHERE "_id" = $1"#,
    )
    .bind(case_id)
    .execute(&pool)
    .await?;
    let inc = common::send(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/ai-response/start"),
        &auth,
        None,
    )
    .await?;
    assert_eq!(inc.status, StatusCode::BAD_REQUEST);
    assert!(inc
        .text()?
        .contains(ResponseNotStartedCode::Inconclusive.message()));

    // Refuses highest priority (Critical).
    sqlx::query(
        r#"UPDATE "SecurityCase" SET "aiVerdict" = 'Likely Malicious', "securityCasePriorityId" = $2 WHERE "_id" = $1"#,
    )
    .bind(case_id)
    .bind(critical)
    .execute(&pool)
    .await?;
    let highest = common::send(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/ai-response/start"),
        &auth,
        None,
    )
    .await?;
    assert_eq!(highest.status, StatusCode::BAD_REQUEST);
    assert!(highest
        .text()?
        .contains(ResponseNotStartedCode::HighestPriority.message()));

    // Refuses closed case.
    sqlx::query(
        r#"UPDATE "SecurityCase" SET "securityCasePriorityId" = $2, "securityCaseStatusId" = $3 WHERE "_id" = $1"#,
    )
    .bind(case_id)
    .bind(medium)
    .bind(status_closed)
    .execute(&pool)
    .await?;
    let closed_resp = common::send(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/ai-response/start"),
        &auth,
        None,
    )
    .await?;
    assert_eq!(closed_resp.status, StatusCode::BAD_REQUEST);
    assert!(closed_resp
        .text()?
        .contains(ResponseNotStartedCode::CaseClosed.message()));

    // Valid Medium open Likely Malicious case -> succeeds, marks Working, queues SecurityCaseResponse AIRun!
    sqlx::query(r#"UPDATE "SecurityCase" SET "securityCaseStatusId" = $2 WHERE "_id" = $1"#)
        .bind(case_id)
        .bind(status_new)
        .execute(&pool)
        .await?;
    let started_resp = common::send(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/ai-response/start"),
        &auth,
        None,
    )
    .await?;
    assert_eq!(started_resp.status, StatusCode::OK);
    let resp_run_id = Uuid::parse_str(
        started_resp.json()?["runId"]
            .as_str()
            .ok_or("missing response runId")?,
    )?;
    let (ai_state, next_look): (Option<String>, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "aiResponseState", "aiNextLookAt" FROM "SecurityCase" WHERE "_id" = $1"#,
    )
    .bind(case_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(ai_state.as_deref(), Some("Working"));
    assert!(next_look.is_some());

    let run_type: String = sqlx::query_scalar(r#"SELECT "runType" FROM "AIRun" WHERE "_id" = $1"#)
        .bind(resp_run_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(run_type, "SecurityCaseResponse");

    // Second start refuses already_working.
    let dup_resp = common::send(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/ai-response/start"),
        &auth,
        None,
    )
    .await?;
    assert_eq!(dup_resp.status, StatusCode::BAD_REQUEST);
    assert!(dup_resp
        .text()?
        .contains(ResponseNotStartedCode::AlreadyWorking.message()));

    Ok(())
}

#[tokio::test]
async fn ai_response_actions_approve_and_decline_cover_take_case_step_done_rule_exception_and_rbac(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (router, _service) = build_live_router(&pool).await?;
    let (project_id, status_new, _status_closed, _critical, _high, medium) =
        seed_project(&pool, "Actions AI").await?;

    let case_worker_team = seed_team_with_permissions(
        &pool,
        project_id,
        "CaseWorkers",
        &[("ReadSecurityCase", false), ("EditSecurityCase", false)],
    )
    .await?;
    let rule_editor_team = seed_team_with_permissions(
        &pool,
        project_id,
        "RuleEditors",
        &[
            ("ReadSecurityCase", false),
            ("EditProjectDetectionRule", false),
        ],
    )
    .await?;
    let case_worker = seed_member(
        &pool,
        project_id,
        case_worker_team,
        "Case Worker",
        "worker@actions.test",
        "UTC",
        None,
    )
    .await?;
    let rule_editor = seed_member(
        &pool,
        project_id,
        rule_editor_team,
        "Rule Editor",
        "rules@actions.test",
        "UTC",
        None,
    )
    .await?;

    let worker_str = case_worker.to_string();
    let rule_str = rule_editor.to_string();
    let project_str = project_id.to_string();
    let worker_auth = common::member_headers(
        &worker_str,
        &project_str,
        "ReadSecurityCase,EditSecurityCase",
    );
    let rule_auth = common::member_headers(
        &rule_str,
        &project_str,
        "ReadSecurityCase,EditProjectDetectionRule",
    );

    let case_id = insert_case(
        &pool,
        project_id,
        status_new,
        medium,
        "SEC-30",
        "Brute force",
    )
    .await?;
    let far_future = Utc::now() + ChronoDuration::hours(2);
    sqlx::query(
        r#"UPDATE "SecurityCase" SET "aiResponseState" = 'WaitingForPeople', "aiNextLookAt" = $2, "verdict" = 'FalsePositive' WHERE "_id" = $1"#,
    )
    .bind(case_id)
    .bind(far_future)
    .execute(&pool)
    .await?;

    // 1. TakeCase approve -> sets aiTookCaseAt, Working, nudges aiNextLookAt, writes feed, Done!
    let take_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseAiAction" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "securityCaseId",
               "kind", "status", "reason", "askedAt"
           ) VALUES ($1, NOW(), NOW(), 1, $2, $3, 'TakeCase', 'Asked', 'SettingAsks', NOW())"#,
    )
    .bind(take_id)
    .bind(project_id)
    .bind(case_id)
    .execute(&pool)
    .await?;

    let ok_take = common::send(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/ai-response/actions/{take_id}/approve"),
        &worker_auth,
        None,
    )
    .await?;
    assert_eq!(ok_take.status, StatusCode::OK);

    let (took_at, state, nudged): (
        Option<chrono::DateTime<Utc>>,
        Option<String>,
        Option<chrono::DateTime<Utc>>,
    ) = sqlx::query_as(
        r#"SELECT "aiTookCaseAt", "aiResponseState", "aiNextLookAt" FROM "SecurityCase" WHERE "_id" = $1"#,
    )
    .bind(case_id)
    .fetch_one(&pool)
    .await?;
    assert!(took_at.is_some());
    assert_eq!(state.as_deref(), Some("Working"));
    assert!(nudged.is_some_and(|t| t < far_future));

    let (act_status, act_reason, act_decider): (String, String, Option<Uuid>) = sqlx::query_as(
        r#"SELECT "status", "reason", "decidedByUserId" FROM "SecurityCaseAiAction" WHERE "_id" = $1"#,
    )
    .bind(take_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(act_status, "Done");
    assert_eq!(act_reason, "Approved");
    assert_eq!(act_decider, Some(case_worker));

    // Re-approving an already decided action returns 400 ACTION_NOT_WAITING_MESSAGE.
    let dup = common::send(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/ai-response/actions/{take_id}/approve"),
        &worker_auth,
        None,
    )
    .await?;
    assert_eq!(dup.status, StatusCode::BAD_REQUEST);
    assert!(dup.text()?.contains(ACTION_NOT_WAITING_MESSAGE));

    // 2. MarkStepDone approve -> creates ticked SecurityCaseTask!
    let step_act_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseAiAction" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "securityCaseId",
               "kind", "status", "reason", "stepKey", "evidence", "askedAt"
           ) VALUES ($1, NOW(), NOW(), 1, $2, $3, 'MarkStepDone', 'Asked', 'SettingAsks',
                     'confirm:requests', '{"step":{"ruleText":"Verify nothing got through"}}'::jsonb, NOW())"#,
    )
    .bind(step_act_id)
    .bind(project_id)
    .bind(case_id)
    .execute(&pool)
    .await?;

    let ok_step = common::send(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/ai-response/actions/{step_act_id}/approve"),
        &worker_auth,
        None,
    )
    .await?;
    assert_eq!(ok_step.status, StatusCode::OK);
    let (task_title, task_done): (String, bool) = sqlx::query_as(
        r#"SELECT "title", "isDone" FROM "SecurityCaseTask"
           WHERE "securityCaseId" = $1 AND "responseStepKey" = 'confirm:requests'"#,
    )
    .bind(case_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(task_title, "Verify nothing got through");
    assert!(task_done);

    // 3. OfferRuleException: requires CreateDetectionRuleException (NOT EditSecurityCase)!
    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DetectionRule" (
               "_id", "projectId", "name", "sigmaRuleYaml",
               "isEnabled", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'SSH Rule', 'title: SSH Rule', TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let exc_act_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseAiAction" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "securityCaseId",
               "kind", "status", "reason", "detectionRuleId", "target", "evidence", "askedAt"
           ) VALUES ($1, NOW(), NOW(), 1, $2, $3, 'OfferRuleException', 'Asked', 'AlwaysAsks',
                     $4, '203.0.113.55', '{"entity":{"type":"IP Address","value":"203.0.113.55"}}'::jsonb, NOW())"#,
    )
    .bind(exc_act_id)
    .bind(project_id)
    .bind(case_id)
    .bind(rule_id)
    .execute(&pool)
    .await?;

    // CaseWorker lacks EditProjectDetectionRule -> 422 (NotAuthorizedException) and action stays Asked.
    let refused_exc = common::send(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/ai-response/actions/{exc_act_id}/approve"),
        &worker_auth,
        None,
    )
    .await?;
    assert_eq!(refused_exc.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(refused_exc.text()?.contains(
        "Accepting or dismissing a rule's exception takes a role that can edit detection rules."
    ));

    // RuleEditor has ReadSecurityCase + EditProjectDetectionRule (NO EditSecurityCase!) -> 200 & row created!
    let ok_exc = common::send(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/ai-response/actions/{exc_act_id}/approve"),
        &rule_auth,
        None,
    )
    .await?;
    assert_eq!(ok_exc.status, StatusCode::OK);
    let (exc_kind, exc_type, exc_val, exc_reason): (
        String,
        Option<String>,
        Option<String>,
        String,
    ) = sqlx::query_as(
        r#"SELECT "kind", "entityType", "value", "reason"
               FROM "DetectionRuleException"
               WHERE "projectId" = $1 AND "detectionRuleId" = $2"#,
    )
    .bind(project_id)
    .bind(rule_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(exc_kind, "Entity");
    assert_eq!(exc_type.as_deref(), Some("IP Address"));
    assert_eq!(exc_val.as_deref(), Some("203.0.113.55"));
    assert!(exc_reason.contains("Offered by OneUptime AI: SEC-30 closed as FalsePositive."));

    // OfferRuleException missing entity value -> 400 EXCEPTION_MISSING_VALUE_MESSAGE.
    let bad_exc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseAiAction" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "securityCaseId",
               "kind", "status", "reason", "askedAt"
           ) VALUES ($1, NOW(), NOW(), 1, $2, $3, 'OfferRuleException', 'Asked', 'AlwaysAsks', NOW())"#,
    )
    .bind(bad_exc_id)
    .bind(project_id)
    .bind(case_id)
    .execute(&pool)
    .await?;
    let missing_val = common::send(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/ai-response/actions/{bad_exc_id}/approve"),
        &rule_auth,
        None,
    )
    .await?;
    assert_eq!(missing_val.status, StatusCode::BAD_REQUEST);
    assert!(missing_val
        .text()?
        .contains(EXCEPTION_MISSING_VALUE_MESSAGE));

    // 4. Decline on TakeCase writes feed line & sets Declined/DeclinedByPerson; missing action is 404.
    let decline_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseAiAction" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "securityCaseId",
               "kind", "status", "reason", "askedAt"
           ) VALUES ($1, NOW(), NOW(), 1, $2, $3, 'TakeCase', 'Asked', 'SettingAsks', NOW())"#,
    )
    .bind(decline_id)
    .bind(project_id)
    .bind(case_id)
    .execute(&pool)
    .await?;

    let declined = common::send(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/ai-response/actions/{decline_id}/decline"),
        &worker_auth,
        None,
    )
    .await?;
    assert_eq!(declined.status, StatusCode::OK);
    let (dec_status, dec_reason): (String, String) =
        sqlx::query_as(r#"SELECT "status", "reason" FROM "SecurityCaseAiAction" WHERE "_id" = $1"#)
            .bind(decline_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(dec_status, "Declined");
    assert_eq!(dec_reason, "DeclinedByPerson");

    let feed_texts: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "SecurityCaseFeed" WHERE "securityCaseId" = $1"#,
    )
    .bind(case_id)
    .fetch_all(&pool)
    .await?;
    assert!(feed_texts
        .iter()
        .any(|f| f.contains("A person turned down what OneUptime AI asked.")));

    let missing_act = common::send(
        &router,
        Method::POST,
        &format!(
            "/api/security-case/{case_id}/ai-response/actions/{}/decline",
            Uuid::new_v4()
        ),
        &worker_auth,
        None,
    )
    .await?;
    assert_eq!(missing_act.status, StatusCode::NOT_FOUND);
    assert!(missing_act.text()?.contains(ACTION_NOT_FOUND_MESSAGE));

    Ok(())
}

/// What OneUptime AI asks is answered on its own case: through any other case, of the same project
/// or of another, its id finds nothing and no row changes.
#[tokio::test]
async fn what_ai_asked_on_a_case_is_answered_through_that_case_alone() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (router, _service) = build_live_router(&pool).await?;
    let (ours, our_status, _, _, _, our_priority) = seed_project(&pool, "Ours").await?;
    let (theirs, their_status, _, _, _, their_priority) = seed_project(&pool, "Theirs").await?;
    let our_case = insert_case(&pool, ours, our_status, our_priority, "SEC-1", "Ours").await?;
    let our_second_case =
        insert_case(&pool, ours, our_status, our_priority, "SEC-2", "Ours too").await?;
    let their_case = insert_case(
        &pool,
        theirs,
        their_status,
        their_priority,
        "SEC-1",
        "Theirs",
    )
    .await?;
    let member = async |project: Uuid, role: &str| -> TestResult<String> {
        let team = seed_team_with_permissions(&pool, project, role, &[(role, false)]).await?;
        let email = format!("{role}@{project}.test");
        let user = seed_member(&pool, project, team, role, &email, "UTC", None).await?;
        Ok(user.to_string())
    };
    let (our_owner, our_viewer) = (
        member(ours, "ProjectOwner").await?,
        member(ours, "Viewer").await?,
    );
    let their_owner = member(theirs, "ProjectOwner").await?;
    let (ours_id, theirs_id) = (ours.to_string(), theirs.to_string());
    let our_owner = common::user_headers(&our_owner, &ours_id);
    let our_viewer = common::member_headers(&our_viewer, &ours_id, "Viewer");
    let their_owner = common::user_headers(&their_owner, &theirs_id);

    let their_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DetectionRule" (
               "_id", "projectId", "name", "sigmaRuleYaml",
               "isEnabled", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'SSH Rule', 'title: SSH Rule', TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(their_rule)
    .bind(theirs)
    .execute(&pool)
    .await?;
    let ask = async |project: Uuid, case: Uuid, kind: &str, status: &str| -> TestResult<Uuid> {
        let action = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityCaseAiAction" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "securityCaseId",
                   "kind", "status", "reason", "stepKey", "detectionRuleId", "evidence", "askedAt"
               ) VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, 'SettingAsks', 'isolate-host', $6,
                         '{"step":{"ruleText":"Isolate the host"},
                           "entity":{"type":"IP Address","value":"203.0.113.55"}}'::jsonb, NOW())"#,
        )
        .bind(action)
        .bind(project)
        .bind(case)
        .bind(kind)
        .bind(status)
        .bind((kind == "OfferRuleException").then_some(their_rule))
        .execute(&pool)
        .await?;
        Ok(action)
    };
    let taking_theirs = ask(theirs, their_case, "TakeCase", "Asked").await?;
    let removed = ask(theirs, their_case, "TakeCase", "Asked").await?;
    sqlx::query(r#"UPDATE "SecurityCaseAiAction" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(removed)
        .execute(&pool)
        .await?;
    let taking_our_second = ask(ours, our_second_case, "TakeCase", "Asked").await?;
    let asked = [
        ("to take their case", taking_theirs),
        (
            "to mark their step done",
            ask(theirs, their_case, "MarkStepDone", "Asked").await?,
        ),
        (
            "for an exception to their rule",
            ask(theirs, their_case, "OfferRuleException", "Asked").await?,
        ),
        (
            "and was told no by them",
            ask(theirs, their_case, "MarkStepDone", "Declined").await?,
        ),
        ("them and was removed", removed),
        ("to take our second case", taking_our_second),
    ];

    // Every row an answer may write, of both projects.
    let stored = async || -> TestResult<Vec<Value>> {
        let mut rows = Vec::new();
        for table in [
            "SecurityCase",
            "SecurityCaseAiAction",
            "SecurityCaseFeed",
            "SecurityCaseTask",
            "DetectionRuleException",
        ] {
            let of_table = format!(r#"SELECT to_jsonb(r) FROM "{table}" r ORDER BY r."_id""#);
            let of_table = sqlx::query_scalar(sqlx::AssertSqlSafe(of_table));
            rows.extend(of_table.fetch_all(&pool).await?);
        }
        Ok(rows)
    };
    let answer = async |headers: &[(&str, &str)], case: Uuid, action: Uuid, answer: &str| {
        let path = format!("/api/security-case/{case}/ai-response/actions/{action}/{answer}");
        common::send(&router, Method::POST, &path, headers, None).await
    };
    let before = stored().await?;
    for (what, action) in asked {
        for decision in ["approve", "decline"] {
            let refused = answer(&our_owner, our_case, action, decision).await?;
            let said = refused.text()?;
            assert_eq!(
                refused.status,
                StatusCode::NOT_FOUND,
                "{decision} what asked {what}: {said}"
            );
            assert!(said.contains(ACTION_NOT_FOUND_MESSAGE), "{said}");
            // Nor does a viewer answer anything, or anybody through a case they do not see.
            let refused = answer(&our_viewer, our_case, action, decision).await?;
            assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
            let refused = answer(&our_owner, their_case, action, decision).await?;
            assert_eq!(refused.status, StatusCode::NOT_FOUND);
            assert_eq!(stored().await?, before, "{decision} what asked {what}");
        }
    }

    // On the case each was asked on, it is there to answer.
    for (headers, case, action) in [
        (&their_owner, their_case, taking_theirs),
        (&our_owner, our_second_case, taking_our_second),
    ] {
        let approved = answer(headers, case, action, "approve").await?;
        assert_eq!(approved.status, StatusCode::OK, "{}", approved.text()?);
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// 5. SecurityCases:SendNotification remaining 5 gaps (StepRegressed, aiHoldEnded,
//    Approval email evidence, Slack & Teams DM buttons + WorkspaceLiveMessage,
//    Critical Browser Web Push tag + requireInteraction decrypted via RFC 8291)
// ---------------------------------------------------------------------------------------

#[derive(Default)]
struct MockDeliverySink {
    slack_posts: Mutex<Vec<Value>>,
    web_push_ciphertexts: Mutex<Vec<Vec<u8>>>,
}

async fn start_mock_delivery_server() -> TestResult<(String, Arc<MockDeliverySink>)> {
    let sink = Arc::new(MockDeliverySink::default());
    let app = Router::new()
        .route(
            "/slack/chat.postMessage",
            post(
                |AxumState(sink): AxumState<Arc<MockDeliverySink>>, Json(body): Json<Value>| async move {
                    sink.slack_posts.lock().push(body);
                    Json(json!({ "ok": true, "channel": "D_APPROVER_1", "ts": "1734500000.000100" }))
                },
            ),
        )
        .route(
            "/webpush/sub",
            post(
                |AxumState(sink): AxumState<Arc<MockDeliverySink>>, body: Bytes| async move {
                    sink.web_push_ciphertexts.lock().push(body.to_vec());
                    StatusCode::CREATED
                },
            ),
        )
        .with_state(Arc::clone(&sink));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(axum::serve(listener, app).into_future());
    Ok((format!("http://{addr}"), sink))
}

#[tokio::test]
async fn send_notification_covers_step_regressed_ai_hold_ended_approval_evidence_dms_and_web_push(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (mock_base, sink) = start_mock_delivery_server().await?;
    let microsoft = FakeMicrosoft::start().await?;
    let vapid = generate_vapid_key_pair()?;

    let mailbox = Arc::new(Mailbox::default());
    let signing_key = "test-approval-signing-key-0123456789";

    // Build real LiveWorkspaceMessaging wired with ApprovalSigningKey so render_playbook_approval
    // produces signed Slack Block Kit & Teams Adaptive Card approval DMs + email evidence!
    let base_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    let slack_client = SlackClient::new(format!("{mock_base}/slack"), false);
    let teams_client = microsoft.client();
    let live_ws = Arc::new(
        LiveWorkspaceMessaging::new(
            pool.clone(),
            Arc::clone(&base_service),
            "https://oneuptime.example.com",
        )
        .with_approval_signing_key(ApprovalSigningKey::known(signing_key))
        .with_slack_client(slack_client.clone())
        .with_teams_client(teams_client.clone()),
    );
    let service = build_hooked_service(&pool)?;
    let mail = build_mail_service(Arc::clone(&service), Arc::clone(&mailbox));

    let mut settings = vec![
        ("ENCRYPTION_SECRET", SECRET),
        ("HOST", "oneuptime.example.com"),
        ("HTTP_PROTOCOL", "https"),
        ("VAPID_PUBLIC_KEY", vapid.public_key.as_str()),
        ("VAPID_PRIVATE_KEY", vapid.private_key.as_str()),
    ];
    settings.extend(FakeMicrosoft::settings());
    let env = EnvSource::from_pairs(settings);
    let deps = build_deps(
        &pool,
        Arc::clone(&service),
        Arc::clone(&mail),
        Arc::clone(&live_ws) as Arc<dyn WorkspaceMessaging>,
        env.clone(),
    );

    let dispatcher = ChannelDispatcher::from_executor_deps(&deps)
        .with_slack_client(slack_client)
        .with_teams_client(teams_client)
        .with_web_push_allowlist_enforced(false);
    let user_notifications = UserNotificationService::new(dispatcher);

    let (project_id, status_new, _status_closed, critical, high, _medium) =
        seed_project(&pool, "Notify Corp").await?;
    let team =
        seed_team_with_permissions(&pool, project_id, "SOC", &[("SecurityAdmin", false)]).await?;
    let berlin_user = seed_member(
        &pool,
        project_id,
        team,
        "Berlin Analyst",
        "berlin@notify.test",
        "Europe/Berlin",
        Some("24-hour"),
    )
    .await?;
    let _ny_user = seed_member(
        &pool,
        project_id,
        team,
        "NY Analyst",
        "ny@notify.test",
        "America/New_York",
        Some("12-hour"),
    )
    .await?;

    // ----- A. StepRegressed: per-recipient timezone & 12h/24h clock + Red500 feed line -----
    let reg_case = insert_case(
        &pool,
        project_id,
        status_new,
        high,
        "SEC-40",
        "Block regressed",
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStepCheck" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "securityCaseId",
               "stepKey", "state", "evidence", "checkedAt", "stateSince"
           ) VALUES (
               $1, NOW(), NOW(), 1, $2, $3, 'contain:block-ip:35.205.11.131', 'Regressed',
               '{"sentence":{"template":"{{address}} got through again {{time}}: the block is not holding.","values":{"address":"35.205.11.131"},"times":{"time":"2026-12-16T10:15:00Z"}},"facts":[],"links":[],"data":{}}'::jsonb,
               NOW(), NOW()
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(reg_case)
    .execute(&pool)
    .await?;

    let reg_job = step_regressed_job(
        project_id,
        reg_case,
        "contain:block-ip:35.205.11.131",
        "Block 35.205.11.131",
    );
    let reg_run =
        run_job_with_notifications(&deps, user_notifications.clone(), &reg_job.payload["data"])
            .await
            .map_err(|e| format!("StepRegressed failed: {e}"))?;
    assert_eq!(reg_run.notified.len(), 2);

    let reg_mail = mailbox.take();
    let berlin_msg = reg_mail
        .iter()
        .find(|m| m.to == "berlin@notify.test")
        .ok_or("missing berlin email")?;
    let ny_msg = reg_mail
        .iter()
        .find(|m| m.to == "ny@notify.test")
        .ok_or("missing ny email")?;
    assert!(berlin_msg.html.contains(
        "35.205.11.131 got through again on Dec 16, 2026 at 11:15 CET: the block is not holding."
    ));
    assert!(ny_msg.html.contains(
        "35.205.11.131 got through again on Dec 16, 2026 at 5:15 AM EST: the block is not holding."
    ));

    // ----- B. AI Hold Ended: Resolved (silent email, summary channel post), TakenByPerson, NeedsApproval -----
    let rec_channels = Arc::new(RecordingChannels::default());
    let hold_deps = build_deps(
        &pool,
        Arc::clone(&service),
        Arc::clone(&mail),
        Arc::clone(&rec_channels) as Arc<dyn WorkspaceMessaging>,
        env.clone(),
    );
    let resolved_case = insert_case(
        &pool,
        project_id,
        status_new,
        high,
        "SEC-41",
        "Contained by AI",
    )
    .await?;
    let t0 = Utc
        .with_ymd_and_hms(2026, 12, 16, 10, 0, 0)
        .single()
        .unwrap_or_default();
    sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "createdAt" = $2, "containedAt" = $3, "aiTookCaseAt" = $2,
               "aiHoldOutcome" = 'Resolved', "aiHoldEndedAt" = $3
           WHERE "_id" = $1"#,
    )
    .bind(resolved_case)
    .bind(t0)
    .bind(t0 + ChronoDuration::seconds(112))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityBlock" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "securityCaseId",
               "value", "indicatorType", "action", "state", "expiresAt", "reason"
           ) VALUES ($1, $2, $2, 1, $3, $4, '35.205.11.131', 'IP', 'Block', 'Active', $5, 'AI block')"#,
    )
    .bind(Uuid::new_v4())
    .bind(t0)
    .bind(project_id)
    .bind(resolved_case)
    .bind(t0 + ChronoDuration::hours(24))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStepCheck" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "securityCaseId",
               "stepKey", "state", "evidence", "checkedAt", "stateSince"
           ) VALUES ($1, NOW(), NOW(), 1, $2, $3, 'confirm:requests', 'Verified', '{}'::jsonb, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(resolved_case)
    .execute(&pool)
    .await?;

    let resolved_run = run_job_with_notifications(
        &hold_deps,
        user_notifications.clone(),
        &json!({
            "kind": "PriorityReached",
            "projectId": project_id.to_string(),
            "securityCaseId": resolved_case.to_string()
        }),
    )
    .await
    .map_err(|e| format!("Resolved hold failed: {e}"))?;
    assert!(resolved_run.notified.is_empty());
    assert!(mailbox.take().is_empty());
    let posts = rec_channels.take();
    assert_eq!(posts.len(), 1);
    assert!(posts[0].markdown.contains(&format!(
        "OneUptime AI contained SEC-41 in 1m{NBSP}52s, so nobody was alerted."
    )));
    assert!(posts[0]
        .markdown
        .contains("Nothing reached the app: OneUptime saw every request turned away."));

    // NeedsApproval hold ended -> emails watchers with Why now + Already done, posts with [PriorityReached, Ai].
    let needs_case = insert_case(
        &pool,
        project_id,
        status_new,
        high,
        "SEC-42",
        "Needs AI approval",
    )
    .await?;
    sqlx::query(
        r#"UPDATE "SecurityCase" SET "aiHoldOutcome" = 'NeedsApproval', "aiHoldEndedAt" = NOW() WHERE "_id" = $1"#,
    )
    .bind(needs_case)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCaseAiAction" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "securityCaseId",
               "kind", "status", "reason", "target"
           ) VALUES
             ($1, NOW(), NOW(), 1, $3, $4, 'TakeCase', 'Done', 'OnItsOwn', NULL),
             ($2, NOW(), NOW(), 1, $3, $4, 'BlockAddress', 'Asked', 'SettingAsks', '203.0.113.5')"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(needs_case)
    .execute(&pool)
    .await?;

    let needs_run = run_job_with_notifications(
        &hold_deps,
        user_notifications.clone(),
        &json!({
            "kind": "PriorityReached",
            "projectId": project_id.to_string(),
            "securityCaseId": needs_case.to_string()
        }),
    )
    .await
    .map_err(|e| format!("NeedsApproval hold failed: {e}"))?;
    assert_eq!(needs_run.notified.len(), 2);
    let needs_mail = mailbox.take();
    assert!(needs_mail[0]
        .html
        .contains("OneUptime AI responded first and is waiting for approval to block 203.0.113.5 for 24 hours."));
    assert!(needs_mail[0].html.contains("Took the case."));
    let needs_posts = rec_channels.take();
    assert_eq!(needs_posts.len(), 1);
    assert_eq!(
        needs_posts[0].update_kinds,
        Some(vec![
            WorkspaceUpdateKind::PriorityReached,
            WorkspaceUpdateKind::Ai
        ])
    );

    // ----- C. ApprovalRequested: email evidence + Slack & Teams DM buttons + WorkspaceLiveMessage -----
    let approval_case = insert_case(
        &pool,
        project_id,
        status_new,
        high,
        "SEC-43",
        "Approve block",
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityDetection" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "securityCaseId",
               "title", "severity", "source", "fingerprint", "ruleName", "matchedEvents"
           ) VALUES (
               $1, NOW(), NOW(), 1, $2, $3, 'SQLi Probe', 'High', 'Detection Rule', 'fp-sqli-1',
               'SQLi Probe', '{"outcomes":{"Rejected":42,"Reached App":3,"Reached Database":2}}'::jsonb
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(approval_case)
    .execute(&pool)
    .await?;

    let run_id = Uuid::new_v4();
    let steps_json = json!([
        {
            "id": "step-block",
            "action": "Block Address",
            "requiresApproval": true,
            "config": { "duration": "24h" }
        }
    ]);
    let results_json = json!([
        {
            "stepId": "step-block",
            "status": "Waiting for Approval",
            "targets": [
                { "value": "203.0.113.5", "state": "Proposed", "reason": "Threat Intel" },
                { "value": "10.0.0.1", "state": "Protected", "protectedBy": "10.0.0.0/8" }
            ]
        }
    ]);
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybookRun" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "securityCaseId",
               "playbookName", "trigger", "status", "steps", "stepResults", "currentStepIndex"
           ) VALUES (
               $1, NOW(), NOW(), 1, $2, $3, 'Block Attacker', 'OneUptime AI',
               'Waiting for Approval', $4, $5, 0
           )"#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind(approval_case)
    .bind(&steps_json)
    .bind(&results_json)
    .execute(&pool)
    .await?;

    // Wire Slack + Teams workspace tokens and user accounts for berlin_user.
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "workspaceType",
               "workspaceProjectId", "authToken", "miscData"
           ) VALUES
             ($1, NOW(), NOW(), 1, $3, 'Slack', 'T_WORKSPACE', 'xoxb-test-token', '{}'::jsonb),
             ($2, NOW(), NOW(), 1, $3, 'MicrosoftTeams', 'tenant-1', 'teams-bot-token', $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!({ "serviceUrl": microsoft.address() }))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "UserSlack" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "userId",
               "slackUserId", "isVerified"
           ) VALUES ($1, NOW(), NOW(), 1, $2, $3, 'U_BERLIN', TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(berlin_user)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "UserMicrosoftTeams" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "userId",
               "microsoftTeamsUserId", "isVerified"
           ) VALUES ($1, NOW(), NOW(), 1, $2, $3, 'teams-conv-berlin', TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(berlin_user)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"DELETE FROM "UserNotificationSetting"
           WHERE "projectId" = $1 AND "userId" = $2 AND "eventType" = $3"#,
    )
    .bind(project_id)
    .bind(berlin_user)
    .bind(EVENT_SECURITY_PLAYBOOK_APPROVAL)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "userId", "eventType",
               "alertByEmail", "alertBySMS", "alertByCall", "alertByPush", "alertByWhatsApp",
               "alertByTelegram", "alertByWebhook", "alertBySlack", "alertByMicrosoftTeams",
               "alertByMattermost", "alertByCustomChannel"
           ) VALUES (
               $1, NOW(), NOW(), 1, $2, $3, $4,
               TRUE, FALSE, FALSE, FALSE, FALSE, FALSE, FALSE, TRUE, TRUE, FALSE, FALSE
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(berlin_user)
    .bind(EVENT_SECURITY_PLAYBOOK_APPROVAL)
    .execute(&pool)
    .await?;

    let app_run = run_job_with_notifications(
        &deps,
        user_notifications.clone(),
        &json!({
            "kind": "ApprovalRequested",
            "projectId": project_id.to_string(),
            "securityCaseId": approval_case.to_string(),
            "runId": run_id.to_string()
        }),
    )
    .await
    .map_err(|e| format!("ApprovalRequested failed: {e}"))?;
    assert_eq!(app_run.notified.len(), 2);

    // Verify email evidence rows!
    let app_mail = mailbox.take();
    assert!(app_mail[0].html.contains("Block the address"));
    assert!(app_mail[0]
        .html
        .contains("203.0.113.5: known to threat intel"));
    assert!(app_mail[0]
        .html
        .contains("10.0.0.1: matches 10.0.0.0/8 on your protected list"));
    assert!(app_mail[0].html.contains("47 requests behind the case"));
    assert!(app_mail[0].html.contains("Reached the app: 3"));
    assert!(app_mail[0].html.contains("Reached the database: 2"));
    assert!(app_mail[0]
        .html
        .contains("Nothing it acts on is on your protected list."));
    assert!(app_mail[0]
        .html
        .contains("Can be undone: each one, with Lift the block on the address on the case."));

    // Verify Slack DM carried signed Approve & Reject buttons!
    let slack_posts = sink.slack_posts.lock().clone();
    assert_eq!(slack_posts.len(), 1);
    let slack_buttons: Vec<&Value> = slack_posts[0]["blocks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|b| b["type"] == "actions")
        .flat_map(|b| b["elements"].as_array().into_iter().flatten())
        .collect();
    let approve_btn = slack_buttons
        .iter()
        .find(|el| el["action_id"] == APPROVE)
        .ok_or("missing Approve button in Slack DM")?;
    assert!(slack_buttons.iter().any(|el| el["action_id"] == REJECT));
    let signed_val = approve_btn["value"]
        .as_str()
        .ok_or("missing signed value")?;
    let round = read_value(signed_val, signing_key).ok_or("invalid approval button signature")?;
    assert_eq!(round.run_id, run_id);
    assert_eq!(round.security_case_id, approval_case);

    // Verify Microsoft Teams DM carried signed Approve & Reject Adaptive Card actions!
    let chat = "a:chat-with-teams-conv-berlin";
    let teams_posts = microsoft.posted_in(chat);
    assert_eq!(teams_posts.len(), 1);
    let card_actions = teams_posts[0]["attachments"][0]["content"]["actions"]
        .as_array()
        .ok_or("missing Teams Adaptive Card actions")?;
    assert!(card_actions.iter().any(|a| a["data"]["action"] == APPROVE));
    assert!(card_actions.iter().any(|a| a["data"]["action"] == REJECT));

    // Verify BOTH Slack & Teams DMs were persisted in WorkspaceLiveMessage for refresh!
    let kept_rows: Vec<(String, String, String, String)> = sqlx::query_as(
        r#"SELECT "workspaceType", "destinationType", "channelId", "messageId"
           FROM "WorkspaceLiveMessage"
           WHERE "projectId" = $1 AND "messageKey" = $2
           ORDER BY "workspaceType" ASC"#,
    )
    .bind(project_id)
    .bind(format!(
        "SecurityPlaybookApproval:{}:0",
        run_id.to_string().to_lowercase()
    ))
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        kept_rows,
        vec![
            (
                "MicrosoftTeams".to_owned(),
                "Chat".to_owned(),
                chat.to_owned(),
                "activity-2".to_owned()
            ),
            (
                "Slack".to_owned(),
                "Channel".to_owned(),
                "D_APPROVER_1".to_owned(),
                "1734500000.000100".to_owned()
            ),
        ]
    );

    // ----- D. Browser Web Push: Critical stays on screen (`requireInteraction: true`) & `tag` -----
    let device_keys = UnifiedPushDeviceKeys::generate()?;
    let browser_sub = json!({
        "endpoint": format!("{mock_base}/webpush/sub"),
        "keys": {
            "p256dh": device_keys.p256dh,
            "auth": device_keys.auth,
        }
    })
    .to_string();
    sqlx::query(
        r#"INSERT INTO "UserPush" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "userId",
               "deviceToken", "deviceType", "deviceName", "isVerified"
           ) VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, 'Web', 'Chrome', TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(berlin_user)
    .bind(&browser_sub)
    .execute(&pool)
    .await?;

    // Ensure push enabled for PriorityReached and TaskAssigned for berlin_user.
    for ev in [
        EVENT_SECURITY_CASE_OPENED,
        EVENT_SECURITY_CASE_TASK_ASSIGNED,
    ] {
        sqlx::query(
            r#"DELETE FROM "UserNotificationSetting"
               WHERE "projectId" = $1 AND "userId" = $2 AND "eventType" = $3"#,
        )
        .bind(project_id)
        .bind(berlin_user)
        .bind(ev)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserNotificationSetting" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "userId", "eventType",
                   "alertByEmail", "alertBySMS", "alertByCall", "alertByPush", "alertByWhatsApp",
                   "alertByTelegram", "alertByWebhook", "alertBySlack", "alertByMicrosoftTeams",
                   "alertByMattermost", "alertByCustomChannel"
               ) VALUES (
                   $1, NOW(), NOW(), 1, $2, $3, $4,
                   TRUE, FALSE, FALSE, TRUE, FALSE, FALSE, FALSE, FALSE, FALSE, FALSE, FALSE
               )"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(berlin_user)
        .bind(ev)
        .execute(&pool)
        .await?;
    }

    let crit_case = insert_case(
        &pool,
        project_id,
        status_new,
        critical,
        "SEC-44",
        "Critical RCE",
    )
    .await?;
    run_job_with_notifications(
        &deps,
        user_notifications.clone(),
        &json!({
            "kind": "PriorityReached",
            "projectId": project_id.to_string(),
            "securityCaseId": crit_case.to_string()
        }),
    )
    .await
    .map_err(|e| format!("Critical push failed: {e}"))?;

    // Also send a TaskAssigned notification on the same case -> requireInteraction MUST be false,
    // and tag MUST still be `security-case-{crit_case}` so it replaces the case's earlier push!
    let task_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseTask" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "securityCaseId",
               "title", "assignedToUserId", "isDone"
           ) VALUES ($1, NOW(), NOW(), 1, $2, $3, 'Review logs', $4, FALSE)"#,
    )
    .bind(task_id)
    .bind(project_id)
    .bind(crit_case)
    .bind(berlin_user)
    .execute(&pool)
    .await?;

    run_job_with_notifications(
        &deps,
        user_notifications,
        &json!({
            "kind": "TaskAssigned",
            "projectId": project_id.to_string(),
            "securityCaseId": crit_case.to_string(),
            "taskId": task_id.to_string(),
            "userId": berlin_user.to_string()
        }),
    )
    .await
    .map_err(|e| format!("TaskAssigned push failed: {e}"))?;

    let pushes = sink.web_push_ciphertexts.lock().clone();
    assert_eq!(pushes.len(), 2);

    let first_plain = device_keys.decrypt_rfc8291_aes128gcm(&pushes[0])?;
    let first_json: Value = serde_json::from_slice(&first_plain)?;
    assert_eq!(first_json["tag"], format!("security-case-{crit_case}"));
    assert_eq!(first_json["requireInteraction"], Value::Bool(true));
    assert_eq!(first_json["data"]["type"], "security-case-opened");
    assert_eq!(first_json["data"]["entityType"], "security-case");
    assert_eq!(first_json["data"]["entityId"], crit_case.to_string());

    let second_plain = device_keys.decrypt_rfc8291_aes128gcm(&pushes[1])?;
    let second_json: Value = serde_json::from_slice(&second_plain)?;
    assert_eq!(second_json["tag"], format!("security-case-{crit_case}"));
    assert_eq!(second_json["requireInteraction"], Value::Bool(false));
    assert_eq!(second_json["data"]["type"], "security-case-task-assigned");

    Ok(())
}

// ---------------------------------------------------------------------------------------
// 6. SecurityCases:SendNotification asks each approver in the language of their account
// ---------------------------------------------------------------------------------------

/// What the chats were sent: the path and the body.
type Sent = Arc<Mutex<Vec<(String, Value)>>>;

/// Slack, the Bot Framework and its sign-in. Slack keeps a message to `U_ADA` in `D_ADA`, and the
/// bot's chat with somebody in Microsoft Teams is called as they are.
async fn start_chats() -> TestResult<(String, Sent)> {
    let sent = Sent::default();
    let record = Arc::clone(&sent);
    let app = Router::new().fallback(move |uri: axum::http::Uri, body: Bytes| {
        let record = Arc::clone(&record);
        async move {
            let body = serde_json::from_slice::<Value>(&body).unwrap_or_default();
            let channel = body["channel"].as_str().unwrap_or_default();
            let member = body["members"][0]["id"].as_str();
            let answer = json!({
                "ok": true,
                "channel": channel.replacen("U_", "D_", 1),
                "ts": "1734500000.000100",
                "channels": [{ "id": "C_SECOPS", "name": "secops" }],
                "id": member.unwrap_or("activity-1"),
                "access_token": "bot",
                "expires_in": 3600
            });
            record.lock().push((uri.path().to_owned(), body));
            Json(answer)
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(axum::serve(listener, app).into_future());
    Ok((base, sent))
}

/// The one message sent to `path` for the Slack channel `channel`, or for none in Microsoft Teams.
fn message_to(sent: &Sent, path: &str, channel: Option<&str>) -> TestResult<Value> {
    let found: Vec<Value> = sent
        .lock()
        .iter()
        .filter(|(at, body)| at == path && body["channel"].as_str() == channel)
        .map(|(_, body)| body.clone())
        .collect();
    match found.as_slice() {
        [message] => Ok(message.clone()),
        others => Err(format!("{} messages to {path} {channel:?}", others.len()).into()),
    }
}

/// The titles of a Slack message's buttons.
fn button_titles(message: &Value) -> Vec<String> {
    message["blocks"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|block| block["elements"].as_array().into_iter().flatten())
        .filter_map(|element| element["text"]["text"].as_str().map(str::to_owned))
        .collect()
}

/// A member who may approve, reads OneUptime in `language` and is told by email and by a direct
/// message in Slack (`U_ADA`) and in Microsoft Teams (`chat-ada`).
async fn seed_approver(
    pool: &PgPool,
    project_id: Uuid,
    team: Uuid,
    name: &str,
    language: Option<&str>,
) -> TestResult<Uuid> {
    let user = seed_member(
        pool,
        project_id,
        team,
        name,
        &format!("{}@example.com", name.to_lowercase()),
        "UTC",
        None,
    )
    .await?;
    sqlx::query(r#"UPDATE "User" SET "language" = $2 WHERE "_id" = $1"#)
        .bind(user)
        .bind(language)
        .execute(pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "UserSlack" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "userId",
               "slackUserId", "isVerified"
           ) VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user)
    .bind(format!("U_{}", name.to_uppercase()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserMicrosoftTeams" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "userId",
               "microsoftTeamsUserId", "isVerified"
           ) VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user)
    .bind(format!("chat-{}", name.to_lowercase()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "userId", "eventType",
               "alertByEmail", "alertBySMS", "alertByCall", "alertByPush", "alertByWhatsApp",
               "alertByTelegram", "alertByWebhook", "alertBySlack", "alertByMicrosoftTeams",
               "alertByMattermost", "alertByCustomChannel"
           ) VALUES (
               $1, NOW(), NOW(), 1, $2, $3, $4,
               TRUE, FALSE, FALSE, FALSE, FALSE, FALSE, FALSE, TRUE, TRUE, FALSE, FALSE
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user)
    .bind(EVENT_SECURITY_PLAYBOOK_APPROVAL)
    .execute(pool)
    .await?;
    Ok(user)
}

/// #18113: each approver is asked in the language of their account, and every copy stays in the
/// language it was sent in once somebody has decided. The email and the channel stay in English.
#[tokio::test]
async fn each_approver_is_asked_in_their_own_language_and_their_copy_stays_in_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (base, sent) = start_chats().await?;
    let mailbox = Arc::new(Mailbox::default());
    let service = build_hooked_service(&pool)?;
    let mail = build_mail_service(Arc::clone(&service), Arc::clone(&mailbox));
    let slack = SlackClient::new(format!("{base}/slack"), false);
    let mut teams = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    teams.sign_in_origin_override = Some(base.clone());
    let chats = Arc::new(
        LiveWorkspaceMessaging::new(
            pool.clone(),
            Arc::clone(&service),
            "https://oneuptime.example.com",
        )
        .with_approval_signing_key(ApprovalSigningKey::known("approvals-in-many-languages"))
        .with_slack_client(slack.clone())
        .with_teams_client(teams.clone())
        .with_teams_app(TeamsAppCredentials {
            client_id: Some("bot-1".to_owned()),
            client_secret: Some("bot-secret".to_owned()),
            tenant_id: None,
        }),
    );
    let deps = build_deps(
        &pool,
        Arc::clone(&service),
        mail,
        Arc::clone(&chats) as Arc<dyn WorkspaceMessaging>,
        EnvSource::from_pairs([
            ("ENCRYPTION_SECRET", SECRET),
            ("HOST", "oneuptime.example.com"),
            ("HTTP_PROTOCOL", "https"),
            ("MICROSOFT_TEAMS_APP_CLIENT_ID", "bot-1"),
            ("MICROSOFT_TEAMS_APP_CLIENT_SECRET", "bot-secret"),
        ]),
    );
    let notifications = UserNotificationService::new(
        ChannelDispatcher::from_executor_deps(&deps)
            .with_slack_client(slack)
            .with_teams_client(teams),
    );

    let (project_id, status_new, _closed, _critical, high, _medium) =
        seed_project(&pool, "Approvals Corp").await?;
    let team =
        seed_team_with_permissions(&pool, project_id, "SOC", &[("SecurityAdmin", false)]).await?;
    seed_approver(&pool, project_id, team, "Ada", Some("de")).await?;
    let kenji = seed_approver(&pool, project_id, team, "Kenji", Some("ja")).await?;
    seed_approver(&pool, project_id, team, "Vic", None).await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "workspaceType",
               "workspaceProjectId", "authToken", "miscData"
           ) VALUES
             ($1, NOW(), NOW(), 1, $3, 'Slack', 'T_WORKSPACE', 'xoxb-token', '{"botUserId":"U_BOT"}'::jsonb),
             ($2, NOW(), NOW(), 1, $3, 'MicrosoftTeams', 'tenant-1', 'teams-token', $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!({ "botId": "bot-1", "serviceUrl": format!("{base}/teams") }))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationRule" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "name", "eventType",
               "workspaceType", "notificationRule"
           ) VALUES ($1, NOW(), NOW(), 1, $2, 'Approvals', 'Security Case', 'Slack', $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!({ "shouldPostToExistingChannel": true, "existingChannelNames": "secops" }))
    .execute(&pool)
    .await?;

    let case = insert_case(
        &pool,
        project_id,
        status_new,
        high,
        "SEC-50",
        "Credential stuffing",
    )
    .await?;
    let run_id = Uuid::new_v4();
    let step = |status: &str, approval: Option<Value>| {
        json!([{
            "stepId": "suspend",
            "action": "Suspend Okta User",
            "status": status,
            "approval": approval,
            "targets": [
                { "value": "alice@example.com", "reason": "Grouped On", "state": "Proposed" },
                { "value": "bob@example.com", "reason": "Threat Intel", "state": "Proposed" },
                { "value": "ceo@example.com", "reason": "Grouped On", "state": "Protected" }
            ]
        }])
    };
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybookRun" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "securityCaseId",
               "playbookName", "trigger", "status", "steps", "stepResults", "currentStepIndex"
           ) VALUES (
               $1, NOW(), NOW(), 1, $2, $3, 'Contain account takeover', 'Case Opened',
               'Waiting for Approval', $4, $5, 0
           )"#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind(case)
    .bind(json!([{
        "id": "suspend", "action": "Suspend Okta User", "requiresApproval": true, "config": {}
    }]))
    .bind(step("Waiting for Approval", None))
    .execute(&pool)
    .await?;

    let run = run_job_with_notifications(
        &deps,
        notifications,
        &json!({
            "kind": "ApprovalRequested",
            "projectId": project_id.to_string(),
            "securityCaseId": case.to_string(),
            "runId": run_id.to_string()
        }),
    )
    .await?;
    assert_eq!(run.notified.len(), 3);

    // Each is asked in their own language: what the step does, to what and why, and the buttons.
    const POST: &str = "/slack/chat.postMessage";
    let english = [
        "Approval needed on",
        "Suspend the user in Okta",
        "`alice@example.com`: the case is grouped on it",
        "`bob@example.com`: known to threat intel",
        "`ceo@example.com`: on your protected list, so it is never acted on",
    ];
    for (channel, notification, says, buttons) in [
        (
            "U_ADA",
            "Genehmigung nötig für SEC-50: Credential stuffing",
            [
                "Genehmigung nötig für",
                "Benutzer in Okta sperren",
                "`alice@example.com`: der Fall ist danach gruppiert",
                "`bob@example.com`: Threat Intel bekannt",
                "`ceo@example.com`: auf Ihrer Liste geschützter Entitäten, daher wird nie darauf eingewirkt",
            ],
            ["Genehmigen", "Teilweise genehmigen…", "Ablehnen", "Fall öffnen"],
        ),
        (
            "U_KENJI",
            "SEC-50 で承認が必要です：Credential stuffing",
            [
                "で承認が必要です",
                "Okta でユーザーを一時停止",
                "`alice@example.com`：ケースはこの値でグループ化されています",
                "`bob@example.com`：",
                "`ceo@example.com`：",
            ],
            ["承認", "一部を承認…", "拒否", "ケースを開く"],
        ),
        (
            "U_VIC",
            "Approval needed on SEC-50: Credential stuffing",
            english,
            ["Approve", "Approve Some…", "Reject", "Open Case"],
        ),
        (
            "C_SECOPS",
            "Approval needed on SEC-50: Credential stuffing",
            english,
            ["Approve", "Approve Some…", "Reject", "Open Case"],
        ),
    ] {
        let message = message_to(&sent, POST, Some(channel))?;
        let text = message["text"].as_str().unwrap_or_default();
        assert!(text.ends_with(notification), "{text}");
        assert_eq!(button_titles(&message), buttons);
        let message = message.to_string();
        for words in says {
            assert!(message.contains(words), "{words:?} in {message}");
        }
    }
    let ada_in_teams = "/teams/v3/conversations/chat-ada/activities";
    let card = message_to(&sent, ada_in_teams, None)?.to_string();
    for words in [
        "Genehmigung nötig für",
        "Benutzer in Okta sperren",
        "der Fall ist danach gruppiert",
        "Teilweise genehmigen…",
    ] {
        assert!(card.contains(words), "{words:?} in {card}");
    }
    let mails = mailbox.take();
    assert_eq!(mails.len(), 3);
    for mail in &mails {
        assert!(
            mail.html.contains("Suspend the user in Okta"),
            "{}",
            mail.to
        );
        assert!(
            !mail.html.contains("Benutzer in Okta sperren"),
            "{}",
            mail.to
        );
    }
    let kept: Vec<(String, Option<String>)> = sqlx::query_as(
        r#"SELECT "channelId", "messageData"->>'language' FROM "WorkspaceLiveMessage"
           WHERE "projectId" = $1 AND "messageData"->>'directMessageUserId' IS NOT NULL
           ORDER BY "channelId" COLLATE "C""#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    let kept: Vec<(&str, Option<&str>)> = kept
        .iter()
        .map(|(channel, language)| (channel.as_str(), language.as_deref()))
        .collect();
    assert_eq!(
        kept,
        [
            ("D_ADA", Some("de")),
            ("D_KENJI", Some("ja")),
            ("D_VIC", Some("en")),
            ("chat-ada", Some("de")),
            ("chat-kenji", Some("ja")),
            ("chat-vic", Some("en")),
        ]
    );

    // Kenji approves: every copy says so in the language it was sent in, and asks nobody more.
    sqlx::query(
        r#"UPDATE "SecurityPlaybookRun" SET "status" = 'Queued', "stepResults" = $2
           WHERE "_id" = $1"#,
    )
    .bind(run_id)
    .bind(step(
        "Pending",
        Some(json!({
            "decision": "Approved",
            "decidedByUserId": kenji.to_string(),
            "decidedAt": "2026-12-18T10:00:00.000Z"
        })),
    ))
    .execute(&pool)
    .await?;
    sent.lock().clear();
    chats
        .refresh_playbook_approvals(&project_id.to_string(), &run_id.to_string())
        .await;
    const UPDATE: &str = "/slack/chat.update";
    for (channel, notification, action, button) in [
        (
            "D_ADA",
            "Von Kenji um 10:00 UTC genehmigt Läuft jetzt.",
            "Benutzer in Okta sperren",
            "Fall öffnen",
        ),
        (
            "D_KENJI",
            "Kenji が 10:00 UTC に承認 実行中です。",
            "Okta でユーザーを一時停止",
            "ケースを開く",
        ),
        (
            "D_VIC",
            "Approved by Kenji at 10:00 UTC Running now.",
            "Suspend the user in Okta",
            "Open Case",
        ),
        (
            "C_SECOPS",
            "Approved by Kenji at 10:00 UTC Running now.",
            "Suspend the user in Okta",
            "Open Case",
        ),
    ] {
        let message = message_to(&sent, UPDATE, Some(channel))?;
        assert_eq!(message["text"], notification);
        assert_eq!(button_titles(&message), [button]);
        assert!(message.to_string().contains(action), "{message}");
    }
    for (chat, headline) in [
        ("ada", "Von Kenji um 10:00 UTC genehmigt Läuft jetzt."),
        ("kenji", "Kenji が 10:00 UTC に承認 実行中です。"),
        ("vic", "Approved by Kenji at 10:00 UTC Running now."),
    ] {
        let path = format!("/teams/v3/conversations/chat-{chat}/activities/activity-1");
        assert_eq!(message_to(&sent, &path, None)?["summary"], headline);
    }
    Ok(())
}

#[derive(Debug, Default)]
struct ScriptedStepStarter {
    fail_with: Mutex<Option<String>>,
    started: Mutex<Vec<AiStep>>,
}

#[async_trait]
impl AiStepStarter for ScriptedStepStarter {
    async fn start(&self, step: AiStep) -> Result<(), String> {
        self.started.lock().push(step);
        if let Some(err) = self.fail_with.lock().clone() {
            return Err(err);
        }
        Ok(())
    }
}

/// Covers previously unrun branches across `security_case_ai_look` and `security_case_ai_hold`:
/// 1. `security_case_ai_look::finish` when a look finds the case already closed.
/// 2. `after_close::{note_left, say_left}` when `SERVER_PRODUCTS=monitors` turns Security Events
///    off after OneUptime AI closed a benign case that still has an active block.
/// 3. `toolkit::refuse_entity` refusing containment on a protected user (`ProtectedTarget`).
/// 4. `toolkit::{find_containment, build_step, start_engine_step}` recording `Failed` +
///    `HandOffReason::StepFailed` when the playbook engine refuses to start a containment step.
/// 5. `security_case_ai_look::is_containment_verified` via `security_case_ai_hold::review` on a
///    held `Contained` case, and `check_provider_or_limit` daily token limit via `on_case_opened`.
#[tokio::test]
async fn ai_look_after_close_product_off_containment_and_hold_edges() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, ch) = ou_testkit::or_skip!(
        fresh_clickhouse_tables(&[
            "SecurityEventItemV1",
            "ThreatIntelIndicatorItemV1",
            "SpanItemV3",
            "LogItemV3",
        ])
        .await?
    );
    let service = build_hooked_service(&pool)?;
    let starter = Arc::new(ScriptedStepStarter::default());
    let mut ai = AiProject::over(&pool, Arc::clone(&service), Arc::clone(&starter) as _).await?;
    ai.services.deps = ai.services.deps.clone().with_clickhouse(ch.clone());
    for column in [
        "securityCaseAiCaseMode",
        "securityCaseAiEdgeMode",
        "securityCaseAiAccountsMode",
        "securityCaseAiHostsMode",
        "securityCaseAiCodeMode",
        "securityCaseAiCloseMode",
    ] {
        ai.set(column, "'OnItsOwn'").await?;
    }

    let user_action = USER_CONTAINMENT_ACTIONS
        .first()
        .copied()
        .ok_or("expected user containment action")?;
    ai.add_playbook(
        "Suspend Compromised User",
        "Manual",
        json!([{
            "id": "step-suspend",
            "action": user_action,
            "config": { "connectionId": Uuid::new_v4() }
        }]),
    )
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityProtectedEntity"
               ("_id", "version", "projectId", "entityType", "value", "description",
                "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'User', 'vip@example.com', 'Executive account', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(ai.id)
    .execute(&pool)
    .await?;

    // 1. Protected user -> toolkit::refuse_entity records Left/ProtectedTarget and hands off.
    let vip_case = ai
        .detect(SecurityDetectionSignal {
            title: "Suspicious VIP sign-in".to_string(),
            severity: "Medium".to_string(),
            fingerprint: "vip-case-fp".to_string(),
            group_value: Some("vip@example.com".to_string()),
            entities: vec![SecurityEntity::new("User", "vip@example.com")],
            ..ai.signal()
        })
        .await?;
    ai.triage(
        vip_case,
        [Answer::Writes(
            "**Summary**\nSuspicious sign-in.\n\nVerdict: malicious\nPriority: none\nPlaybook: none"
                .to_string(),
        )],
    )
    .await?;
    ai.work(vip_case, "SecurityCaseResponse").await?;
    let vip_actions: Vec<(String, String, String)> = sqlx::query_as(
        r#"SELECT "kind", "status", "reason" FROM "SecurityCaseAiAction"
           WHERE "securityCaseId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt", "_id""#,
    )
    .bind(vip_case)
    .fetch_all(&pool)
    .await?;
    assert!(
        vip_actions
            .iter()
            .any(|(k, s, r)| k == "ContainAccount" && s == "Left" && r == "ProtectedTarget"),
        "expected ContainAccount Left ProtectedTarget, got {vip_actions:?}"
    );
    let vip_row = ai.case(vip_case).await?;
    assert_eq!(vip_row["aiResponseState"], json!("HandedToPeople"));
    assert_eq!(vip_row["aiHandOffReason"], json!("ProtectedTarget"));

    // 2. Unprotected user + failing engine starter -> find_containment + build_step +
    //    start_engine_step records Failed/EngineFailed and hands off with StepFailed.
    *starter.fail_with.lock() = Some("playbook engine offline".to_string());
    let fail_case = ai
        .detect(SecurityDetectionSignal {
            title: "Compromised account".to_string(),
            severity: "Medium".to_string(),
            fingerprint: "fail-case-fp".to_string(),
            group_value: Some("compromised@example.com".to_string()),
            entities: vec![SecurityEntity::new("User", "compromised@example.com")],
            ..ai.signal()
        })
        .await?;
    ai.triage(
        fail_case,
        [Answer::Writes(
            "**Summary**\nAccount compromised.\n\nVerdict: malicious\nPriority: none\nPlaybook: none"
                .to_string(),
        )],
    )
    .await?;
    ai.work(fail_case, "SecurityCaseResponse").await?;
    let fail_actions: Vec<(String, String, String)> = sqlx::query_as(
        r#"SELECT "kind", "status", "reason" FROM "SecurityCaseAiAction"
           WHERE "securityCaseId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt", "_id""#,
    )
    .bind(fail_case)
    .fetch_all(&pool)
    .await?;
    assert!(
        fail_actions
            .iter()
            .any(|(k, s, r)| k == "ContainAccount" && s == "Failed" && r == "EngineFailed"),
        "expected ContainAccount Failed EngineFailed, got {fail_actions:?}"
    );
    let fail_row = ai.case(fail_case).await?;
    assert_eq!(fail_row["aiResponseState"], json!("HandedToPeople"));
    assert_eq!(fail_row["aiHandOffReason"], json!("StepFailed"));
    assert!(
        starter
            .started
            .lock()
            .iter()
            .any(|step| step.step["action"] == json!(user_action)),
        "expected playbook containment step to be built from project playbook"
    );
    *starter.fail_with.lock() = None;

    // 3. Closed case worked by a Look -> finish() transitions aiResponseState to Finished;
    //    then ai_step_changed with SERVER_PRODUCTS=monitors exercises after_close::{note_left, say_left}.
    let closed_case = ai
        .detect(SecurityDetectionSignal {
            title: "Benign scanner".to_string(),
            severity: "Low".to_string(),
            fingerprint: "closed-benign-fp".to_string(),
            group_value: Some("203.0.113.44".to_string()),
            entities: vec![SecurityEntity::new("IP Address", "203.0.113.44")],
            ..ai.signal()
        })
        .await?;
    ai.triage(
        closed_case,
        [Answer::Writes(
            "**Summary**\nScanner.\n\nVerdict: malicious\nPriority: none\nPlaybook: none"
                .to_string(),
        )],
    )
    .await?;
    let closed_status_id = ai.named("SecurityCaseStatus", "Closed").await?;
    sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "securityCaseStatusId" = $2, "closedAt" = NOW(), "aiVerdict" = 'Likely Benign'
           WHERE "_id" = $1"#,
    )
    .bind(closed_case)
    .bind(closed_status_id)
    .execute(&pool)
    .await?;
    ai.work(closed_case, "SecurityCaseResponse").await?;
    assert_eq!(
        ai.case(closed_case).await?["aiResponseState"],
        json!("Finished")
    );

    sqlx::query(
        r#"INSERT INTO "SecurityCaseAiAction"
               ("_id", "version", "projectId", "securityCaseId", "kind", "status", "reason",
                "stepKey", "doneAt", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'CloseCase', 'Done', 'OnItsOwn', 'close', NOW(), NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(ai.id)
    .bind(closed_case)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityBlock"
               ("_id", "version", "projectId", "indicatorType", "value", "action", "state",
                "source", "reach", "securityCaseId", "expiresAt", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'IpAddress', '203.0.113.44', 'Block', 'Active',
                   'Manual', 'Edge', $3, NOW() + INTERVAL '1 day', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(ai.id)
    .bind(closed_case)
    .execute(&pool)
    .await?;

    let off_deps = ai
        .services
        .deps
        .clone()
        .with_env(EnvSource::from_pairs([("SERVER_PRODUCTS", "monitors")]));
    ai_step_changed(&off_deps, starter.as_ref(), ai.id, closed_case).await;
    let left_after_close: Vec<(String, String, String)> = sqlx::query_as(
        r#"SELECT "kind", "status", "reason" FROM "SecurityCaseAiAction"
           WHERE "securityCaseId" = $1 AND "kind" = 'LiftBlock' AND "deletedAt" IS NULL"#,
    )
    .bind(closed_case)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        left_after_close,
        vec![(
            "LiftBlock".to_string(),
            "Left".to_string(),
            "ProductOff".to_string()
        )]
    );
    let closed_timeline = ai.timeline(closed_case, "AiResponse").await?;
    assert!(
        closed_timeline
            .iter()
            .any(|(line, _)| line.contains("left what follows its close to a person")),
        "expected after_close::say_left timeline entry, got {closed_timeline:?}"
    );

    // 4. Held Contained case reviewed with ClickHouse exercises is_containment_verified,
    //    and on_case_opened with daily AI token limit reached hits check_provider_or_limit.
    let contained_status_id = ai.named("SecurityCaseStatus", "Contained").await?;
    let high_priority_id = ai.named("SecurityCasePriority", "High").await?;
    let medium_priority_id = ai.named("SecurityCasePriority", "Medium").await?;
    sqlx::query(
        r#"UPDATE "Project"
           SET "enableSecurityCaseAiRespondsFirst" = true,
               "securityCaseAiHoldBelowPriorityId" = $2,
               "aiDailyTokenLimit" = 100,
               "aiDailyTokenLimitReachedAt" = NOW()
           WHERE "_id" = $1"#,
    )
    .bind(ai.id)
    .bind(high_priority_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "securityCaseStatusId" = $2,
               "securityCasePriorityId" = $3,
               "aiHoldOutcome" = 'Holding',
               "aiHoldUntil" = NOW() + INTERVAL '10 minutes',
               "aiResponseState" = 'Working'
           WHERE "_id" = $1"#,
    )
    .bind(vip_case)
    .bind(contained_status_id)
    .bind(medium_priority_id)
    .execute(&pool)
    .await?;
    let _reviewed =
        review_ai_hold_case(&pool, &service, Some(&ch), ai.id, vip_case, Utc::now()).await?;

    let hold_decision = on_case_opened(&pool, &service, ai.id, fail_case, true, Utc::now()).await;
    assert!(!hold_decision.can_hold, "{hold_decision:?}");
    assert_eq!(
        hold_decision.skip,
        Some(AiHoldSkip::CannotWorkCases),
        "{hold_decision:?}"
    );
    Ok(())
}
