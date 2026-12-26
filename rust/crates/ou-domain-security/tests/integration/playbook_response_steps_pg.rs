//! End-to-end PostgreSQL + ClickHouse integration tests for the remaining non-containment
//! `SecurityPlaybooks:RunPlaybook` steps (#14511, #14394):
//!
//! - `Page On-Call` under OneUptime AI's hold (`Waiting for OneUptime AI` -> handed off pages
//!   on-call; resolved skips without paging);
//! - `Page On-Call` and `Declare Incident` linking exact affected hosts, Kubernetes clusters,
//!   and services (never private IPs or untyped entities) and naming them on `IncidentFeed`;
//! - `Run Runbook` creating a `RunbookExecution`, moving approval steps before their target step,
//!   withholding protected entities, queuing `Runbook:Execute`, and refusing disabled runbooks;
//! - `Preserve Evidence` saving detection events to `SecurityCaseEvidence`, pinning RUM session
//!   replays idempotently in `RumSessionPin`, resolving merged `TelemetryException` survivors, and
//!   writing a `SecurityCaseNote` with trace, replay, and exception links;
//! - `Fix with AI` skipping when AI is off, queuing `AIRun` (`FixException`) with
//!   `triggeredBySecurityCaseId`, clearing `aiFixDeclinedAt`, deduplicating active runs, and
//!   handling Data Security cases (Terraform-declared group -> `AIRun`, console store ->
//!   `Waiting for a person:`);
//! - `Notify Data Store Owners` emailing deduplicated direct & accepted-team owners across
//!   multiple stores (skipping unaccepted invites) and reporting unowned stores in step details.
use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::store::pg::PgAiStore;
use ou_ai::usage::AiUsage;
use ou_base_api::pg_auth::{props_of_person_in_project, PgAuthResolver, PgAuthSettings};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient};
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, PlaybookApproval, WorkspaceChannelNameSource, WorkspaceChannelsCreated,
    WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessagesOfMany, WorkspaceMessaging,
    WorkspacePostedMessage, WorkspaceRecord, WorkspaceRecordChannel,
};
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_incidents::hooks::IncidentsHookDeps;
use ou_domain_platform::security_case_ai_hold::{end_hold, AiHoldOutcome};
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_security::playbook::engine::RUN_PLAYBOOK_JOB;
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
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "security-playbook-response-steps-secret";

#[derive(Debug, Default)]
struct Mailbox(Mutex<Vec<EmailMessage>>);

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
struct NoopChannels;

#[async_trait]
impl WorkspaceMessaging for NoopChannels {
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

    async fn post_message(&self, _message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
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

struct World {
    pool: PgPool,
    service: Arc<PgService>,
    mailbox: Arc<Mailbox>,
    deps: ExecutorDeps,
    project: Uuid,
    case: Uuid,
    new_status: Uuid,
    medium_priority: Uuid,
    ana: Uuid,
    ben: Uuid,
}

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

async fn insert_team(pool: &PgPool, project: Uuid, name: &str, perm: &str) -> TestResult<Uuid> {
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
    .bind(perm)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_person(
    pool: &PgPool,
    project: Uuid,
    team_id: Uuid,
    name: &str,
    email: &str,
    accepted: bool,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "isEmailVerified", "timezone", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, 'UTC', NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(name)
    .bind(email)
    .bind(format!("usr-{}", id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team_id)
    .bind(id)
    .bind(accepted)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "projectId", "userId", "email", "isVerified", "verificationCode", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, 'verified', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(id)
    .bind(email)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn world(pool: &PgPool, ch: Option<ClickHouseClient>) -> TestResult<World> {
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

    let medium_priority = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "isMediumPriority", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Medium', 'medium', '#eab308', TRUE, 3, NOW(), NOW())"#,
    )
    .bind(medium_priority)
    .bind(project)
    .execute(pool)
    .await?;

    let new_status = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "isNewStatus", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'New', 'new', '#3b82f6', TRUE, 1, NOW(), NOW())"#,
    )
    .bind(new_status)
    .bind(project)
    .execute(pool)
    .await?;

    let admin_team = insert_team(pool, project, "Security", "SecurityAdmin").await?;
    let member_team = insert_team(pool, project, "SOC", "SecurityMember").await?;
    let ana = insert_person(pool, project, admin_team, "Ana Lee", "ana@acme.test", true).await?;
    let ben = insert_person(pool, project, member_team, "Ben Ito", "ben@acme.test", true).await?;

    let mut hooks = PgHookRegistry::new();
    ou_domain_incidents::hooks::register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false).with_postgres(pool.clone()),
    )?;
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    let channels: Arc<dyn WorkspaceMessaging> = Arc::new(NoopChannels);
    ou_domain_security::register_model_hooks(&mut hooks, Some(pool.clone()), channels.clone())?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));

    let mailbox = Arc::new(Mailbox::default());
    let mail = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(&service))),
        Arc::new(ToMailbox(Arc::clone(&mailbox))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://oneuptime.example.com/admin".to_string(),
    ));

    let mut deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_env(EnvSource::from_pairs([
        ("HOST", "oneuptime.example.com"),
        ("HTTP_PROTOCOL", "https"),
    ]))
    .with_mail_service(mail)
    .with_workspace_messaging(channels);
    if let Some(ch_client) = ch {
        deps = deps.with_clickhouse(ch_client);
    }

    let case = create_case(
        &service,
        project,
        new_status,
        medium_priority,
        "Manual",
        "Investigate alert",
    )
    .await?;
    sqlx::query(r#"DELETE FROM "ou_jobs""#)
        .execute(pool)
        .await?;

    Ok(World {
        pool: pool.clone(),
        service,
        mailbox,
        deps,
        project,
        case,
        new_status,
        medium_priority,
        ana,
        ben,
    })
}

async fn create_case(
    service: &Arc<PgService>,
    project: Uuid,
    status_id: Uuid,
    priority_id: Uuid,
    source: &str,
    title: &str,
) -> TestResult<Uuid> {
    let mut record: PgRow = Map::new();
    for (k, v) in [
        ("projectId", json!(project)),
        ("title", json!(title)),
        ("source", json!(source)),
        ("securityCaseStatusId", json!(status_id)),
        ("securityCasePriorityId", json!(priority_id)),
    ] {
        record.insert(k.to_string(), v);
    }
    let created = service
        .create(
            find_table("SecurityCase").ok_or("SecurityCase")?,
            record,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::try_parse(id).ok())
        .ok_or_else(|| "SecurityCase missing _id".into())
}

impl World {
    async fn props(&self, user: Uuid) -> TestResult<InteractionProps> {
        Ok(
            props_of_person_in_project(&self.pool, &user.to_string(), &self.project.to_string())
                .await?,
        )
    }

    async fn playbook_with_trigger(
        &self,
        name: &str,
        trigger: &str,
        steps: Value,
    ) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityPlaybook" ("_id", "version", "projectId", "name", "steps",
                   "trigger", "isEnabled", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, TRUE, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(name)
        .bind(steps)
        .bind(trigger)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn playbook(&self, name: &str, steps: Value) -> TestResult<Uuid> {
        self.playbook_with_trigger(name, "Manual", steps).await
    }

    async fn start_automatic_on_case(
        &self,
        case_id: Uuid,
        playbook: Uuid,
        trigger: &str,
    ) -> TestResult<Uuid> {
        let mut record: PgRow = Map::new();
        record.insert("projectId".into(), json!(self.project));
        record.insert("securityCaseId".into(), json!(case_id));
        record.insert("securityPlaybookId".into(), json!(playbook));
        record.insert("trigger".into(), json!(trigger));
        let created = self
            .service
            .create(
                find_table("SecurityPlaybookRun").ok_or("SecurityPlaybookRun")?,
                record,
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::try_parse(id).ok())
            .ok_or_else(|| "run missing _id".into())
    }

    async fn start_on_case(&self, case_id: Uuid, playbook: Uuid) -> TestResult<Uuid> {
        let props = self.props(self.ana).await?;
        let mut record: PgRow = Map::new();
        record.insert("projectId".into(), json!(self.project));
        record.insert("securityCaseId".into(), json!(case_id));
        record.insert("securityPlaybookId".into(), json!(playbook));
        let created = self
            .service
            .create(
                find_table("SecurityPlaybookRun").ok_or("SecurityPlaybookRun")?,
                record,
                &props,
                Vec::new(),
            )
            .await?;
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::try_parse(id).ok())
            .ok_or_else(|| "run missing _id".into())
    }

    async fn take_queued(&self, name: &str) -> TestResult<Vec<Value>> {
        let rows: Vec<Value> =
            sqlx::query_scalar(r#"SELECT "payload" FROM "ou_jobs" ORDER BY "id""#)
                .fetch_all(&self.pool)
                .await?;
        sqlx::query(r#"DELETE FROM "ou_jobs""#)
            .execute(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .filter(|p| name.is_empty() || p["jobName"] == name)
            .collect())
    }

    /// What starts Code's tasks, as the server gives it to its jobs.
    fn code_tasks(&self) -> Arc<CodeTaskApiState> {
        let store = Arc::new(PgAiStore::new(self.pool.clone(), Arc::clone(&self.service)));
        let usage = AiUsage::new(
            store.clone(),
            store.clone(),
            store.clone(),
            AiDailyUsageCounter::without_valkey(),
            false,
        );
        let billing = AiBilling::new(store.clone(), RechargeGuard::without_valkey(), false, None);
        Arc::new(CodeTaskApiState::new(
            Arc::new(PgAuthResolver::with_signing_key(
                self.pool.clone(),
                PgAuthSettings::default(),
                SECRET.to_string(),
            )),
            Arc::clone(&self.service),
            self.pool.clone(),
            store.clone(),
            store,
            usage,
            billing,
        ))
    }

    async fn run_job(&self, job: &str, payload: Value) -> Result<JobExecutionResult, HandlerError> {
        let mut registry = DomainExecutorRegistry::ported_only();
        ou_workers::register_executors(&mut registry, &self.deps);
        ou_domain_platform::register_executors(&mut registry, &self.deps);
        ou_domain_security::register_executors_with_code_tasks(
            &mut registry,
            &self.deps,
            self.code_tasks(),
        );
        let spec = find_job_spec(job, false)
            .ok_or_else(|| HandlerError::Failed(format!("{job} is in the catalog")))?;
        let ctx = WorkerJobContext::new(job, spec.queue, payload, JobDeadline::none());
        registry.resolve(spec).execute(spec, &ctx).await
    }

    async fn run_queued_playbooks(&self) -> TestResult<usize> {
        let jobs = self.take_queued(RUN_PLAYBOOK_JOB).await?;
        for payload in &jobs {
            self.run_job(RUN_PLAYBOOK_JOB, payload.clone()).await?;
        }
        Ok(jobs.len())
    }

    async fn run_row(&self, run: Uuid) -> TestResult<(String, i32, Value, Option<String>)> {
        Ok(sqlx::query_as(
            r#"SELECT "status", "currentStepIndex", "stepResults", "errorMessage"
               FROM "SecurityPlaybookRun" WHERE "_id" = $1"#,
        )
        .bind(run)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn seed_alert_and_incident_taxonomy(&self) -> TestResult<(Uuid, Uuid, Uuid)> {
        let alert_state = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "isCreatedState", "order", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Triggered', '#ef4444', TRUE, 1, NOW(), NOW())"#,
        )
        .bind(alert_state)
        .bind(self.project)
        .execute(&self.pool)
        .await?;

        let alert_sev = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Critical', 'critical', '#ef4444', 1, NOW(), NOW())"#,
        )
        .bind(alert_sev)
        .bind(self.project)
        .execute(&self.pool)
        .await?;

        let inc_state = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "isCreatedState", "order", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Investigating', 'investigating', '#ef4444', TRUE, 1, NOW(), NOW())"#,
        )
        .bind(inc_state)
        .bind(self.project)
        .execute(&self.pool)
        .await?;

        let inc_sev = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'SEV1', 'sev1', '#ef4444', 1, NOW(), NOW())"#,
        )
        .bind(inc_sev)
        .bind(self.project)
        .execute(&self.pool)
        .await?;

        let policy = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Security On-Call', 'security-on-call', NOW(), NOW())"#,
        )
        .bind(policy)
        .bind(self.project)
        .execute(&self.pool)
        .await?;

        Ok((policy, alert_sev, inc_sev))
    }
}

async fn store_ch(ch: &ClickHouseClient, table: &str, rows: &[Value]) -> TestResult {
    let mut body = String::new();
    for row in rows {
        body.push_str(&serde_json::to_string(row)?);
        body.push('\n');
    }
    ch.insert_json_each_row_bytes(table, body.as_bytes())
        .await?;
    Ok(())
}

/// 1. `Page On-Call` pauses in `Waiting for OneUptime AI` while OneUptime AI holds the page;
/// ending the hold with `HandedOff` resumes and creates the Alert, while `Resolved` skips paging.
#[tokio::test]
async fn page_on_call_waits_for_oneuptime_ai_hold_then_resumes_to_page_or_skip() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool, None).await?;
    let (policy, alert_sev, _) = w.seed_alert_and_incident_taxonomy().await?;

    // Create case2 BEFORE adding the `Case Opened` playbook so its creation hook doesn't pre-start a run.
    let case2 = create_case(
        &w.service,
        w.project,
        w.new_status,
        w.medium_priority,
        "Manual",
        "False positive alert",
    )
    .await?;
    w.take_queued("").await?;

    let playbook = w
        .playbook_with_trigger(
            "Page on critical",
            "Case Opened",
            json!([{
                "id": "page-1",
                "action": "Page On-Call",
                "config": {
                    "onCallPolicyId": policy.to_string(),
                    "alertSeverityId": alert_sev.to_string(),
                    "titleTemplate": "Security page: {{caseNumber}}"
                }
            }]),
        )
        .await?;

    // Case 1: OneUptime AI is actively holding the page.
    let hold_until = Utc::now() + ChronoDuration::minutes(10);
    sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "aiHoldUntil" = $2, "aiHoldOutcome" = 'Holding', "aiResponseState" = 'Investigating'
           WHERE "_id" = $1"#,
    )
    .bind(w.case)
    .bind(hold_until)
    .execute(&pool)
    .await?;

    let run1 = w
        .start_automatic_on_case(w.case, playbook, "Case Opened")
        .await?;
    assert_eq!(w.run_queued_playbooks().await?, 1);

    let (status, _, results, _) = w.run_row(run1).await?;
    assert_eq!(status, "Waiting for OneUptime AI");
    assert_eq!(results[0]["status"], "Waiting for OneUptime AI");

    let alerts_while_held: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Alert" WHERE "projectId" = $1"#)
            .bind(w.project)
            .fetch_one(&pool)
            .await?;
    assert_eq!(alerts_while_held, 0, "no Alert may be created while held");

    let hold_feed: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "feedInfoInMarkdown", "displayColor" FROM "SecurityCaseFeed"
           WHERE "securityCaseId" = $1 AND "displayColor" = '#6366f1'"#,
    )
    .bind(w.case)
    .fetch_all(&pool)
    .await?;
    assert!(
        hold_feed
            .iter()
            .any(|(md, _)| md.contains("waits while OneUptime AI responds first")),
        "expected Indigo AI hold waiting timeline line, got: {hold_feed:?}"
    );

    // End hold with HandedOff -> waiting run is requeued and creates the Alert!
    assert!(
        end_hold(
            &pool,
            &w.service,
            w.project,
            w.case,
            AiHoldOutcome::HandedOff,
            None,
            false,
            Utc::now(),
        )
        .await
    );
    assert_eq!(w.run_queued_playbooks().await?, 1);

    let (status, _, results, _) = w.run_row(run1).await?;
    assert_eq!(status, "Succeeded");
    assert_eq!(results[0]["status"], "Succeeded");
    let alerts_after_handoff: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Alert" WHERE "projectId" = $1"#)
            .bind(w.project)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        alerts_after_handoff, 1,
        "Alert must be created after handoff"
    );

    // Case 2: Held, then OneUptime AI resolves the case -> Page On-Call is skipped, NO alert!
    sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "aiHoldUntil" = $2, "aiHoldOutcome" = 'Holding', "aiResponseState" = 'Investigating'
           WHERE "_id" = $1"#,
    )
    .bind(case2)
    .bind(hold_until)
    .execute(&pool)
    .await?;

    let run2 = w
        .start_automatic_on_case(case2, playbook, "Case Opened")
        .await?;
    assert_eq!(w.run_queued_playbooks().await?, 1);
    let (status2, _, _, _) = w.run_row(run2).await?;
    assert_eq!(status2, "Waiting for OneUptime AI");

    assert!(
        end_hold(
            &pool,
            &w.service,
            w.project,
            case2,
            AiHoldOutcome::Resolved,
            None,
            true,
            Utc::now(),
        )
        .await
    );
    assert_eq!(w.run_queued_playbooks().await?, 1);

    let (status2, _, results2, _) = w.run_row(run2).await?;
    assert_eq!(status2, "Succeeded");
    assert_eq!(results2[0]["status"], "Skipped");
    assert!(
        results2[0]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("OneUptime AI"),
        "expected AI hold skip message: {results2}"
    );
    let alerts_after_resolved: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Alert" WHERE "projectId" = $1"#)
            .bind(w.project)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        alerts_after_resolved, 1,
        "still only 1 alert — resolved hold must not page"
    );
    Ok(())
}

/// 2. `Page On-Call` and `Declare Incident` link exact Host, KubernetesCluster, and Service rows
/// named by the case — never private IPs or untyped entities — and name them on `IncidentFeed`.
#[tokio::test]
async fn page_on_call_and_declare_incident_link_exact_host_cluster_and_service_only() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let w = world(&pool, Some(ch.clone())).await?;
    let (policy, alert_sev, inc_sev) = w.seed_alert_and_incident_taxonomy().await?;
    let now = Utc::now();

    let host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "hostIpAddresses", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'web-prod-01', 'web-prod-01', 'web-prod-01', $3, NOW(), NOW())"#,
    )
    .bind(host_id)
    .bind(w.project)
    .bind(json!(["10.0.0.5"]))
    .execute(&pool)
    .await?;

    // Another host sharing the same RFC1918 private IP: must NOT be linked via private IP alone.
    let other_host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "hostIpAddresses", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'other-private-host', 'other-private-host', 'other-private-host', $3, NOW(), NOW())"#,
    )
    .bind(other_host_id)
    .bind(w.project)
    .bind(json!(["10.0.0.99"]))
    .execute(&pool)
    .await?;

    let cluster_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'prod-eks', 'prod-eks', 'prod-eks', NOW(), NOW())"#,
    )
    .bind(cluster_id)
    .bind(w.project)
    .execute(&pool)
    .await?;

    let service_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'checkout-api', 'checkout-api', NOW(), NOW())"#,
    )
    .bind(service_id)
    .bind(w.project)
    .execute(&pool)
    .await?;

    // Name host and cluster as Host entities, plus private IP of other_host and an Other entity;
    // link checkout-api via ClickHouse log resource attributes on a matching security event.
    sqlx::query(
        r#"UPDATE "SecurityCase" SET "entities" = $2, "firstDetectedAt" = $3, "lastDetectedAt" = $3 WHERE "_id" = $1"#,
    )
    .bind(w.case)
    .bind(json!([
        { "type": "Host", "value": "web-prod-01" },
        { "type": "Host", "value": "prod-eks" },
        { "type": "IP Address", "value": "10.0.0.99" },
        { "type": "Other", "value": "noise-123" }
    ]))
    .bind(now)
    .execute(&pool)
    .await?;

    store_ch(
        &ch,
        "SecurityEventItemV1",
        &[json!({
            "projectId": w.project.to_string(),
            "primaryEntityId": service_id.to_string(),
            "primaryEntityType": "Service",
            "time": format_clickhouse_datetime64(now),
            "eventUid": "ev-link-svc-1",
            "categoryUid": 6,
            "categoryName": "Application Activity",
            "classUid": 6002,
            "className": "HTTP Activity",
            "activityName": "POST /checkout",
            "severityId": 4,
            "severityName": "High",
            "statusName": "Failure",
            "message": "Suspicious request on checkout-api",
            "vendorName": "OneUptime",
            "productName": "App",
            "ruleId": "r-link",
            "ruleName": "Link",
            "mitreTactics": [],
            "mitreTechniques": [],
            "principalUser": "",
            "principalHost": "web-prod-01",
            "principalIp": "",
            "principalProcess": "",
            "processName": "",
            "processPath": "",
            "processCommandLine": "",
            "parentProcessName": "",
            "parentProcessPath": "",
            "parentProcessCommandLine": "",
            "targetUser": "",
            "targetHost": "",
            "targetIp": "",
            "targetPort": 0,
            "targetResource": "",
            "observables": ["web-prod-01"],
            "traceId": "",
            "spanId": "",
            "sessionId": "",
            "requestOutcome": "",
            "attributes": {
                "oneuptime.log.resource.type": "OpenTelemetry",
                "oneuptime.log.resource.id": service_id.to_string()
            },
            "retentionDate": format_clickhouse_datetime(now + ChronoDuration::days(30)),
            "_id": Uuid::new_v4().to_string(),
            "createdAt": format_clickhouse_datetime(now)
        })],
    )
    .await?;

    let playbook = w
        .playbook(
            "Escalate with links",
            json!([
                {
                    "id": "page",
                    "action": "Page On-Call",
                    "config": {
                        "onCallPolicyId": policy.to_string(),
                        "alertSeverityId": alert_sev.to_string(),
                        "titleTemplate": "Alert for {{caseNumber}}"
                    }
                },
                {
                    "id": "declare",
                    "action": "Declare Incident",
                    "config": {
                        "incidentSeverityId": inc_sev.to_string(),
                        "titleTemplate": "Incident for {{caseNumber}}"
                    }
                }
            ]),
        )
        .await?;

    let run = w.start_on_case(w.case, playbook).await?;
    assert_eq!(w.run_queued_playbooks().await?, 1);
    let (status, _, results, _) = w.run_row(run).await?;
    assert_eq!(status, "Succeeded", "{results}");

    // Verify Alert links: exact Host + KubernetesCluster + Service ONLY (NOT other_host_id).
    let alert_id: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "Alert" WHERE "projectId" = $1"#)
        .bind(w.project)
        .fetch_one(&pool)
        .await?;
    let alert_hosts: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "hostId" FROM "AlertHost" WHERE "alertId" = $1"#)
            .bind(alert_id)
            .fetch_all(&pool)
            .await?;
    assert_eq!(alert_hosts, vec![host_id]);
    let alert_clusters: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "kubernetesClusterId" FROM "AlertKubernetesCluster" WHERE "alertId" = $1"#,
    )
    .bind(alert_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(alert_clusters, vec![cluster_id]);
    let alert_services: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "serviceId" FROM "AlertService" WHERE "alertId" = $1"#)
            .bind(alert_id)
            .fetch_all(&pool)
            .await?;
    assert_eq!(alert_services, vec![service_id]);

    // Verify Incident links + IncidentFeed markdown!
    let incident_id: Uuid =
        sqlx::query_scalar(r#"SELECT "_id" FROM "Incident" WHERE "projectId" = $1"#)
            .bind(w.project)
            .fetch_one(&pool)
            .await?;
    let inc_hosts: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "hostId" FROM "IncidentHost" WHERE "incidentId" = $1"#)
            .bind(incident_id)
            .fetch_all(&pool)
            .await?;
    assert_eq!(inc_hosts, vec![host_id]);
    let inc_clusters: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "kubernetesClusterId" FROM "IncidentKubernetesCluster" WHERE "incidentId" = $1"#,
    )
    .bind(incident_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(inc_clusters, vec![cluster_id]);
    let inc_services: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "serviceId" FROM "IncidentService" WHERE "incidentId" = $1"#)
            .bind(incident_id)
            .fetch_all(&pool)
            .await?;
    assert_eq!(inc_services, vec![service_id]);

    let inc_feeds: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed" WHERE "incidentId" = $1"#,
    )
    .bind(incident_id)
    .fetch_all(&pool)
    .await?;
    let joined = inc_feeds.join("\n");
    assert!(
        joined.contains("Resources affected, as the case names them:"),
        "expected affected resources line in IncidentFeed: {joined}"
    );
    assert!(joined.contains("web-prod-01"), "{joined}");
    assert!(joined.contains("prod-eks"), "{joined}");
    assert!(joined.contains("checkout-api"), "{joined}");
    assert!(!joined.contains("other-private-host"), "{joined}");
    assert!(!joined.contains("noise-123"), "{joined}");

    Ok(())
}

/// 3. `Run Runbook` creates a `RunbookExecution` with moved approval steps and withheld protected
/// entities, queues `Runbook:Execute`, and fails cleanly for a disabled runbook.
#[tokio::test]
async fn run_runbook_starts_execution_queues_job_withholds_protected_and_refuses_disabled(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool, None).await?;

    // Protect ceo@acme.com so Run Runbook withholds it from attacker-side inputs.
    sqlx::query(
        r#"INSERT INTO "SecurityProtectedEntity"
           ("_id", "version", "projectId", "entityType", "value", "description", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'User', 'ceo@acme.com', 'Executive account', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(w.project)
    .execute(&pool)
    .await?;

    // Group the case on alice@acme.com (`entity:alice@acme.com`) so attacker-side target selection picks it too.
    sqlx::query(
        r#"UPDATE "SecurityCase" SET "entities" = $2, "groupingKey" = 'entity:alice@acme.com' WHERE "_id" = $1"#,
    )
    .bind(w.case)
    .bind(json!([
        { "type": "User", "value": "alice@acme.com" },
        { "type": "User", "value": "ceo@acme.com" },
        { "type": "IP Address", "value": "198.51.100.7" }
    ]))
    .execute(&pool)
    .await?;

    // Enabled runbook with legacy `requireApproval: true` on step 1 -> moved to `requireApprovalBeforeRunning: true` on step 2.
    let enabled_rb = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runbook" ("_id", "version", "projectId", "name", "slug", "isEnabled", "steps", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Triage Compromised User', 'triage-user', TRUE, $3, NOW(), NOW())"#,
    )
    .bind(enabled_rb)
    .bind(w.project)
    .bind(json!([
        { "id": "step-gather", "title": "Gather logs", "type": "Shell", "order": 1, "requireApproval": true },
        { "id": "step-revoke", "title": "Revoke tokens", "type": "Shell", "order": 2 }
    ]))
    .execute(&pool)
    .await?;

    let disabled_rb = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runbook" ("_id", "version", "projectId", "name", "slug", "isEnabled", "steps", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Disabled Play', 'disabled-play', FALSE, $3, NOW(), NOW())"#,
    )
    .bind(disabled_rb)
    .bind(w.project)
    .bind(json!([{ "id": "s1", "name": "No-op", "stepType": "Script", "order": 1 }]))
    .execute(&pool)
    .await?;

    let pb_ok = w
        .playbook(
            "Run enabled runbook",
            json!([{
                "id": "rb-ok",
                "action": "Run Runbook",
                "config": { "runbookId": enabled_rb.to_string() }
            }]),
        )
        .await?;
    let run_ok = w.start_on_case(w.case, pb_ok).await?;
    assert_eq!(w.run_queued_playbooks().await?, 1);

    let (status, _, results, _) = w.run_row(run_ok).await?;
    assert_eq!(status, "Succeeded", "{results}");
    assert_eq!(results[0]["status"], "Succeeded");
    let feed_details: Vec<String> = sqlx::query_scalar(
        r#"SELECT COALESCE("moreInformationInMarkdown", '') FROM "SecurityCaseFeed"
           WHERE "securityCaseId" = $1 ORDER BY "createdAt" DESC"#,
    )
    .bind(w.case)
    .fetch_all(&pool)
    .await?;
    let details = feed_details.join("\n");
    assert!(
        details.contains("ceo@acme.com") && details.contains("protected"),
        "expected withheld protected entity detail in case feed: {details}"
    );

    let (exec_id, exec_status, trigger_type, step_execs, inputs): (
        Uuid,
        String,
        String,
        Value,
        Value,
    ) = sqlx::query_as(
        r#"SELECT "_id", "status", "triggerType", "stepExecutions", "inputs"
               FROM "RunbookExecution" WHERE "runbookId" = $1"#,
    )
    .bind(enabled_rb)
    .fetch_one(&pool)
    .await?;
    assert_eq!(exec_status, "Scheduled");
    assert_eq!(trigger_type, "SecurityPlaybook");
    // Legacy `requireApproval` on step-gather must move to `requireApprovalBeforeRunning` on step-revoke!
    let step_ids: Vec<&str> = step_execs
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s["step"]["id"].as_str())
        .collect();
    assert_eq!(step_ids, vec!["step-gather", "step-revoke"]);
    assert!(step_execs[0]["step"].get("requireApproval").is_none());
    assert_eq!(
        step_execs[1]["step"]["requireApprovalBeforeRunning"],
        json!(true)
    );
    assert_eq!(inputs["users"], json!(["alice@acme.com"]));
    assert_eq!(inputs["ips"], json!(["198.51.100.7"]));
    assert_eq!(inputs["user"].as_str(), Some("alice@acme.com"));

    // Verify `Runbook:Execute` job was queued in `ou_jobs` for this executionId!
    let rb_jobs = w.take_queued("Runbook:Execute").await?;
    assert_eq!(rb_jobs.len(), 1);
    assert_eq!(
        rb_jobs[0]["data"]["runbookExecutionId"].as_str(),
        Some(exec_id.to_string().as_str())
    );

    // Disabled runbook refuses cleanly and creates zero executions.
    let pb_disabled = w
        .playbook(
            "Run disabled runbook",
            json!([{
                "id": "rb-off",
                "action": "Run Runbook",
                "config": { "runbookId": disabled_rb.to_string() }
            }]),
        )
        .await?;
    let run_off = w.start_on_case(w.case, pb_disabled).await?;
    assert_eq!(w.run_queued_playbooks().await?, 1);
    let (status_off, _, results_off, _) = w.run_row(run_off).await?;
    assert_eq!(status_off, "Failed");
    assert_eq!(results_off[0]["status"], "Failed");
    assert!(
        results_off[0]["error"]
            .as_str()
            .unwrap_or_default()
            .contains("turned off"),
        "{results_off}"
    );
    let disabled_execs: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RunbookExecution" WHERE "runbookId" = $1"#)
            .bind(disabled_rb)
            .fetch_one(&pool)
            .await?;
    assert_eq!(disabled_execs, 0);

    Ok(())
}

/// 4. `Preserve Evidence` copies detection events to `SecurityCaseEvidence`, pins RUM session
/// replays idempotently, resolves merged `TelemetryException` survivors, and writes a note.
#[tokio::test]
async fn preserve_evidence_keeps_detection_events_pins_session_replay_and_writes_note() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(
        fresh_clickhouse_tables(&["SecurityEventItemV1", "RumSessionV1"]).await?
    );
    let w = world(&pool, Some(ch.clone())).await?;

    let now = Utc::now();
    let event_uid = "ev-sqli-preserve-1";
    let trace_id = "trace1234567890abcdef";
    let span_id = "span12345678";
    let session_id = "sess-replay-abcdef0123456789";
    let merged_fp = "fp-merged-child";
    let survivor_fp = "fp-survivor-parent";

    // Detection pointing at `event_uid`.
    sqlx::query(
        r#"INSERT INTO "SecurityDetection"
           ("_id", "version", "projectId", "securityCaseId", "source", "title", "severity",
            "fingerprint", "eventUid", "firstSeenAt", "lastSeenAt", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Detection Rule', 'SQLi attempt', 'High', 'fp-sqli-ev', $4, $5, $5, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(w.project)
    .bind(w.case)
    .bind(event_uid)
    .bind(now)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"UPDATE "SecurityCase" SET "firstDetectedAt" = $2, "lastDetectedAt" = $2 WHERE "_id" = $1"#,
    )
    .bind(w.case)
    .bind(now)
    .execute(&pool)
    .await?;

    // ClickHouse SecurityEventItemV1 row carrying trace, span, session, and merged exception fingerprint.
    store_ch(
        &ch,
        "SecurityEventItemV1",
        &[json!({
            "projectId": w.project.to_string(),
            "primaryEntityId": "",
            "primaryEntityType": null,
            "time": format_clickhouse_datetime64(now),
            "eventUid": event_uid,
            "categoryUid": 6,
            "categoryName": "Application Activity",
            "classUid": 6002,
            "className": "HTTP Activity",
            "activityName": "GET /checkout",
            "severityId": 4,
            "severityName": "High",
            "statusName": "Failure",
            "message": "SQL injection payload in query param",
            "vendorName": "OneUptime",
            "productName": "WAF",
            "ruleId": "rule-sqli",
            "ruleName": "SQLi",
            "mitreTactics": [],
            "mitreTechniques": [],
            "principalUser": "",
            "principalHost": "",
            "principalIp": "198.51.100.42",
            "principalProcess": "",
            "processName": "",
            "processPath": "",
            "processCommandLine": "",
            "parentProcessName": "",
            "parentProcessPath": "",
            "parentProcessCommandLine": "",
            "targetUser": "",
            "targetHost": "",
            "targetIp": "",
            "targetPort": 0,
            "targetResource": "",
            "observables": ["198.51.100.42"],
            "traceId": trace_id,
            "spanId": span_id,
            "sessionId": session_id,
            "requestOutcome": "Exception",
            "attributes": { "oneuptime.exception.fingerprint": merged_fp },
            "retentionDate": format_clickhouse_datetime(now + ChronoDuration::days(30)),
            "_id": Uuid::new_v4().to_string(),
            "createdAt": format_clickhouse_datetime(now)
        })],
    )
    .await?;

    // RumApplication + ClickHouse RumSessionV1 row.
    let rum_app_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "RumApplication" ("_id", "version", "projectId", "name", "slug", "appIdentifier", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Storefront Web', 'storefront-web', 'storefront', NOW(), NOW())"#,
    )
    .bind(rum_app_id)
    .bind(w.project)
    .execute(&pool)
    .await?;

    store_ch(
        &ch,
        "RumSessionV1",
        &[json!({
            "projectId": w.project.to_string(),
            "rumApplicationId": rum_app_id.to_string(),
            "primaryEntityId": rum_app_id.to_string(),
            "primaryEntityType": "RumApplication",
            "startTime": format_clickhouse_datetime64(now - ChronoDuration::minutes(2)),
            "sessionId": session_id,
            "version": 1,
            "isFinalized": true,
            "sealedReason": "Ended",
            "endTime": format_clickhouse_datetime64(now),
            "clientReportedStartTime": format_clickhouse_datetime64(now - ChronoDuration::minutes(2)),
            "durationMs": 120000,
            "chunkCount": 1,
            "maxChunkIndex": 0,
            "missingChunkCount": 0,
            "eventCount": 10,
            "payloadBytes": 1024,
            "viewportWidth": 1440,
            "viewportHeight": 900,
            "clockSkewMs": 0,
            "firstErrorOffsetMs": 1000,
            "activeMs": 60000,
            "errorCount": 1,
            "rageClickCount": 0,
            "deadClickCount": 0,
            "errorClickCount": 0,
            "refreshRageCount": 0,
            "pageCount": 2,
            "clickCount": 3,
            "customEventCount": 0,
            "customSignalCount": 0,
            "customSignalFrustrationCount": 0,
            "hasError": true,
            "triggerReason": "Always",
            "samplePercentageAtCapture": 100.0,
            "entryUrl": "https://shop.example.com",
            "exitUrl": "https://shop.example.com/checkout",
            "routes": ["/checkout"],
            "customSignalNames": []
        })],
    )
    .await?;

    // Service + Surviving TelemetryException + Merged child TelemetryException.
    let service_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'checkout', 'checkout', NOW(), NOW())"#,
    )
    .bind(service_id)
    .bind(w.project)
    .execute(&pool)
    .await?;

    let survivor_exc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryException"
           ("_id", "version", "projectId", "primaryEntityId", "fingerprint", "exceptionType", "message", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'TypeError', 'Cannot read properties of null', NOW(), NOW())"#,
    )
    .bind(survivor_exc_id)
    .bind(w.project)
    .bind(service_id)
    .bind(survivor_fp)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "TelemetryException"
           ("_id", "version", "projectId", "primaryEntityId", "fingerprint", "exceptionType", "message",
            "mergedIntoTelemetryExceptionId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'TypeError', 'Merged duplicate', $5, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(w.project)
    .bind(service_id)
    .bind(merged_fp)
    .bind(survivor_exc_id)
    .execute(&pool)
    .await?;

    let pb = w
        .playbook(
            "Preserve evidence",
            json!([{ "id": "ev-1", "action": "Preserve Evidence", "config": {} }]),
        )
        .await?;

    // Run twice to verify RumSessionPin idempotency!
    let run1 = w.start_on_case(w.case, pb).await?;
    assert_eq!(w.run_queued_playbooks().await?, 1);
    let (status1, _, results1, _) = w.run_row(run1).await?;
    assert_eq!(status1, "Succeeded", "{results1}");

    let run2 = w.start_on_case(w.case, pb).await?;
    assert_eq!(w.run_queued_playbooks().await?, 1);
    let (status2, _, _, _) = w.run_row(run2).await?;
    assert_eq!(status2, "Succeeded");

    let evidence_uids: Vec<String> = sqlx::query_scalar(
        r#"SELECT "eventUid" FROM "SecurityCaseEvidence" WHERE "securityCaseId" = $1"#,
    )
    .bind(w.case)
    .fetch_all(&pool)
    .await?;
    assert_eq!(evidence_uids, vec![event_uid.to_string()]);

    let pin_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "RumSessionPin"
           WHERE "projectId" = $1 AND "rumApplicationId" = $2 AND "sessionId" = $3"#,
    )
    .bind(w.project)
    .bind(rum_app_id)
    .bind(session_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(pin_count, 1, "RumSessionPin must be idempotent across runs");

    let notes: Vec<String> = sqlx::query_scalar(
        r#"SELECT "note" FROM "SecurityCaseNote" WHERE "securityCaseId" = $1 ORDER BY "createdAt" ASC"#,
    )
    .bind(w.case)
    .fetch_all(&pool)
    .await?;
    assert!(!notes.is_empty());
    let note = &notes[0];
    assert!(
        note.contains(&format!("/traces/view/{trace_id}?spanId={span_id}")),
        "expected trace link in note: {note}"
    );
    assert!(
        note.contains(&format!("/rum/{rum_app_id}/session-replay/{session_id}"))
            && note.contains("kept past its retention"),
        "expected pinned session replay link in note: {note}"
    );
    assert!(
        note.contains(&format!("/exceptions/{survivor_exc_id}"))
            && note.contains("TypeError: Cannot read properties of null"),
        "expected surviving merged exception link in note: {note}"
    );

    Ok(())
}

/// 5. `Fix with AI` skips when AI is disabled, queues `FixException` `AIRun`s (clearing
/// `aiFixDeclinedAt` and deduplicating active runs), and handles Data Security cases with
/// Terraform-declared groups (`AIRun`) and console-made stores (`Waiting for a person:`).
#[tokio::test]
async fn fix_with_ai_queues_exception_fix_and_data_security_fixes_and_skips_when_unready(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);
    let w = world(&pool, Some(ch.clone())).await?;
    let now = Utc::now();

    let service_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'billing-api', 'billing-api', NOW(), NOW())"#,
    )
    .bind(service_id)
    .bind(w.project)
    .execute(&pool)
    .await?;

    let exc_id = Uuid::new_v4();
    let exc_fp = "fp-billing-sqli";
    sqlx::query(
        r#"INSERT INTO "TelemetryException"
           ("_id", "version", "projectId", "primaryEntityId", "fingerprint", "exceptionType", "message",
            "aiFixDeclinedAt", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'SqlError', 'Invalid SQL syntax', NOW(), NOW(), NOW())"#,
    )
    .bind(exc_id)
    .bind(w.project)
    .bind(service_id)
    .bind(exc_fp)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "entities" = $2, "firstDetectedAt" = $3, "lastDetectedAt" = $3
           WHERE "_id" = $1"#,
    )
    .bind(w.case)
    .bind(json!([{ "type": "IP Address", "value": "198.51.100.88" }]))
    .bind(now)
    .execute(&pool)
    .await?;

    store_ch(
        &ch,
        "SecurityEventItemV1",
        &[json!({
            "projectId": w.project.to_string(),
            "primaryEntityId": "",
            "primaryEntityType": null,
            "time": format_clickhouse_datetime64(now),
            "eventUid": "ev-fix-exc-1",
            "categoryUid": 6,
            "categoryName": "Application Activity",
            "classUid": 6002,
            "className": "HTTP Activity",
            "activityName": "POST /pay",
            "severityId": 4,
            "severityName": "High",
            "statusName": "Failure",
            "message": "SQL error on /pay",
            "vendorName": "OneUptime",
            "productName": "App",
            "ruleId": "r1",
            "ruleName": "SQLi",
            "mitreTactics": [],
            "mitreTechniques": [],
            "principalUser": "",
            "principalHost": "",
            "principalIp": "198.51.100.88",
            "principalProcess": "",
            "processName": "",
            "processPath": "",
            "processCommandLine": "",
            "parentProcessName": "",
            "parentProcessPath": "",
            "parentProcessCommandLine": "",
            "targetUser": "",
            "targetHost": "",
            "targetIp": "",
            "targetPort": 0,
            "targetResource": "",
            "observables": ["198.51.100.88"],
            "traceId": "trace-fix-1",
            "spanId": "span-fix-1",
            "sessionId": "",
            "requestOutcome": "Exception",
            "attributes": { "oneuptime.exception.fingerprint": exc_fp },
            "retentionDate": format_clickhouse_datetime(now + ChronoDuration::days(30)),
            "_id": Uuid::new_v4().to_string(),
            "createdAt": format_clickhouse_datetime(now)
        })],
    )
    .await?;

    let pb = w
        .playbook(
            "Fix with AI",
            json!([{ "id": "fix-1", "action": "Fix With AI", "config": {} }]),
        )
        .await?;

    // Part A: AI disabled on project -> skipped cleanly, zero AIRuns.
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = FALSE WHERE "_id" = $1"#)
        .bind(w.project)
        .execute(&pool)
        .await?;
    let run_off = w.start_on_case(w.case, pb).await?;
    assert_eq!(w.run_queued_playbooks().await?, 1);
    let (status_off, _, results_off, _) = w.run_row(run_off).await?;
    assert_eq!(status_off, "Succeeded");
    assert_eq!(results_off[0]["status"], "Skipped");
    assert!(
        results_off[0]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("OneUptime AI is turned off"),
        "{results_off}"
    );
    let ai_runs_off: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIRun" WHERE "projectId" = $1"#)
            .bind(w.project)
            .fetch_one(&pool)
            .await?;
    assert_eq!(ai_runs_off, 0);

    // Part B: Enable AI + LLM provider + GitHub App installation + connected CodeRepository + online project Runner.
    sqlx::query(
        r#"UPDATE "Project"
           SET "enableAi" = TRUE, "useGlobalRunners" = FALSE, "gitHubAppInstallationId" = '123456'
           WHERE "_id" = $1"#,
    )
    .bind(w.project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "LlmProvider"
           ("_id", "version", "projectId", "name", "slug", "llmType", "modelName", "apiKey", "isDefault", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'OpenAI', 'openai', 'OpenAI', 'gpt-5', 'sk-test', TRUE, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(w.project)
    .execute(&pool)
    .await?;

    let runner_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runner"
           ("_id", "version", "projectId", "name", "slug", "key", "connectionStatus", "lastAlive",
            "canRunCodeFixes", "takesCodeFixes", "isProjectDefault", "isGlobalRunner", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Project Runner', 'proj-runner', 'rk-test', 'Connected', NOW(),
                   TRUE, TRUE, TRUE, FALSE, NOW(), NOW())"#,
    )
    .bind(runner_id)
    .bind(w.project)
    .execute(&pool)
    .await?;

    let repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository"
           ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName",
            "repositoryName", "gitHubAppInstallationId", "runnerId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'billing-api', 'billing-api', 'GitHub', 'acme', 'billing-api',
                   '123456', $3, NOW(), NOW())"#,
    )
    .bind(repo_id)
    .bind(w.project)
    .bind(runner_id)
    .execute(&pool)
    .await?;

    let run_exc = w.start_on_case(w.case, pb).await?;
    assert_eq!(w.run_queued_playbooks().await?, 1);
    let (status_exc, _, results_exc, _) = w.run_row(run_exc).await?;
    let exc_feed_details: Vec<String> = sqlx::query_scalar(
        r#"SELECT COALESCE("moreInformationInMarkdown", '') FROM "SecurityCaseFeed"
           WHERE "securityCaseId" = $1 ORDER BY "createdAt" DESC"#,
    )
    .bind(w.case)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        status_exc, "Succeeded",
        "{results_exc} / {exc_feed_details:?}"
    );
    assert_eq!(
        results_exc[0]["status"], "Succeeded",
        "{results_exc} / {exc_feed_details:?}"
    );

    type AiRunSummary = (String, Option<String>, Option<Uuid>, Option<Uuid>);
    let exc_runs: Vec<AiRunSummary> = sqlx::query_as(
        r#"SELECT "runType", "codeFixTaskType", "triggeredBySecurityCaseId", "triggeredByTelemetryExceptionId"
           FROM "AIRun" WHERE "projectId" = $1"#,
    )
    .bind(w.project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(exc_runs.len(), 1);
    assert_eq!(exc_runs[0].0, "CodeFix");
    assert_eq!(exc_runs[0].1.as_deref(), Some("FixException"));
    assert_eq!(exc_runs[0].2, Some(w.case));
    assert_eq!(exc_runs[0].3, Some(exc_id));

    let declined_after: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "aiFixDeclinedAt" FROM "TelemetryException" WHERE "_id" = $1"#,
    )
    .bind(exc_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        declined_after.is_none(),
        "aiFixDeclinedAt must be cleared when playbook queues fix"
    );

    // Running again while the AIRun is active must skip without duplicating AIRun.
    let run_dup = w.start_on_case(w.case, pb).await?;
    assert_eq!(w.run_queued_playbooks().await?, 1);
    let (_, _, results_dup, _) = w.run_row(run_dup).await?;
    assert_eq!(results_dup[0]["status"], "Skipped", "{results_dup}");
    let exc_run_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AIRun" WHERE "triggeredByTelemetryExceptionId" = $1"#,
    )
    .bind(exc_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(exc_run_count, 1);

    // Part C: Data Security case with a Terraform-declared group + a console-made store!
    let ds_case = create_case(
        &w.service,
        w.project,
        w.new_status,
        w.medium_priority,
        "Data Security",
        "Public S3 buckets",
    )
    .await?;
    w.take_queued("").await?;

    let tf_store = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore"
           ("_id", "version", "projectId", "name", "storeKey", "kind", "cloudTags", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'tf-exports-bucket', 'aws:s3:tf-exports-bucket', 'S3Bucket',
                   '{"managed-by": "terraform", "repo": "acme/billing-api"}'::jsonb, NOW(), NOW())"#,
    )
    .bind(tf_store)
    .bind(w.project)
    .execute(&pool)
    .await?;

    let console_store = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore"
           ("_id", "version", "projectId", "name", "storeKey", "kind", "cloudTags", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'hand-clicked-bucket', 'aws:s3:hand-clicked-bucket', 'S3Bucket',
                   '{}'::jsonb, NOW(), NOW())"#,
    )
    .bind(console_store)
    .bind(w.project)
    .execute(&pool)
    .await?;

    let group_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssueGroup"
           ("_id", "version", "projectId", "groupKey", "checkId", "cause", "name", "facts",
            "issueCount", "openIssueCount", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'grp-public-s3', 's3-public-access', 'Tags', 'Public exports module',
                   $3, 1, 1, NOW(), NOW())"#,
    )
    .bind(group_id)
    .bind(w.project)
    .bind(json!({
        "checkId": "s3-public-access",
        "cause": "Tags",
        "tag": ["repo", "acme/billing-api"],
        "tagRole": "Component",
        "code": {
            "repositoryId": repo_id.to_string(),
            "repositoryName": "acme/billing-api",
            "paths": ["terraform/exports.tf"],
            "codeKind": "Terraform",
            "reason": "named-by-tag"
        }
    }))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue"
           ("_id", "version", "projectId", "dataStoreId", "dataSecurityIssueGroupId", "securityCaseId",
            "issueKey", "checkId", "title", "severity", "status", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, 'issue-tf-1', 's3-public-access', 'Public S3 bucket', 'Critical', 'Open', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(w.project)
    .bind(tf_store)
    .bind(group_id)
    .bind(ds_case)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue"
           ("_id", "version", "projectId", "dataStoreId", "securityCaseId",
            "issueKey", "checkId", "title", "severity", "status", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'issue-console-1', 's3-public-access', 'Public console bucket', 'Critical', 'Open', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(w.project)
    .bind(console_store)
    .bind(ds_case)
    .execute(&pool)
    .await?;

    let run_ds = w.start_on_case(ds_case, pb).await?;
    assert_eq!(w.run_queued_playbooks().await?, 1);
    let (status_ds, _, results_ds, _) = w.run_row(run_ds).await?;
    assert_eq!(status_ds, "Succeeded", "{results_ds}");
    assert_eq!(results_ds[0]["status"], "Succeeded", "{results_ds}");
    let ds_feed_details: Vec<String> = sqlx::query_scalar(
        r#"SELECT COALESCE("moreInformationInMarkdown", '') FROM "SecurityCaseFeed"
           WHERE "securityCaseId" = $1 ORDER BY "createdAt" DESC"#,
    )
    .bind(ds_case)
    .fetch_all(&pool)
    .await?;
    let details_ds = ds_feed_details.join("\n");
    assert!(
        details_ds.contains("Waiting for a person:") && details_ds.contains("hand-clicked-bucket"),
        "expected console-made store to wait for a person: {details_ds}"
    );

    type GroupTask = (Uuid, Option<Uuid>, Value);
    let ds_runs: Vec<GroupTask> = sqlx::query_as(
        r#"SELECT "_id", "codeRepositoryId", "taskContext" FROM "AIRun"
           WHERE "triggeredBySecurityCaseId" = $1"#,
    )
    .bind(ds_case)
    .fetch_all(&pool)
    .await?;
    assert_eq!(ds_runs.len(), 1, "expected 1 AIRun for Terraform group");
    // OneUptime AI is told what to fix and where, as from the button on the group's issues.
    assert_eq!(ds_runs[0].1, Some(repo_id));
    let request = ds_runs[0].2["infrastructureFix"]["request"]
        .as_str()
        .unwrap_or_default();
    assert!(
        request.contains("tf-exports-bucket") && request.contains("terraform/exports.tf"),
        "{:?}",
        ds_runs[0].2
    );
    let group_code_task: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "codeTaskId" FROM "DataSecurityIssueGroup" WHERE "_id" = $1"#)
            .bind(group_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(group_code_task, Some(ds_runs[0].0));

    Ok(())
}

/// 6. `Notify Data Store Owners` emails each direct & accepted-team owner once across all stores
/// they own, skips unaccepted team invitees, and notes unowned stores in step details.
#[tokio::test]
async fn notify_data_store_owners_emails_deduplicated_owners_and_lists_unowned_stores() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool, None).await?;

    let data_team = insert_team(&pool, w.project, "Data Engineering", "SecurityViewer").await?;
    // Ana is already in project; add Ana (accepted), Ben (accepted), and Cara (NOT accepted) to Data Eng.
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, $2, $3, TRUE, NOW(), NOW(), 1),
                  (gen_random_uuid(), $1, $2, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(w.project)
    .bind(data_team)
    .bind(w.ana)
    .bind(w.ben)
    .execute(&pool)
    .await?;
    let _cara = insert_person(
        &pool,
        w.project,
        data_team,
        "Cara Pending",
        "cara@acme.test",
        false,
    )
    .await?;

    let customers_db = Uuid::new_v4();
    let analytics_bucket = Uuid::new_v4();
    let orphan_lake = Uuid::new_v4();
    for (id, name, key, sensitivity) in [
        (
            customers_db,
            "customers-db",
            "pg:prod/customers-db",
            "Restricted",
        ),
        (
            analytics_bucket,
            "analytics-bucket",
            "s3:analytics-bucket",
            "Confidential",
        ),
        (orphan_lake, "orphan-lake", "s3:orphan-lake", "Internal"),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStore"
               ("_id", "version", "projectId", "name", "storeKey", "kind", "sensitivity", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'S3Bucket', $5, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(w.project)
        .bind(name)
        .bind(key)
        .bind(sensitivity)
        .execute(&pool)
        .await?;
    }

    // customers-db owned by Ana directly + Data Eng team (Ana, Ben, unaccepted Cara).
    // analytics-bucket owned by Ana directly.
    // orphan-lake has no owners.
    sqlx::query(
        r#"INSERT INTO "DataStoreOwnerUser" ("_id", "version", "projectId", "dataStoreId", "userId", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), 1, $1, $2, $4, NOW(), NOW()),
                  (gen_random_uuid(), 1, $1, $3, $4, NOW(), NOW())"#,
    )
    .bind(w.project)
    .bind(customers_db)
    .bind(analytics_bucket)
    .bind(w.ana)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "DataStoreOwnerTeam" ("_id", "version", "projectId", "dataStoreId", "teamId", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), 1, $1, $2, $3, NOW(), NOW())"#,
    )
    .bind(w.project)
    .bind(customers_db)
    .bind(data_team)
    .execute(&pool)
    .await?;

    sqlx::query(r#"UPDATE "SecurityCase" SET "entities" = $2 WHERE "_id" = $1"#)
        .bind(w.case)
        .bind(json!([
            { "type": "Data Store", "value": "data-store:pg:prod/customers-db" },
            { "type": "Data Store", "value": "data-store:s3:analytics-bucket" },
            { "type": "Data Store", "value": "data-store:s3:orphan-lake" },
            { "type": "User", "value": "Иванов Пётр" },
            { "type": "User", "value": "山田太郎" },
            { "type": "Host", "value": "王小明的电脑" }
        ]))
        .execute(&pool)
        .await?;

    let pb = w
        .playbook(
            "Notify store owners",
            json!([
                { "id": "notify-ds", "action": "Notify Data Store Owners", "config": {} },
                { "id": "note", "action": "Add Case Note", "config": { "note": "They know." } }
            ]),
        )
        .await?;
    let run = w.start_on_case(w.case, pb).await?;
    assert_eq!(w.run_queued_playbooks().await?, 1);

    let (status, _, results, _) = w.run_row(run).await?;
    assert_eq!(status, "Succeeded", "{results}");
    assert_eq!(results[0]["status"], "Succeeded");
    assert_eq!(
        results[0]["message"].as_str(),
        Some("Emailed 2 owners of 2 data stores.")
    );
    assert_eq!(results[1]["status"], "Succeeded", "{results}");
    let notify_details: Vec<String> = sqlx::query_scalar(
        r#"SELECT COALESCE("moreInformationInMarkdown", '') FROM "SecurityCaseFeed"
           WHERE "securityCaseId" = $1 ORDER BY "createdAt" DESC"#,
    )
    .bind(w.case)
    .fetch_all(&pool)
    .await?;
    let details = notify_details.join("\n");
    assert!(
        details.contains("orphan-lake") && details.contains("has no owner"),
        "expected unowned store reported in details: {details}"
    );

    let sent = w.mailbox.0.lock().clone();
    assert_eq!(
        sent.len(),
        2,
        "expected exactly 2 emails (Ana + Ben): {sent:?}"
    );
    let ana_mail = sent
        .iter()
        .find(|m| m.to == "ana@acme.test")
        .ok_or("missing email to Ana")?;
    assert!(
        ana_mail.html.contains("customers-db") && ana_mail.html.contains("analytics-bucket"),
        "Ana's single email must list both stores: {}",
        ana_mail.html
    );
    let ben_mail = sent
        .iter()
        .find(|m| m.to == "ben@acme.test")
        .ok_or("missing email to Ben")?;
    assert!(
        ben_mail.html.contains("customers-db") && !ben_mail.html.contains("analytics-bucket"),
        "Ben's email must list only customers-db: {}",
        ben_mail.html
    );
    assert!(
        sent.iter().all(|m| m.to != "cara@acme.test"),
        "unaccepted invitee Cara must NOT be emailed"
    );

    Ok(())
}
