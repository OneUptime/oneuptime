//! Playbook runs on a test PostgreSQL, as the server runs them (#14511): a run is started through
//! its hooks as the Dashboard starts it, the server's registry runs the job its start queued -
//! `SecurityPlaybooks:RunPlaybook` - and `SecurityPlaybooks:RecoverRuns`, and each test looks at
//! what was done: the case's priority, notes, tasks and labels, the run's steps as the Dashboard
//! reads them, the lines on the case's timeline, the people asked to approve, the approval posted
//! to the case's channels and the jobs queued - never at what a job reported.
//!
//! The project: Ana (Security Admin) starts the runs; Ben (on SOC, a Security Member) may approve
//! them. The steps that read threat intel and security events read the test ClickHouse.

// A security event's row, as ClickHouse keeps it, is a large `json!`.
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::{Json, Router};
use chrono::{Duration as ChronoDuration, Utc};
use ou_base_api::pg_auth::props_of_person_in_project;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient};
use ou_db_pg::testing::Outage;
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, PlaybookApproval, WorkspaceChannelNameSource, WorkspaceChannelsCreated,
    WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessagesOfMany, WorkspaceMessaging,
    WorkspacePostedMessage, WorkspaceRecord, WorkspaceRecordChannel,
};
use ou_db_pg::{
    find_table, CreateBy, DbError, InteractionProps, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_incidents::hooks::IncidentsHookDeps;
use ou_domain_platform::security_case_ai_runs::AiStep;
use ou_domain_platform::security_case_notifications::SECURITY_CASE_NOTIFICATION_JOB;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_security::executors::NO_RUN_MESSAGE;
use ou_domain_security::playbook::engine::{
    INTERRUPTED_MESSAGE, RECOVER_RUNS_JOB, RUN_PLAYBOOK_JOB,
};
use ou_domain_security::playbook::run_hooks::{
    start_ai_step_run, start_one_step_run, OneStepRunRequest,
};
use ou_jobs::PgJobQueue;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::playbook_approval::{read_run_approval, ApprovalWords, StoredRun};
use ou_notifications::slack::SlackClient;
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry, JobExecutionResult};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

mod data_exposure;
mod disabled;
mod own_faults;
mod signed_webhooks;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "security-playbook-runs-test-secret";
const STEP_CHECK_JOB: &str = "SecurityCases:CheckResponseStepsNow";

// ---------------------------------------------------------------------------------------
// Mail that is kept, and approvals posted to channels that are kept
// ---------------------------------------------------------------------------------------

/// What was sent, and whether the code that sends ends on an error of its own.
#[derive(Debug, Default)]
struct Mailbox(Mutex<Vec<EmailMessage>>, AtomicBool);

#[derive(Debug)]
struct ToMailbox(Arc<Mailbox>);

#[async_trait]
impl MailTransport for ToMailbox {
    fn provider_name(&self) -> &'static str {
        "Mailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        if self.0 .1.load(Ordering::Relaxed) {
            std::panic::resume_unwind(Box::new("index out of bounds"));
        }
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

/// What the runs posted to the case's channels: the approvals, and the runs whose approval
/// messages were drawn again.
#[derive(Debug, Default)]
struct Channels {
    approvals: Mutex<Vec<PlaybookApproval>>,
    refreshed: Mutex<Vec<String>>,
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

    async fn post_playbook_approval(&self, approval: &PlaybookApproval) -> usize {
        self.approvals.lock().push(approval.clone());
        1
    }

    async fn refresh_playbook_approvals(&self, _project_id: &str, run_id: &str) {
        self.refreshed.lock().push(run_id.to_string());
    }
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
    project: Uuid,
    case: Uuid,
    high: Uuid,
    soc: Uuid,
    ana: Uuid,
    ben: Uuid,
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
    let email = email_of(name.split(' ').next().unwrap_or(name));
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "isEmailVerified", "timezone", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, 'Europe/Berlin', NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(name)
    .bind(&email)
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
    .bind(&email)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn priority(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    flag: &str,
    order: i16,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let sql = format!(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "{flag}", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, '#ef4444', TRUE, $5, NOW(), NOW())"#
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
    priority(pool, project, "Critical", "isCriticalPriority", 1).await?;
    let high = priority(pool, project, "High", "isHighPriority", 2).await?;
    let medium = priority(pool, project, "Medium", "isMediumPriority", 3).await?;
    priority(pool, project, "Low", "isLowPriority", 4).await?;
    let new_status = status(pool, project, "New", "isNewStatus", 1).await?;
    status(pool, project, "Investigating", "isAcknowledgedStatus", 2).await?;
    status(pool, project, "Closed", "isClosedStatus", 3).await?;
    let security = team(pool, project, "Security", "SecurityAdmin").await?;
    let soc = team(pool, project, "SOC", "SecurityMember").await?;
    let ana = person(pool, project, security, "Ana Lee").await?;
    let ben = person(pool, project, soc, "Ben Ito").await?;

    let mut hooks = PgHookRegistry::new();
    // The incident hooks number an incident a step declares, and give it its state.
    ou_domain_incidents::hooks::register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false).with_postgres(pool.clone()),
    )?;
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    let channels = Arc::new(Channels::default());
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

    // The case, opened by OneUptime through its hooks.
    let mut record: PgRow = Map::new();
    for (key, value) in [
        ("projectId", json!(project)),
        ("title", json!("Odd [sign-ins] on *db-1*")),
        ("source", json!("Manual")),
        ("securityCasePriorityId", json!(medium)),
        ("securityCaseStatusId", json!(new_status)),
    ] {
        record.insert(key.to_string(), value);
    }
    let created = service
        .create(
            find_table("SecurityCase").ok_or("SecurityCase")?,
            record,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let case = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::try_parse(id).ok())
        .ok_or("the case has an id")?;
    let world = World {
        pool: pool.clone(),
        service,
        mailbox,
        channels,
        deps,
        project,
        case,
        high,
        soc,
        ana,
        ben,
    };
    // What opening the case queued is not what these tests look at.
    world.queued("").await?;
    Ok(world)
}

impl World {
    /// What `user` may do in the project, as the server reads it for them.
    async fn props(&self, user: Uuid) -> TestResult<InteractionProps> {
        Ok(
            props_of_person_in_project(&self.pool, &user.to_string(), &self.project.to_string())
                .await?,
        )
    }

    /// A playbook of `steps`, as the Dashboard saved it.
    async fn playbook(&self, name: &str, steps: Value) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityPlaybook" ("_id", "version", "projectId", "name", "steps",
                   "trigger", "isEnabled", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'Manual', TRUE, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(name)
        .bind(steps)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Ana runs `playbook` on the case from its page, as the Dashboard does.
    async fn start(&self, playbook: Uuid) -> Result<Uuid, DbError> {
        let props = self
            .props(self.ana)
            .await
            .map_err(|error| DbError::Database(error.to_string()))?;
        let mut record: PgRow = Map::new();
        record.insert("projectId".into(), json!(self.project));
        record.insert("securityCaseId".into(), json!(self.case));
        record.insert("securityPlaybookId".into(), json!(playbook));
        let table = find_table("SecurityPlaybookRun")
            .ok_or_else(|| DbError::Database("SecurityPlaybookRun".to_string()))?;
        let created = self
            .service
            .create(table, record, &props, Vec::new())
            .await?;
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::try_parse(id).ok())
            .ok_or_else(|| DbError::Database("the run has no id".to_string()))
    }

    /// The jobs named `name` (every job for `""`) queued since the last look: their whole
    /// payload, as the worker hands it to a job. The queue is emptied.
    async fn queued(&self, name: &str) -> TestResult<Vec<Value>> {
        let rows: Vec<Value> =
            sqlx::query_scalar(r#"SELECT "payload" FROM "ou_jobs" ORDER BY "id""#)
                .fetch_all(&self.pool)
                .await?;
        sqlx::query(r#"DELETE FROM "ou_jobs""#)
            .execute(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .filter(|payload| name.is_empty() || payload["jobName"] == name)
            .collect())
    }

    /// Runs `job` with `payload` as the server's registry resolves it.
    async fn run(&self, job: &str, payload: Value) -> Result<JobExecutionResult, HandlerError> {
        let mut registry = DomainExecutorRegistry::ported_only();
        ou_workers::register_executors(&mut registry, &self.deps);
        ou_domain_platform::register_executors(&mut registry, &self.deps);
        ou_domain_security::register_executors(&mut registry, &self.deps);
        let spec = find_job_spec(job, false)
            .ok_or_else(|| HandlerError::Failed(format!("{job} is in the catalog")))?;
        assert!(registry.runs(spec), "{job} runs on the server");
        let ctx = WorkerJobContext::new(job, spec.queue, payload, JobDeadline::none());
        registry.resolve(spec).execute(spec, &ctx).await
    }

    /// Runs every playbook run queued since the last look, as the worker does; how many.
    async fn run_queued(&self) -> TestResult<usize> {
        let jobs = self.queued(RUN_PLAYBOOK_JOB).await?;
        for payload in &jobs {
            self.run(RUN_PLAYBOOK_JOB, payload.clone()).await?;
        }
        Ok(jobs.len())
    }

    /// The run as the Dashboard reads it: its status, where it is, its steps' results and why it
    /// failed.
    async fn run_row(&self, run: Uuid) -> TestResult<(String, i32, Value, Option<String>)> {
        Ok(sqlx::query_as(
            r#"SELECT "status", "currentStepIndex", "stepResults", "errorMessage"
               FROM "SecurityPlaybookRun" WHERE "_id" = $1"#,
        )
        .bind(run)
        .fetch_one(&self.pool)
        .await?)
    }

    /// The statuses of the run's steps, in order.
    async fn step_statuses(&self, run: Uuid) -> TestResult<Vec<String>> {
        let (_, _, results, _) = self.run_row(run).await?;
        Ok(results
            .as_array()
            .into_iter()
            .flatten()
            .map(|result| result["status"].as_str().unwrap_or_default().to_string())
            .collect())
    }

    /// The case's timeline lines of `kind`, oldest first.
    async fn lines(&self, kind: &str) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "feedInfoInMarkdown" FROM "SecurityCaseFeed"
               WHERE "securityCaseId" = $1 AND "securityCaseFeedEventType" = $2
               ORDER BY "createdAt", "_id""#,
        )
        .bind(self.case)
        .bind(kind)
        .fetch_all(&self.pool)
        .await?)
    }

    async fn notes(&self) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "note" FROM "SecurityCaseNote" WHERE "securityCaseId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt", "_id""#,
        )
        .bind(self.case)
        .fetch_all(&self.pool)
        .await?)
    }

    async fn tasks(&self) -> TestResult<Vec<(String, Option<Uuid>)>> {
        Ok(sqlx::query_as(
            r#"SELECT "title", "assignedToUserId" FROM "SecurityCaseTask"
               WHERE "securityCaseId" = $1 AND "deletedAt" IS NULL ORDER BY "title""#,
        )
        .bind(self.case)
        .fetch_all(&self.pool)
        .await?)
    }

    async fn label(&self, name: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#000000', NOW(), NOW())"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(name)
        .bind(format!("label-{}", id.simple()))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Approves the step the run waits at as Ben, as `SecurityPlaybookRunDecision.decide` does on
    /// PostgreSQL: the step's approval written, the step pending, the run queued again.
    async fn approve(&self, run: Uuid) -> TestResult {
        let (_, index, mut results, _) = self.run_row(run).await?;
        let step = results
            .get_mut(usize::try_from(index)?)
            .ok_or("the step waiting")?;
        step["status"] = json!("Pending");
        step["approval"] = json!({
            "decision": "Approved",
            "decidedByUserId": self.ben.to_string(),
            "decidedAt": "2026-12-17T10:00:00.000Z",
        });
        sqlx::query(
            r#"UPDATE "SecurityPlaybookRun" SET "status" = 'Queued', "stepResults" = $2, "updatedAt" = NOW()
               WHERE "_id" = $1 AND "status" = 'Waiting for Approval'"#,
        )
        .bind(run)
        .bind(&results)
        .execute(&self.pool)
        .await?;
        let job = ou_jobs::EnqueueJob::new(
            "Worker",
            json!({
                "jobName": RUN_PLAYBOOK_JOB,
                "isScheduledRun": false,
                "dueAt": "2026-12-17T10:00:00.000Z",
                "data": { "projectId": self.project.to_string(), "runId": run.to_string() },
            }),
        );
        PgJobQueue::new(self.pool.clone()).enqueue(&job).await?;
        Ok(())
    }
}

fn step(id: &str, action: &str, config: Value) -> Value {
    json!({ "id": id, "action": action, "config": config })
}

// ---------------------------------------------------------------------------------------
// A run's steps
// ---------------------------------------------------------------------------------------

/// A run started from the case is queued; its job takes the steps in order - each changes the
/// case as it says, through the case's own records - records what each did, and ends the run as
/// done, on the case's timeline. The same job delivered twice runs the run once.
#[tokio::test]
async fn a_run_takes_its_steps_in_order_and_records_what_each_did() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    let urgent = w.label("Urgent").await?;
    let playbook = w
        .playbook(
            "Triage",
            json!([
                step("priority", "Set Case Priority", json!({ "priorityId": w.high })),
                step("note", "Add Case Note", json!({ "note": "Look at {{case.title}} ({{case.priority}})." })),
                step("tasks", "Add Case Tasks", json!({ "tasks": ["Check the host", "Reset the password"], "assigneeUserId": w.ben })),
                step("labels", "Add Case Labels", json!({ "labelIds": [urgent] })),
                step("assign", "Assign Case", json!({ "teamId": w.soc })),
            ]),
        )
        .await?;
    let run = w.start(playbook).await?;

    // Started, queued, and nothing done yet.
    let jobs = w.queued(RUN_PLAYBOOK_JOB).await?;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0]["data"]["runId"], json!(run.to_string()));
    let (status, index, results, _) = w.run_row(run).await?;
    assert_eq!((status.as_str(), index), ("Queued", 0));
    assert_eq!(results.as_array().map(Vec::len), Some(5));
    assert_eq!(
        w.lines("PlaybookRun").await?,
        ["▶️ Started playbook **Triage** by hand."]
    );
    let started_by: (String, Option<Uuid>) = sqlx::query_as(
        r#"SELECT "trigger", "triggeredByUserId" FROM "SecurityPlaybookRun" WHERE "_id" = $1"#,
    )
    .bind(run)
    .fetch_one(&pool)
    .await?;
    assert_eq!(started_by, ("Manual".to_string(), Some(w.ana)));

    w.run(RUN_PLAYBOOK_JOB, jobs[0].clone()).await?;

    let (status, index, results, error) = w.run_row(run).await?;
    assert_eq!((status.as_str(), index, error), ("Succeeded", 5, None));
    assert_eq!(w.step_statuses(run).await?, ["Succeeded"; 5]);
    for result in results.as_array().into_iter().flatten() {
        assert!(result["startedAt"].is_string() && result["completedAt"].is_string());
    }
    assert_eq!(
        results[0]["message"],
        json!("Set the priority to **High**.")
    );
    assert_eq!(
        results[2]["message"],
        json!("Added 2 tasks for **Ben Ito**.")
    );
    let case: (Option<Uuid>, Option<Uuid>) = sqlx::query_as(
        r#"SELECT "securityCasePriorityId", "assignedToTeamId" FROM "SecurityCase" WHERE "_id" = $1"#,
    )
    .bind(w.case)
    .fetch_one(&pool)
    .await?;
    assert_eq!(case, (Some(w.high), Some(w.soc)));
    // The note names the case as it was when the step ran: what in its title would make a link
    // or a tag is kept as text, as Node's `templateText` keeps it.
    assert_eq!(
        w.notes().await?,
        ["Look at Odd \\[sign-ins\\] on *db-1* (High)."]
    );
    assert_eq!(
        w.tasks().await?,
        [
            ("Check the host".to_string(), Some(w.ben)),
            ("Reset the password".to_string(), Some(w.ben)),
        ]
    );
    let labelled: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityCaseLabel" WHERE "securityCaseId" = $1 AND "labelId" = $2"#,
    )
    .bind(w.case)
    .bind(urgent)
    .fetch_one(&pool)
    .await?;
    assert_eq!(labelled, 1);
    // A change of the case says itself; the labels step's line is the run's.
    assert_eq!(w.lines("PriorityChanged").await?.len(), 1);
    assert_eq!(
        w.lines("PlaybookStep").await?,
        ["⚙️ **Triage**, step 4 (Add labels): Added the labels **Urgent**."]
    );
    assert_eq!(
        w.lines("PlaybookRun").await?,
        [
            "▶️ Started playbook **Triage** by hand.",
            "🏁 Playbook **Triage** finished: 5 steps ran.",
        ]
    );
    let counted: (i32, bool) = sqlx::query_as(
        r#"SELECT "runCount", "lastRunAt" IS NOT NULL FROM "SecurityPlaybook" WHERE "_id" = $1"#,
    )
    .bind(playbook)
    .fetch_one(&pool)
    .await?;
    assert_eq!(counted, (1, true));
    // The steps it took asked for the case's Response Plan steps to be checked.
    assert!(!w.queued(STEP_CHECK_JOB).await?.is_empty());

    // The same job, delivered again, finds the run done and does nothing.
    w.run(RUN_PLAYBOOK_JOB, jobs[0].clone()).await?;
    assert_eq!(w.notes().await?.len(), 1);
    assert_eq!(w.lines("PlaybookRun").await?.len(), 2);
    // A job that names no run is refused, as Node refused it.
    let refused = w
        .run(
            RUN_PLAYBOOK_JOB,
            json!({ "jobName": RUN_PLAYBOOK_JOB, "data": {} }),
        )
        .await;
    assert!(matches!(refused, Err(HandlerError::Failed(ref why)) if why == NO_RUN_MESSAGE));
    Ok(())
}

/// A playbook runs on a case once at a time, a person may only cancel a run, and a cancelled run
/// is stopped where it is - its queued job does nothing.
#[tokio::test]
async fn a_run_is_started_once_at_a_time_and_can_only_be_cancelled() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    let playbook = w
        .playbook(
            "Notes",
            json!([step("note", "Add Case Note", json!({ "note": "Hello" }))]),
        )
        .await?;
    let run = w.start(playbook).await?;
    let again = w.start(playbook).await;
    assert!(
        matches!(again, Err(DbError::BadData(ref why)) if why == "This playbook is already running on this case. Wait for it to finish, or cancel it first.")
    );
    let empty = w.playbook("Empty", json!([])).await?;
    assert!(
        matches!(w.start(empty).await, Err(DbError::BadData(ref why)) if why == "This playbook has no steps yet. Add a step before running it.")
    );

    let table = find_table("SecurityPlaybookRun").ok_or("SecurityPlaybookRun")?;
    let props = w.props(w.ana).await?;
    let mut succeed = Map::new();
    succeed.insert("status".into(), json!("Succeeded"));
    let refused = w
        .service
        .update_one_by_id(table, run, succeed, None, &props)
        .await;
    assert!(
        matches!(refused, Err(DbError::BadData(ref why)) if why == "A run can only be cancelled. Approve or reject a step waiting for approval from its case.")
    );
    // Nobody writes a run's step results but the engine: an approval is decided on the case.
    let mut forged = Map::new();
    forged.insert(
        "stepResults".into(),
        json!([{ "stepId": "note", "action": "Add Case Note", "status": "Succeeded",
                 "approval": { "decision": "Approved", "decidedByUserId": w.ana.to_string(),
                               "decidedAt": "2026-12-17T10:00:00.000Z" } }]),
    );
    let refused = w
        .service
        .update_one_by_id(table, run, forged, None, &props)
        .await;
    assert!(matches!(refused, Err(DbError::BadData(_))), "{refused:?}");
    assert_eq!(w.step_statuses(run).await?, ["Pending"]);
    let mut cancel = Map::new();
    cancel.insert("status".into(), json!("Cancelled"));
    w.service
        .update_one_by_id(table, run, cancel.clone(), None, &props)
        .await?;
    assert_eq!(w.run_queued().await?, 1);
    let (status, _, _, _) = w.run_row(run).await?;
    assert_eq!(status, "Cancelled");
    // Its approval messages, wherever they were sent, are drawn again: the run was cancelled.
    for _ in 0..100 {
        if !w.channels.refreshed.lock().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(*w.channels.refreshed.lock(), [run.to_string()]);
    assert!(w.notes().await?.is_empty());
    assert_eq!(
        w.lines("PlaybookRun").await?,
        [
            "▶️ Started playbook **Notes** by hand.",
            "⏹️ Cancelled playbook **Notes**.",
        ]
    );
    let completed: bool = sqlx::query_scalar(
        r#"SELECT "completedAt" IS NOT NULL FROM "SecurityPlaybookRun" WHERE "_id" = $1"#,
    )
    .bind(run)
    .fetch_one(&pool)
    .await?;
    assert!(completed);
    let twice = w
        .service
        .update_one_by_id(table, run, cancel, None, &props)
        .await;
    assert!(
        matches!(twice, Err(DbError::BadData(ref why)) if why == "This run has already finished.")
    );
    // Finished, the playbook can run on the case again.
    w.start(playbook).await?;
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Approvals
// ---------------------------------------------------------------------------------------

/// A step that needs approval stops the run before it does anything: the run waits, the case
/// says so, the people who may approve it are asked and the approval is posted to the case's
/// channels. Approved, the run carries on from that step, never taking a step again.
#[tokio::test]
async fn a_step_that_needs_approval_holds_the_run_until_it_is_approved() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    let mut contain = step(
        "contain",
        "Add Case Tasks",
        json!({ "tasks": ["Isolate db-1"] }),
    );
    contain["requiresApproval"] = json!(true);
    let playbook = w
        .playbook(
            "Contain",
            json!([
                step("before", "Add Case Note", json!({ "note": "Before" })),
                contain,
                step("after", "Add Case Note", json!({ "note": "After" })),
            ]),
        )
        .await?;
    let run = w.start(playbook).await?;
    assert_eq!(w.run_queued().await?, 1);

    let (status, index, _, _) = w.run_row(run).await?;
    assert_eq!((status.as_str(), index), ("Waiting for Approval", 1));
    assert_eq!(
        w.step_statuses(run).await?,
        ["Succeeded", "Waiting for Approval", "Pending"]
    );
    // Nothing of the step that waits was done.
    assert_eq!(w.notes().await?, ["Before"]);
    assert!(w.tasks().await?.is_empty());
    assert_eq!(
        w.lines("ApprovalRequested").await?,
        ["⏸️ Playbook **Contain** is waiting for approval to run step 2 (Add tasks)."]
    );

    // Whoever may approve it is asked: Ben, never Ana, whose run it is.
    let notices = w.queued(SECURITY_CASE_NOTIFICATION_JOB).await?;
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0]["data"]["kind"], json!("ApprovalRequested"));
    assert_eq!(notices[0]["data"]["runId"], json!(run.to_string()));
    w.run(SECURITY_CASE_NOTIFICATION_JOB, notices[0]["data"].clone())
        .await?;
    let mail: Vec<(String, String, String)> = w
        .mailbox
        .0
        .lock()
        .iter()
        .map(|m| (m.to.clone(), m.subject.clone(), m.html.clone()))
        .collect();
    assert_eq!(mail.len(), 1);
    let (to, subject, html) = &mail[0];
    assert_eq!(to, &email_of("ben"));
    // The step as the run has it, and a button to the case's playbook runs, which decides nothing.
    assert!(
        subject.ends_with("] Approval needed: Contain, step 2 (Add tasks)"),
        "{subject}"
    );
    assert!(
        html.contains(&format!("/security-events/cases/{}/playbook-runs", w.case)),
        "{html}"
    );
    assert_eq!(
        w.lines("Notification").await?,
        ["🔔 Asked 1 person to approve step 2 (Add tasks) of playbook **Contain**."]
    );
    // ...and the approval, with its buttons, goes to the case's channels.
    assert_eq!(
        *w.channels.approvals.lock(),
        [PlaybookApproval {
            project_id: w.project.to_string(),
            run_id: run.to_string(),
            step_index: 1,
        }]
    );

    // Ben approves; the run carries on from the step that waited.
    w.approve(run).await?;
    assert_eq!(w.run_queued().await?, 1);
    let (status, index, results, _) = w.run_row(run).await?;
    assert_eq!((status.as_str(), index), ("Succeeded", 3));
    assert_eq!(w.step_statuses(run).await?, ["Succeeded"; 3]);
    assert_eq!(results[1]["approval"]["decision"], json!("Approved"));
    assert_eq!(w.notes().await?, ["Before", "After"]);
    assert_eq!(w.tasks().await?, [("Isolate db-1".to_string(), None)]);
    // Every copy of the approval message says how the step went: drawn again in the background.
    for _ in 0..100 {
        if !w.channels.refreshed.lock().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(*w.channels.refreshed.lock(), [run.to_string()]);
    assert_eq!(
        w.lines("PlaybookRun").await?,
        [
            "▶️ Started playbook **Contain** by hand.",
            "🏁 Playbook **Contain** finished: 3 steps ran.",
        ]
    );
    Ok(())
}

/// Somebody declares an incident for the case while the step that would waits for approval. Once
/// approved the step is skipped, the run goes on, and the approval's message says so and why.
#[tokio::test]
async fn an_approved_step_with_nothing_left_to_do_says_that_it_was_skipped() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    let severity = json!({ "incidentSeverityId": w.incident_values().await? });
    let mut declare = step("incident", "Declare Incident", severity.clone());
    declare["requiresApproval"] = json!(true);
    let steps = json!([
        declare,
        step("after", "Add Case Note", json!({ "note": "After" })),
    ]);
    let playbook = w.playbook("Escalate", steps.clone()).await?;
    let run = w.start(playbook).await?;
    assert_eq!(w.run_queued().await?, 1);
    assert_eq!(w.run_row(run).await?.0, "Waiting for Approval");

    let at_once = json!([step("now", "Declare Incident", severity)]);
    let sooner = w.start(w.playbook("Declare", at_once).await?).await?;
    assert_eq!(w.run_queued().await?, 1);
    assert_eq!(w.step_statuses(sooner).await?, ["Succeeded"]);

    w.approve(run).await?;
    assert_eq!(w.run_queued().await?, 1);
    let (status, _, results, _) = w.run_row(run).await?;
    assert_eq!(status, "Succeeded");
    assert_eq!(w.step_statuses(run).await?, ["Skipped", "Succeeded"]);
    let approval = read_run_approval(
        &StoredRun {
            project_id: w.project,
            run_id: run,
            security_case_id: Some(w.case),
            security_playbook_id: Some(playbook),
            automatic_response_policy_id: None,
            trigger: "Manual",
            status: &status,
            steps: &steps,
            step_results: &results,
            started_by: None,
            playbook_name: "Escalate",
        },
        0,
    )
    .ok_or("the approval")?;
    let said = ApprovalWords::in_english()
        .progress(&approval.standing)
        .ok_or("how the step went")?
        .text;
    assert!(
        said.starts_with("Skipped at ")
            && said.ends_with(": An incident is already declared for this case."),
        "{said}"
    );
    // Its message, wherever it was sent, is drawn again with that, in the background.
    for _ in 0..100 {
        if !w.channels.refreshed.lock().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(*w.channels.refreshed.lock(), [run.to_string()]);
    Ok(())
}

/// While the queue cannot take the notice that asks for it, a run is not left waiting for an
/// approval nobody hears of: it is queued again, takes no step twice, and waits once whoever may
/// approve is asked.
#[tokio::test]
async fn a_run_waits_for_approval_once_somebody_is_asked_for_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    let mut contain = step(
        "contain",
        "Add Case Tasks",
        json!({ "tasks": ["Isolate db-1"] }),
    );
    contain["requiresApproval"] = json!(true);
    let playbook = w
        .playbook(
            "Contain",
            json!([
                step("before", "Add Case Note", json!({ "note": "Before" })),
                contain,
            ]),
        )
        .await?;
    let run = w.start(playbook).await?;
    let jobs = w.queued(RUN_PLAYBOOK_JOB).await?;
    assert_eq!(jobs.len(), 1);

    let outage = Outage::of_writes(&pool, &["ou_jobs"]).await?;
    w.run(RUN_PLAYBOOK_JOB, jobs[0].clone()).await?;
    outage.end(&pool).await?;
    let (status, index, _, _) = w.run_row(run).await?;
    assert_eq!((status.as_str(), index), ("Queued", 1));
    assert!(w.lines("ApprovalRequested").await?.is_empty());
    assert!(w.queued("").await?.is_empty());

    // Its job could not be queued either: the recovery pass finds the run.
    let recover = json!({ "jobName": RECOVER_RUNS_JOB, "isScheduledRun": true });
    sqlx::query(
        r#"UPDATE "SecurityPlaybookRun" SET "updatedAt" = NOW() - INTERVAL '3 minutes'
           WHERE "_id" = $1"#,
    )
    .bind(run)
    .execute(&pool)
    .await?;
    w.run(RECOVER_RUNS_JOB, recover.clone()).await?;
    assert_eq!(w.run_queued().await?, 1);
    let (status, index, _, _) = w.run_row(run).await?;
    assert_eq!((status.as_str(), index), ("Waiting for Approval", 1));
    assert_eq!(w.notes().await?, ["Before"]);
    assert!(w.tasks().await?.is_empty());
    assert_eq!(
        w.lines("ApprovalRequested").await?,
        ["⏸️ Playbook **Contain** is waiting for approval to run step 2 (Add tasks)."]
    );
    let notices = w.queued(SECURITY_CASE_NOTIFICATION_JOB).await?;
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0]["data"]["kind"], json!("ApprovalRequested"));

    // A run whose server stopped as it came to that step has not failed: nothing was done of the
    // step, and the run comes to it again.
    sqlx::query(
        r#"UPDATE "SecurityPlaybookRun" SET "status" = 'Running',
               "updatedAt" = NOW() - INTERVAL '31 minutes'
           WHERE "_id" = $1"#,
    )
    .bind(run)
    .execute(&pool)
    .await?;
    w.run(RECOVER_RUNS_JOB, recover).await?;
    assert_eq!(w.run_queued().await?, 1);
    let (status, index, _, error) = w.run_row(run).await?;
    assert_eq!((status.as_str(), index), ("Waiting for Approval", 1));
    assert_eq!(error, None);
    assert_eq!(w.notes().await?, ["Before"]);
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Failures, conditions and the Stop step
// ---------------------------------------------------------------------------------------

/// A step that fails and carries on lets the run go on, and the steps after it that wait on its
/// result run or are skipped, saying which result they waited on; a Stop step ends the run there.
#[tokio::test]
async fn a_failed_step_carries_on_when_it_says_so_and_later_steps_wait_on_its_result() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    let mut raise = step(
        "raise",
        "Set Case Priority",
        json!({ "priorityId": Uuid::new_v4() }),
    );
    raise["continueOnFailure"] = json!(true);
    let mut if_failed = step("failed", "Add Case Note", json!({ "note": "It failed" }));
    if_failed["runIf"] = json!({ "stepId": "raise", "outcome": "Failed" });
    let mut if_succeeded = step("succeeded", "Add Case Note", json!({ "note": "It worked" }));
    if_succeeded["runIf"] = json!({ "stepId": "raise", "outcome": "Succeeded" });
    let mut intel_only = step("intel", "Add Case Note", json!({ "note": "Known bad" }));
    intel_only["onlyIfThreatIntelMatched"] = json!(true);
    let mut stop = step(
        "stop",
        "Stop Run",
        json!({ "reason": "Nothing more to do." }),
    );
    stop["runIf"] = json!({ "stepId": "failed", "outcome": "Succeeded" });
    let playbook = w
        .playbook(
            "Branches",
            json!([
                raise,
                if_failed,
                if_succeeded,
                intel_only,
                stop,
                step("never", "Add Case Note", json!({ "note": "Never" })),
            ]),
        )
        .await?;
    let run = w.start(playbook).await?;
    assert_eq!(w.run_queued().await?, 1);

    let (status, index, results, error) = w.run_row(run).await?;
    assert_eq!((status.as_str(), index, error), ("Succeeded", 6, None));
    assert_eq!(
        w.step_statuses(run).await?,
        [
            "Failed",
            "Succeeded",
            "Skipped",
            "Skipped",
            "Succeeded",
            "Skipped"
        ]
    );
    assert_eq!(
        results[0]["error"],
        json!("The priority this step sets is no longer one of the project's. Pick another on the playbook.")
    );
    assert_eq!(
        results[2]["message"],
        json!("Skipped: it runs only if step 1 (Set the priority) succeeded.")
    );
    assert_eq!(
        results[3]["message"],
        json!("Skipped: no entity of the case matched threat intel earlier in this run.")
    );
    assert_eq!(results[4]["message"], json!("Nothing more to do."));
    assert_eq!(
        results[5]["message"],
        json!("Skipped: the run stopped at step 5.")
    );
    assert_eq!(w.notes().await?, ["It failed"]);
    assert_eq!(
        w.lines("PlaybookRun").await?,
        [
            "▶️ Started playbook **Branches** by hand.",
            "🏁 Playbook **Branches** stopped at step 5: Nothing more to do.",
        ]
    );
    Ok(())
}

/// A step that fails and does not carry on ends the run as failed, saying which step and why,
/// and nothing after it runs.
#[tokio::test]
async fn a_step_that_fails_ends_the_run_and_nothing_after_it_runs() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    let missing_priority = Uuid::new_v4();
    let playbook = w
        .playbook(
            "Escalate",
            json!([
                step("note", "Add Case Note", json!({ "note": "Escalating" })),
                step(
                    "priority",
                    "Set Case Priority",
                    json!({ "priorityId": missing_priority.to_string() }),
                ),
                step("after", "Add Case Note", json!({ "note": "Escalated" })),
            ]),
        )
        .await?;
    let run = w.start(playbook).await?;
    assert_eq!(w.run_queued().await?, 1);

    let (status, index, results, error) = w.run_row(run).await?;
    assert_eq!(status, "Failed");
    assert_eq!(index, 2);
    let step_err = results[1]["error"].as_str().unwrap_or_default().to_string();
    assert!(!step_err.is_empty(), "step 2 should record its error");
    assert_eq!(
        error.as_deref(),
        Some(format!("Step 2 (Set the priority) failed: {step_err}").as_str())
    );
    assert_eq!(
        w.step_statuses(run).await?,
        ["Succeeded", "Failed", "Pending"]
    );
    assert_eq!(w.notes().await?, ["Escalating"]);
    let failed: (String, Option<String>, String) = sqlx::query_as(
        r#"SELECT "feedInfoInMarkdown", "moreInformationInMarkdown", "displayColor" FROM "SecurityCaseFeed"
           WHERE "securityCaseId" = $1 AND "securityCaseFeedEventType" = 'PlaybookRun'
             AND "feedInfoInMarkdown" LIKE '❌%'"#,
    )
    .bind(w.case)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        failed.0,
        "❌ Playbook **Escalate** stopped: step 2 (Set the priority) failed."
    );
    assert!(failed
        .1
        .as_deref()
        .is_some_and(|details| details.contains(&step_err)));
    assert_eq!(failed.2, "#ef4444");
    Ok(())
}

// ---------------------------------------------------------------------------------------
// The recovery pass
// ---------------------------------------------------------------------------------------

/// Every minute: a queued run whose job was lost is queued again, once; a run that said nothing
/// for half an hour while Running lost its worker and is failed, saying why, on its case; the
/// rest are left as they are.
#[tokio::test]
async fn the_recovery_pass_queues_lost_runs_again_and_fails_the_ones_a_worker_left() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    let mut runs = Vec::new();
    for name in ["Lost", "Just queued", "Left", "Busy", "Waiting"] {
        let playbook = w
            .playbook(
                name,
                json!([step("note", "Add Case Note", json!({ "note": name }))]),
            )
            .await?;
        runs.push(w.start(playbook).await?);
    }
    w.queued("").await?;
    for (run, status, minutes_ago) in [
        (runs[0], "Queued", 3),
        (runs[1], "Queued", 1),
        (runs[2], "Running", 31),
        (runs[3], "Running", 10),
        (runs[4], "Waiting for Approval", 120),
    ] {
        sqlx::query(
            r#"UPDATE "SecurityPlaybookRun" SET "status" = $2, "updatedAt" = NOW() - make_interval(mins => $3)
               WHERE "_id" = $1"#,
        )
        .bind(run)
        .bind(status)
        .bind(minutes_ago)
        .execute(&pool)
        .await?;
    }

    w.run(
        RECOVER_RUNS_JOB,
        json!({ "jobName": RECOVER_RUNS_JOB, "isScheduledRun": true }),
    )
    .await?;

    // The lost run is queued again, and not once more by the next pass.
    let jobs = w.queued(RUN_PLAYBOOK_JOB).await?;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0]["data"]["runId"], json!(runs[0].to_string()));
    w.run(
        RECOVER_RUNS_JOB,
        json!({ "jobName": RECOVER_RUNS_JOB, "isScheduledRun": true }),
    )
    .await?;
    assert!(w.queued(RUN_PLAYBOOK_JOB).await?.is_empty());

    let mut statuses = Vec::new();
    for run in &runs {
        statuses.push(w.run_row(*run).await?.0);
    }
    assert_eq!(
        statuses,
        [
            "Queued",
            "Queued",
            "Failed",
            "Running",
            "Waiting for Approval"
        ]
    );
    let (_, _, _, error) = w.run_row(runs[2]).await?;
    assert_eq!(error.as_deref(), Some(INTERRUPTED_MESSAGE));
    let completed: bool = sqlx::query_scalar(
        r#"SELECT "completedAt" IS NOT NULL FROM "SecurityPlaybookRun" WHERE "_id" = $1"#,
    )
    .bind(runs[2])
    .fetch_one(&pool)
    .await?;
    assert!(completed);
    let interrupted: Vec<String> = w
        .lines("PlaybookRun")
        .await?
        .into_iter()
        .filter(|line| line.starts_with('❌'))
        .collect();
    assert_eq!(
        interrupted,
        ["❌ Playbook **Left** stopped without finishing: the worker running it was restarted or timed out. Run it again from the case."]
    );

    // The run queued again runs.
    w.run(RUN_PLAYBOOK_JOB, jobs[0].clone()).await?;
    assert_eq!(w.run_row(runs[0]).await?.0, "Succeeded");
    assert_eq!(w.notes().await?, ["Lost"]);
    Ok(())
}

// ---------------------------------------------------------------------------------------
// The steps that tell people and hand the case on
// ---------------------------------------------------------------------------------------

/// What a fake was asked: each call's path, and its body.
#[derive(Default)]
struct Calls(Mutex<Vec<(String, HeaderMap, Value)>>);

impl Calls {
    fn of(&self, path: &str) -> Vec<(HeaderMap, Value)> {
        self.0
            .lock()
            .iter()
            .filter(|(called, _, _)| called == path)
            .map(|(_, headers, body)| (headers.clone(), body.clone()))
            .collect()
    }
}

fn body_of(body: &Bytes) -> Value {
    serde_json::from_slice(body).unwrap_or_else(|_| {
        Value::Object(
            url::form_urlencoded::parse(body)
                .map(|(key, value)| (key.into_owned(), Value::String(value.into_owned())))
                .collect(),
        )
    })
}

/// A server on 127.0.0.1 that keeps every request: Slack's Web API under `/api` (a workspace
/// whose bot sees `#secops`), a webhook receiver at `/hooks/case` that takes it and one at
/// `/hooks/gone` that does not know it, and the workflow service's Webhook trigger. Its address.
async fn fakes(calls: &Arc<Calls>) -> TestResult<String> {
    async fn keep(
        State(calls): State<Arc<Calls>>,
        uri: Uri,
        headers: HeaderMap,
        body: Bytes,
    ) -> Response {
        let path = uri.path().to_string();
        let body = body_of(&body);
        calls.0.lock().push((path.clone(), headers, body.clone()));
        match path.as_str() {
            "/api/conversations.list" => Json(json!({
                "ok": true,
                "channels": [{ "id": "C_SEC", "name": "secops", "is_private": false }],
                "response_metadata": { "next_cursor": "" }
            }))
            .into_response(),
            "/api/conversations.members" => {
                Json(json!({ "ok": true, "members": ["U_BOT"] })).into_response()
            }
            "/api/chat.postMessage" => {
                Json(json!({ "ok": true, "ts": "1700000000.000100", "channel": body["channel"] }))
                    .into_response()
            }
            "/hooks/gone" => (StatusCode::NOT_FOUND, "no such hook").into_response(),
            "/hooks/case" => (StatusCode::OK, "k".repeat(2_500)).into_response(),
            _ => Json(json!({ "status": "Scheduled" })).into_response(),
        }
    }
    let app = Router::new()
        .fallback(any(keep))
        .with_state(Arc::clone(calls));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(base)
}

impl World {
    /// The project connected to Slack, its bot posting through the fake at `base`, and the
    /// server's settings `env` beside the world's own.
    async fn connected(mut self, base: &str, env: &[(&str, &str)]) -> TestResult<Self> {
        let mut row: PgRow = Map::new();
        row.insert("projectId".into(), json!(self.project.to_string()));
        row.insert("workspaceType".into(), json!("Slack"));
        row.insert("workspaceProjectId".into(), json!("T0ACME"));
        row.insert("authToken".into(), json!("xoxb-playbook-token"));
        row.insert(
            "miscData".into(),
            json!({ "botUserId": "U_BOT", "teamName": "Acme" }),
        );
        self.service
            .create(
                find_table("WorkspaceProjectAuthToken").ok_or("WorkspaceProjectAuthToken")?,
                row,
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        let mut pairs = vec![
            ("HOST", "oneuptime.example.com"),
            ("HTTP_PROTOCOL", "https"),
        ];
        pairs.extend_from_slice(env);
        let posts = WorkspaceBotPosts::new(self.pool.clone(), Arc::clone(&self.service))
            .with_slack_client(SlackClient::new(format!("{base}/api"), false));
        self.deps = self
            .deps
            .clone()
            .with_env(EnvSource::from_pairs(pairs))
            .with_workspace_bot_posts(posts);
        Ok(self)
    }

    /// The emails sent with `subject`: who to, and their HTML.
    fn mail_with(&self, subject: &str) -> Vec<(String, String)> {
        self.mailbox
            .0
            .lock()
            .iter()
            .filter(|mail| mail.subject == subject)
            .map(|mail| (mail.to.clone(), mail.html.clone()))
            .collect()
    }

    /// What each step of the run said, or why it failed.
    async fn step_words(&self, run: Uuid) -> TestResult<Vec<String>> {
        let (_, _, results, _) = self.run_row(run).await?;
        Ok(results
            .as_array()
            .into_iter()
            .flatten()
            .map(|result| {
                result["error"]
                    .as_str()
                    .or_else(|| result["message"].as_str())
                    .unwrap_or_default()
                    .to_string()
            })
            .collect())
    }
}

/// Email people sends the step's message to the people and teams it names, each once, and says
/// how many; Post to Slack posts in the channel it names as the project's bot, and a channel the
/// bot cannot find fails the step saying so.
#[tokio::test]
async fn the_steps_that_tell_people_email_them_and_post_in_their_channel() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let calls = Arc::new(Calls::default());
    let base = fakes(&calls).await?;
    let w = world(&pool).await?.connected(&base, &[]).await?;
    let security: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Team" WHERE "projectId" = $1 AND "name" = 'Security'"#,
    )
    .bind(w.project)
    .fetch_one(&pool)
    .await?;
    let mut missing = step(
        "missing",
        "Post to Slack",
        json!({ "channelName": "missing" }),
    );
    missing["continueOnFailure"] = json!(true);
    let playbook = w
        .playbook(
            "Tell",
            json!([
                step(
                    "email",
                    "Email People",
                    json!({
                        // Ben by name, a person of no project, and Ana through her team.
                        "userIds": [w.ben.to_string(), Uuid::new_v4().to_string()],
                        "teamIds": [security.to_string(), w.soc.to_string()],
                        "message": "Please look at {{case.number}} ({{case.priority}}).",
                    }),
                ),
                step(
                    "slack",
                    "Post to Slack",
                    json!({ "channelName": "#secops", "message": "{{case.title}} needs eyes" }),
                ),
                missing,
            ]),
        )
        .await?;
    let run = w.start(playbook).await?;
    assert_eq!(w.run_queued().await?, 1);

    let (status, _, _, _) = w.run_row(run).await?;
    assert_eq!(status, "Succeeded");
    assert_eq!(
        w.step_statuses(run).await?,
        ["Succeeded", "Succeeded", "Failed"]
    );
    let words = w.step_words(run).await?;
    assert_eq!(words[0], "Emailed 2 people.");
    assert_eq!(words[1], "Posted the case to Slack channel **#secops**.");
    assert!(
        words[2].starts_with("The Slack channel #missing was not found"),
        "{}",
        words[2]
    );

    // Ben and Ana, each once, with the step's message and the case's values put in.
    let subject = "[SEC-1] Odd [sign-ins] on *db-1*";
    let mut mail = w.mail_with(subject);
    mail.sort();
    let to: Vec<&str> = mail.iter().map(|(to, _)| to.as_str()).collect();
    assert_eq!(to, [email_of("ana"), email_of("ben")]);
    assert!(
        mail[0].1.contains("Please look at SEC-1 (Medium)."),
        "{}",
        mail[0].1
    );

    // The post, in #secops, as the project's bot.
    let posted = calls.of("/api/chat.postMessage");
    assert_eq!(posted.len(), 1);
    let (_, post) = &posted[0];
    assert_eq!(post["channel"], json!("C_SEC"));
    assert_eq!(post["text"], json!("SEC-1: Odd [sign-ins] on *db-1*"));
    assert!(
        post.to_string().contains("needs eyes"),
        "the message is posted: {post}"
    );

    assert_eq!(
        w.lines("Notification").await?,
        [
            "⚙️ **Tell**, step 1 (Email people): Emailed 2 people.",
            "⚙️ **Tell**, step 2 (Post to Slack): Posted the case to Slack channel **#secops**.",
        ]
    );
    Ok(())
}

/// Nobody to email fails the step; a person whose email is refused is named on the case, never
/// by their address.
#[tokio::test]
async fn a_step_with_nobody_to_email_fails() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    let playbook = w
        .playbook(
            "Tell",
            json!([step(
                "email",
                "Email People",
                json!({ "userIds": [Uuid::new_v4().to_string()], "teamIds": [] }),
            )]),
        )
        .await?;
    let run = w.start(playbook).await?;
    assert_eq!(w.run_queued().await?, 1);
    let (status, _, _, error) = w.run_row(run).await?;
    assert_eq!(status, "Failed");
    assert_eq!(
        error.as_deref(),
        Some("Step 1 (Email people) failed: Nobody to email: the users and teams this step names are gone or have no members.")
    );
    Ok(())
}

/// Send Webhook posts the case to the address the step names, and keeps it in the project's
/// webhook log by its scheme and host alone; a receiver that does not take it fails the step.
/// Run Workflow hands the case to the workflow's own Webhook trigger in the cluster.
#[tokio::test]
async fn the_steps_that_hand_the_case_on_send_it_and_start_the_workflow() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let calls = Arc::new(Calls::default());
    let base = fakes(&calls).await?;
    let port = base.rsplit(':').next().unwrap_or_default().to_string();
    let w = world(&pool)
        .await?
        .connected(
            &base,
            &[
                // The fakes are on this machine: an operator lets webhooks reach it so.
                ("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1"),
                ("SERVER_APP_HOSTNAME", "127.0.0.1"),
                ("APP_PORT", port.as_str()),
            ],
        )
        .await?;
    let workflow = Uuid::new_v4();
    let off = Uuid::new_v4();
    for (id, name, enabled) in [(workflow, "Open a Jira issue", true), (off, "Old", false)] {
        sqlx::query(
            r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "isEnabled",
                   "triggerId", "webhookSecretKey", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, 'webhook', $6, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(w.project)
        .bind(name)
        .bind(format!("wf-{}", id.simple()))
        .bind(enabled)
        .bind(format!("key-{}", id.simple()))
        .execute(&pool)
        .await?;
    }
    let mut gone = step(
        "gone",
        "Send Webhook",
        json!({ "url": format!("{base}/hooks/gone?token=super-secret-token") }),
    );
    gone["continueOnFailure"] = json!(true);
    let mut old = step(
        "old",
        "Run Workflow",
        json!({ "workflowId": off.to_string() }),
    );
    old["continueOnFailure"] = json!(true);
    let playbook = w
        .playbook(
            "Hand on",
            json!([
                step(
                    "hook",
                    "Send Webhook",
                    json!({ "url": format!("{base}/hooks/case") }),
                ),
                step(
                    "flow",
                    "Run Workflow",
                    json!({ "workflowId": workflow.to_string() })
                ),
                gone,
                old,
            ]),
        )
        .await?;
    let run = w.start(playbook).await?;
    assert_eq!(w.run_queued().await?, 1);

    assert_eq!(
        w.step_statuses(run).await?,
        ["Succeeded", "Succeeded", "Failed", "Failed"]
    );
    let words = w.step_words(run).await?;
    assert_eq!(
        words[0],
        format!("Sent the case to the webhook at **127.0.0.1:{port}**.")
    );
    assert_eq!(words[1], "Started the workflow **Open a Jira issue**.");
    assert_eq!(
        words[2],
        format!(
            "The webhook could not be sent to {base}/•••: Webhook endpoint returned status 404."
        )
    );
    assert!(
        !words[2].contains("/hooks/gone") && !words[2].contains("super-secret-token"),
        "webhook failure message must mask path and query secrets: {}",
        words[2]
    );
    let feed_entries: Vec<String> = sqlx::query_scalar(
        r#"SELECT COALESCE("feedInfoInMarkdown", '') || ' ' || COALESCE("moreInformationInMarkdown", '')
           FROM "SecurityCaseFeed" WHERE "securityCaseId" = $1"#,
    )
    .bind(w.case)
    .fetch_all(&pool)
    .await?;
    for entry in &feed_entries {
        assert!(
            !entry.contains("/hooks/gone") && !entry.contains("super-secret-token"),
            "case timeline must never leak webhook path or query secrets: {entry}"
        );
    }
    assert_eq!(words[3], "The workflow \"Old\" is disabled.");

    // The webhook: the case, and which step of which run sent it.
    let hooks = calls.of("/hooks/case");
    assert_eq!(hooks.len(), 1);
    let (headers, payload) = &hooks[0];
    assert_eq!(
        headers
            .get("x-oneuptime-event")
            .and_then(|v| v.to_str().ok()),
        Some("security.case.playbook")
    );
    assert_eq!(payload["case"]["id"], json!(w.case.to_string()));
    assert_eq!(payload["case"]["number"], json!("SEC-1"));
    assert_eq!(payload["case"]["priority"], json!("Medium"));
    assert_eq!(payload["case"]["source"], json!("Manual"));
    assert_eq!(
        payload["case"]["url"],
        json!(format!(
            "https://oneuptime.example.com/dashboard/{}/security-events/cases/{}",
            w.project, w.case
        ))
    );
    assert_eq!(
        payload["playbook"],
        json!({ "name": "Hand on", "runId": run.to_string(), "step": 1 })
    );
    assert_eq!(payload["projectId"], json!(w.project.to_string()));

    // The workflow's trigger, by its key: the case alone.
    let started = calls.of(&format!("/workflow/trigger/key-{}", workflow.simple()));
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].1["playbook"]["step"], json!(2));
    assert_eq!(started[0].1["case"]["number"], json!("SEC-1"));
    assert!(calls
        .of(&format!("/workflow/trigger/key-{}", off.simple()))
        .is_empty());

    // The project's webhook log: each by its address's scheme and host, the rest left out,
    // and the first 2,000 characters of the endpoint's answer kept with Node's mark.
    let logged = format!("{base}/•••");
    type PlaybookWebhookLogRow = (String, String, String, Option<i32>, Option<String>);
    let logs: Vec<PlaybookWebhookLogRow> = sqlx::query_as(
        r#"SELECT "webhookUrl", "status", "statusMessage", "responseStatusCode", "responseBody"
           FROM "WebhookLog" WHERE "projectId" = $1 ORDER BY "createdAt""#,
    )
    .bind(w.project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        logs,
        [
            (
                logged.clone(),
                "Success".to_string(),
                "Webhook delivered successfully (HTTP 200).".to_string(),
                Some(200),
                Some(format!("{}…[truncated]", "k".repeat(2_000))),
            ),
            (
                logged.clone(),
                "Error".to_string(),
                "Webhook endpoint returned status 404.".to_string(),
                Some(404),
                Some("no such hook".to_string()),
            ),
        ]
    );
    Ok(())
}

/// `#17800`: a webhook's host name that cannot be used is explained on a server of one's own.
/// Where private addresses are blocked for everyone, as on OneUptime Cloud, the step says only
/// that the address could not be reached. An address written as a number is explained everywhere.
#[tokio::test]
async fn a_webhooks_host_name_is_explained_only_where_the_network_is_the_readers_own() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut w = world(&pool).await?;
    let hook = |id: &str, url: &str| {
        let mut hook = step(id, "Send Webhook", json!({ "url": url }));
        hook["continueOnFailure"] = json!(true);
        hook
    };
    let playbook = w
        .playbook(
            "Hand on",
            json!([
                hook("name", "https://hooks.example.invalid/case"),
                hook("number", "https://10.0.3.7/case"),
            ]),
        )
        .await?;
    for (setting, value, why) in [
        (
            "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
            "false",
            "hostname could not be resolved via DNS.",
        ),
        (
            "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
            "true",
            "could not be reached.",
        ),
        ("BILLING_ENABLED", "true", "could not be reached."),
    ] {
        let env = [("HOST", "oneuptime.example.com"), (setting, value)];
        w.deps = w.deps.clone().with_env(EnvSource::from_pairs(env));
        let run = w.start(playbook).await?;
        assert_eq!(w.run_queued().await?, 1);
        let words = w.step_words(run).await?;
        let could_not = |host: &str| format!("The webhook could not be sent to https://{host}/•••");
        assert_eq!(
            words[0],
            format!("{}: Webhook URL {why}", could_not("hooks.example.invalid")),
            "{setting}={value}"
        );
        let number = format!(
            "{}: Webhook URL points to a private network address and is not allowed.",
            could_not("10.0.3.7")
        );
        assert!(
            words[1].starts_with(&number),
            "{setting}={value}: {}",
            words[1]
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// The steps that look into the case
// ---------------------------------------------------------------------------------------

impl World {
    /// The world, reading the test ClickHouse `ch`, its case about Ana's address, her user and
    /// her host, as detections left them.
    async fn investigating(mut self, ch: &ClickHouseClient) -> TestResult<Self> {
        sqlx::query(r#"UPDATE "SecurityCase" SET "entities" = $2 WHERE "_id" = $1"#)
            .bind(self.case)
            .bind(json!([
                { "type": "IP Address", "value": "198.51.100.77" },
                { "type": "User", "value": "Ana@Acme.example" },
                { "type": "Host", "value": "db-1" },
            ]))
            .execute(&self.pool)
            .await?;
        self.deps = self.deps.clone().with_clickhouse(ch.clone());
        Ok(self)
    }

    /// The case's priority now.
    async fn priority_now(&self) -> TestResult<Option<Uuid>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "securityCasePriorityId" FROM "SecurityCase" WHERE "_id" = $1"#,
        )
        .bind(self.case)
        .fetch_one(&self.pool)
        .await?)
    }

    /// What the case's timeline says more of, for the lines of `kind`.
    async fn line_details(&self, kind: &str) -> TestResult<Vec<Option<String>>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "moreInformationInMarkdown" FROM "SecurityCaseFeed"
               WHERE "securityCaseId" = $1 AND "securityCaseFeedEventType" = $2
               ORDER BY "createdAt", "_id""#,
        )
        .bind(self.case)
        .bind(kind)
        .fetch_all(&self.pool)
        .await?)
    }
}

/// A row of a feed's indicator, as the poller writes it.
#[allow(clippy::too_many_arguments)]
fn indicator_row(
    project: Uuid,
    feed: Uuid,
    feed_name: &str,
    indicator_type: &str,
    value: &str,
    confidence: i64,
    revoked: bool,
    version: u64,
) -> Value {
    let now = Utc::now();
    json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_clickhouse_datetime(now),
        "projectId": project.to_string(),
        "feedId": feed.to_string(),
        "feedName": feed_name,
        "stixId": format!("indicator--{value}"),
        "indicatorType": indicator_type,
        "indicatorValue": value,
        "indicatorName": format!("Known bad {value}"),
        "confidence": confidence,
        "stixLabels": [],
        "validFrom": format_clickhouse_datetime64(now - ChronoDuration::days(1)),
        "validUntil": format_clickhouse_datetime64(now + ChronoDuration::days(1)),
        "revoked": revoked,
        "version": version,
        "retentionDate": format_clickhouse_datetime(now + ChronoDuration::days(30)),
    })
}

/// A security event that names `observables`, `hours_ago` hours ago.
fn event_row(
    project: Uuid,
    observables: &[&str],
    class_uid: i64,
    severity_id: i64,
    hours_ago: i64,
) -> Value {
    let time = Utc::now() - ChronoDuration::hours(hours_ago);
    json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_clickhouse_datetime(time),
        "projectId": project.to_string(),
        "primaryEntityId": project.to_string(),
        "primaryEntityType": "Unknown",
        "time": format_clickhouse_datetime64(time),
        "eventUid": Uuid::new_v4().to_string(),
        "categoryUid": 3,
        "categoryName": "Identity & Access Management",
        "classUid": class_uid,
        "className": "Authentication",
        "activityName": "Logon",
        "severityId": severity_id,
        "severityName": "Medium",
        "statusName": "Failure",
        "message": "Failed password",
        "vendorName": "OpenSSH",
        "productName": "SSH",
        "ruleId": "", "ruleName": "",
        "mitreTactics": [], "mitreTechniques": [],
        "principalUser": "", "principalHost": "", "principalIp": "", "principalProcess": "",
        "processName": "", "processPath": "", "processCommandLine": "",
        "parentProcessName": "", "parentProcessPath": "", "parentProcessCommandLine": "",
        "targetUser": "", "targetHost": "", "targetIp": "", "targetPort": 22, "targetResource": "",
        "observables": observables,
        "traceId": "", "spanId": "", "sessionId": "", "requestOutcome": "",
        "attributes": {},
        "retentionDate": format_clickhouse_datetime(time + ChronoDuration::days(30)),
    })
}

async fn store(ch: &ClickHouseClient, table: &str, rows: &[Value]) -> TestResult {
    let body: String = rows.iter().map(|row| format!("{row}\n")).collect();
    ch.insert_json_each_row_bytes(table, body.as_bytes())
        .await?;
    Ok(())
}

/// Check threat intel finds the case's address inside a feed's active range - not the user,
/// whose indicator its feed revoked, nor the host nobody knows - raises the case to the step's
/// priority, and a step that runs only once threat intel matched runs; a case that matches
/// nothing says so, and the step that waits on a match is skipped.
#[tokio::test]
async fn check_threat_intel_finds_what_is_known_bad_and_raises_the_case() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(
        fresh_clickhouse_tables(&["SecurityEventItemV1", "ThreatIntelIndicatorItemV1"]).await?
    );
    let w = world(&pool).await?.investigating(&ch).await?;
    let (abuse, mail) = (Uuid::new_v4(), Uuid::new_v4());
    store(
        &ch,
        "ThreatIntelIndicatorItemV1",
        &[
            indicator_row(
                w.project,
                abuse,
                "Abuse",
                "ipv4-addr",
                "198.51.100.0/24",
                80,
                false,
                1,
            ),
            indicator_row(
                w.project,
                abuse,
                "Abuse",
                "ipv4-addr",
                "198.51.0.0/16",
                60,
                false,
                1,
            ),
            // Ana's address alone, revoked by its feed's latest version.
            indicator_row(
                w.project,
                mail,
                "Mail",
                "email-addr",
                "ana@acme.example",
                90,
                false,
                1,
            ),
            indicator_row(
                w.project,
                mail,
                "Mail",
                "email-addr",
                "ana@acme.example",
                90,
                true,
                2,
            ),
            // Another project's, of the host.
            indicator_row(
                Uuid::new_v4(),
                abuse,
                "Abuse",
                "domain-name",
                "db-1",
                90,
                false,
                1,
            ),
        ],
    )
    .await?;
    let mut noted = step("note", "Add Case Note", json!({ "note": "Known bad." }));
    noted["onlyIfThreatIntelMatched"] = json!(true);
    let playbook = w
        .playbook(
            "Intel",
            json!([
                step(
                    "intel",
                    "Check Threat Intel",
                    json!({ "raisePriorityToId": w.high })
                ),
                noted,
            ]),
        )
        .await?;
    let run = w.start(playbook).await?;
    assert_eq!(w.run_queued().await?, 1);

    assert_eq!(w.step_statuses(run).await?, ["Succeeded", "Succeeded"]);
    assert_eq!(w.priority_now().await?, Some(w.high));
    assert_eq!(
        w.lines("ThreatIntel").await?,
        ["⚙️ **Intel**, step 1 (Check entities against threat intel): 1 entity is known-bad in threat intel: `198.51.100.77`. Raised the priority to **High**."]
    );
    let details = w.line_details("ThreatIntel").await?;
    assert_eq!(
        details,
        [Some("- `198.51.100.77` (in `198.51.100.0/24`): Known bad 198.51.100.0/24, feed **Abuse**, confidence 80".to_string())]
    );
    assert_eq!(w.notes().await?, ["Known bad."]);
    let (_, _, results, _) = w.run_row(run).await?;
    assert_eq!(results[0]["found"], json!(true));

    // Nothing known-bad: it looked, found nothing, and the step that waits on a match is skipped.
    sqlx::query(r#"UPDATE "SecurityCase" SET "entities" = $2 WHERE "_id" = $1"#)
        .bind(w.case)
        .bind(json!([{ "type": "Host", "value": "db-2" }]))
        .execute(&pool)
        .await?;
    let run = w.start(playbook).await?;
    assert_eq!(w.run_queued().await?, 1);
    assert_eq!(w.step_statuses(run).await?, ["Succeeded", "Skipped"]);
    let words = w.step_words(run).await?;
    assert_eq!(
        words[0],
        "Looked up 1 entity in threat intel: none is known-bad."
    );
    Ok(())
}

/// Look up entity activity counts what the project's security events said of each of the case's
/// entities over the step's hours - findings among them, the worst severity, the latest - and
/// says which said nothing.
#[tokio::test]
async fn look_up_entity_activity_counts_what_the_events_said_of_each_entity() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(
        fresh_clickhouse_tables(&["SecurityEventItemV1", "ThreatIntelIndicatorItemV1"]).await?
    );
    let w = world(&pool).await?.investigating(&ch).await?;
    store(
        &ch,
        "SecurityEventItemV1",
        &[
            event_row(w.project, &["198.51.100.77", "ana"], 3002, 3, 2),
            event_row(w.project, &["198.51.100.77"], 2004, 4, 1),
            // Before the step's hours, and another project's.
            event_row(w.project, &["db-1"], 3002, 5, 30),
            event_row(Uuid::new_v4(), &["db-1"], 3002, 5, 1),
        ],
    )
    .await?;
    let playbook = w
        .playbook(
            "Activity",
            json!([step(
                "activity",
                "Look Up Entity Activity",
                json!({ "lookbackInHours": 24 })
            )]),
        )
        .await?;
    let run = w.start(playbook).await?;
    assert_eq!(w.run_queued().await?, 1);

    assert_eq!(w.step_statuses(run).await?, ["Succeeded"]);
    assert_eq!(
        w.lines("EntityActivity").await?,
        ["⚙️ **Activity**, step 1 (Look up entity activity): Looked up 3 entities over the last 24 hours: 1 had events, 2 had none."]
    );
    let details = w.line_details("EntityActivity").await?;
    let detail = details.first().cloned().flatten().unwrap_or_default();
    assert!(
        detail.starts_with("- `198.51.100.77`: 2 events, 1 finding, worst High, last seen "),
        "{detail}"
    );
    let (_, _, results, _) = w.run_row(run).await?;
    assert_eq!(results[0]["found"], json!(true));
    Ok(())
}

// ---------------------------------------------------------------------------------------
// The step that declares an incident
// ---------------------------------------------------------------------------------------

/// Declare an incident declares one of the step's severity, as OneUptime, titled by the case and
/// naming it; the case keeps it and says so on its timeline, the incident's feed names the case,
/// and a second run skips the step: one is declared already.
#[tokio::test]
async fn declare_an_incident_declares_one_and_links_it_to_the_case() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    let sev1 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'SEV1', $3, '#ef4444', 1, NOW(), NOW())"#,
    )
    .bind(sev1)
    .bind(w.project)
    .bind(format!("sev1-{}", sev1.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Identified', $3, '#ef4444', 1, TRUE, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(w.project)
    .bind(format!("identified-{}", Uuid::new_v4().simple()))
    .execute(&pool)
    .await?;
    let playbook = w
        .playbook(
            "Escalate",
            json!([step(
                "incident",
                "Declare Incident",
                json!({ "incidentSeverityId": sev1 })
            )]),
        )
        .await?;
    let run = w.start(playbook).await?;
    assert_eq!(w.run_queued().await?, 1);
    assert_eq!(w.step_statuses(run).await?, ["Succeeded"]);

    let (incident, title, severity, description, automatic): (Uuid, String, Uuid, String, bool) =
        sqlx::query_as(
            r#"SELECT "_id", "title", "incidentSeverityId", "description", "isCreatedAutomatically"
               FROM "Incident" WHERE "projectId" = $1"#,
        )
        .bind(w.project)
        .fetch_one(&pool)
        .await?;
    assert_eq!(title, "SEC-1: Odd [sign-ins] on *db-1*");
    assert_eq!(severity, sev1);
    assert!(automatic);
    assert!(
        description.starts_with(
            "Declared from security case [SEC-1](https://oneuptime.example.com/dashboard/"
        ),
        "{description}"
    );
    let kept: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "incidentId" FROM "SecurityCase" WHERE "_id" = $1"#)
            .bind(w.case)
            .fetch_one(&pool)
            .await?;
    assert_eq!(kept, Some(incident));
    let lines = w.lines("IncidentDeclared").await?;
    assert_eq!(lines.len(), 1);
    assert!(
        lines[0].starts_with("🚨 Declared incident ["),
        "{}",
        lines[0]
    );
    assert!(
        lines[0].ends_with(" (playbook **Escalate**)."),
        "{}",
        lines[0]
    );
    let incident_feed: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed" WHERE "incidentId" = $1 AND "feedInfoInMarkdown" LIKE '🛡️ Declared from security case%'"#,
    )
    .bind(incident)
    .fetch_all(&pool)
    .await?;
    assert_eq!(incident_feed.len(), 1);

    // One is declared already: the step is skipped, and no other incident is declared.
    let run = w.start(playbook).await?;
    assert_eq!(w.run_queued().await?, 1);
    assert_eq!(w.step_statuses(run).await?, ["Skipped"]);
    let count: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Incident" WHERE "projectId" = $1"#)
            .bind(w.project)
            .fetch_one(&pool)
            .await?;
    assert_eq!(count, 1);
    Ok(())
}

// ---------------------------------------------------------------------------------------
// The step that pages on-call
// ---------------------------------------------------------------------------------------

impl World {
    /// An on-call policy of the project, named `name`.
    async fn on_call_policy(&self, name: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(name)
        .bind(format!("policy-{}", id.simple()))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// The project's incident severity, and the state a new incident starts in.
    async fn incident_values(&self) -> TestResult<Uuid> {
        let severity = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'SEV1', $3, '#ef4444', 1, NOW(), NOW())"#,
        )
        .bind(severity)
        .bind(self.project)
        .bind(format!("sev1-{}", severity.simple()))
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Identified', $3, '#ef4444', 1, TRUE, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project)
        .bind(format!("identified-{}", Uuid::new_v4().simple()))
        .execute(&self.pool)
        .await?;
        Ok(severity)
    }

    /// The project's alert severities and the state a new alert starts in.
    async fn alert_values(&self) -> TestResult<Uuid> {
        let (minor, major) = (Uuid::new_v4(), Uuid::new_v4());
        for (id, name, order) in [(major, "Major", 1_i16), (minor, "Minor", 2)] {
            sqlx::query(
                r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, '#ef4444', $5, NOW(), NOW())"#,
            )
            .bind(id)
            .bind(self.project)
            .bind(name)
            .bind(format!("{}-{}", name.to_lowercase(), id.simple()))
            .bind(order)
            .execute(&self.pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Created', '#ef4444', 1, TRUE, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project)
        .execute(&self.pool)
        .await?;
        Ok(major)
    }
}

/// Page on-call, on a case that is no incident, opens an alert that names the case - of the
/// project's first alert severity - and names the step's policy, which the alert starts once it
/// is set up.
#[tokio::test]
async fn page_on_call_opens_an_alert_that_names_the_case_and_the_policy() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    let major = w.alert_values().await?;
    let policy = w.on_call_policy("Security on-call").await?;
    let playbook = w
        .playbook(
            "Page",
            json!([step(
                "page",
                "Page On-Call",
                json!({ "onCallPolicyId": policy })
            )]),
        )
        .await?;
    let run = w.start(playbook).await?;
    assert_eq!(w.run_queued().await?, 1);
    assert_eq!(w.step_statuses(run).await?, ["Succeeded"]);

    let (alert, title, severity, description): (Uuid, String, Uuid, String) = sqlx::query_as(
        r#"SELECT "_id", "title", "alertSeverityId", "description" FROM "Alert" WHERE "projectId" = $1"#,
    )
    .bind(w.project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(title, "Security case SEC-1: Odd [sign-ins] on *db-1*");
    assert_eq!(severity, major);
    assert!(description.contains("SEC-1"), "{description}");
    let named: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "onCallDutyPolicyId" FROM "AlertOnCallDutyPolicy" WHERE "alertId" = $1"#,
    )
    .bind(alert)
    .fetch_all(&pool)
    .await?;
    assert_eq!(named, [policy]);
    let lines = w.lines("Notification").await?;
    assert_eq!(lines.len(), 1);
    assert!(
        lines[0].starts_with("⚙️ **Page**, step 1 (Page on-call): Paged on-call with policy **Security on-call** (Alert "),
        "{}",
        lines[0]
    );

    Ok(())
}

/// Declare an incident, then Page on-call: the policy is started about the incident the run
/// declared, as a run of it the worker pages from.
#[tokio::test]
async fn page_on_call_after_declaring_an_incident_starts_the_policy_about_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    let policy = w.on_call_policy("Security on-call").await?;
    let sev1 = w.incident_values().await?;
    let playbook = w
        .playbook(
            "Escalate",
            json!([
                step(
                    "incident",
                    "Declare Incident",
                    json!({ "incidentSeverityId": sev1 })
                ),
                step("page", "Page On-Call", json!({ "onCallPolicyId": policy })),
            ]),
        )
        .await?;
    let run = w.start(playbook).await?;
    assert_eq!(w.run_queued().await?, 1);
    assert_eq!(w.step_statuses(run).await?, ["Succeeded", "Succeeded"]);
    let incident: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "incidentId" FROM "SecurityCase" WHERE "_id" = $1"#)
            .bind(w.case)
            .fetch_one(&pool)
            .await?;
    let incident = incident.ok_or("the case keeps its incident")?;
    let started: Vec<(Uuid, Option<Uuid>, Option<String>)> = sqlx::query_as(
        r#"SELECT "onCallDutyPolicyId", "triggeredByIncidentId", "userNotificationEventType"
           FROM "OnCallDutyPolicyExecutionLog" WHERE "projectId" = $1"#,
    )
    .bind(w.project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        started,
        [(policy, Some(incident), Some("Incident Created".to_string()))]
    );
    Ok(())
}

/// An archived policy pages no one, whether the case is an incident or not: the step says so, and
/// neither opens an alert nor starts a run.
#[tokio::test]
async fn page_on_call_with_an_archived_policy_fails_and_opens_nothing() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    w.alert_values().await?;
    let severity = w.incident_values().await?;
    let policy = w.on_call_policy("Night shift").await?;
    sqlx::query(r#"UPDATE "OnCallDutyPolicy" SET "isArchived" = TRUE WHERE "_id" = $1"#)
        .bind(policy)
        .execute(&pool)
        .await?;
    let page = step("page", "Page On-Call", json!({ "onCallPolicyId": policy }));
    let declare = step(
        "incident",
        "Declare Incident",
        json!({ "incidentSeverityId": severity }),
    );
    for (name, steps, statuses) in [
        ("Page", json!([page]), &["Failed"][..]),
        ("Escalate", json!([declare, page]), &["Succeeded", "Failed"]),
    ] {
        let playbook = w.playbook(name, steps).await?;
        let run = w.start(playbook).await?;
        assert_eq!(w.run_queued().await?, 1);
        assert_eq!(w.step_statuses(run).await?, statuses, "{name}");
        let (_, _, results, _) = w.run_row(run).await?;
        assert_eq!(
            results[statuses.len() - 1]["error"],
            "Nobody was paged. On-call policy Night shift is archived, so it pages no one.",
            "{name}"
        );
        for table in ["Alert", "OnCallDutyPolicyExecutionLog"] {
            let opened: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT count(*) FROM "{table}" WHERE "projectId" = $1"#
            )))
            .bind(w.project)
            .fetch_one(&pool)
            .await?;
            assert_eq!(opened, 0, "{name}: {table}");
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// The step that posts a status page announcement
// ---------------------------------------------------------------------------------------

/// Post a status page announcement posts the step's announcement, now, on the project's status
/// pages it names - not on one of another project - and says so with a link to it; a step whose
/// pages are all gone fails, saying so.
#[tokio::test]
async fn post_a_status_page_announcement_posts_it_on_the_pages_the_step_names() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    let (public, elsewhere) = (Uuid::new_v4(), Uuid::new_v4());
    for (id, project, name) in [
        (public, w.project, "Acme Status"),
        (elsewhere, Uuid::new_v4(), "Another project's"),
    ] {
        if project != w.project {
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
                   VALUES ($1, 1, 'Other', $2, NOW(), NOW())"#,
            )
            .bind(project)
            .bind(format!("other-{}", project.simple()))
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(format!("page-{}", id.simple()))
        .execute(&pool)
        .await?;
    }
    let playbook = w
        .playbook(
            "Announce",
            json!([step(
                "announce",
                "Post Status Page Announcement",
                json!({
                    "statusPageIds": [public, elsewhere],
                    "announcementTitle": "Investigating a security event",
                    "announcementDescription": "We are looking into it.",
                    "notifySubscribers": false,
                }),
            )]),
        )
        .await?;
    let run = w.start(playbook).await?;
    assert_eq!(w.run_queued().await?, 1);
    assert_eq!(w.step_statuses(run).await?, ["Succeeded"]);

    let (announcement, title, description, notifies): (Uuid, String, String, Option<bool>) =
        sqlx::query_as(
            r#"SELECT "_id", "title", "description", "shouldStatusPageSubscribersBeNotified"
               FROM "StatusPageAnnouncement" WHERE "projectId" = $1"#,
        )
        .bind(w.project)
        .fetch_one(&pool)
        .await?;
    assert_eq!(title, "Investigating a security event");
    assert_eq!(description, "We are looking into it.");
    assert_eq!(notifies, Some(false));
    let on: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "statusPageId" FROM "AnnouncementStatusPage" WHERE "announcementId" = $1"#,
    )
    .bind(announcement)
    .fetch_all(&pool)
    .await?;
    assert_eq!(on, [public]);
    assert_eq!(
        w.lines("Notification").await?,
        [format!(
            "⚙️ **Announce**, step 1 (Post a status page announcement): Posted the announcement [Investigating a security event](https://oneuptime.example.com/dashboard/{}/status-pages/announcements/{announcement}) on **Acme Status**.",
            w.project
        )]
    );

    // Its pages gone: nothing is posted, and the step says so.
    sqlx::query(r#"UPDATE "StatusPage" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(public)
        .execute(&pool)
        .await?;
    let run = w.start(playbook).await?;
    assert_eq!(w.run_queued().await?, 1);
    let (status, _, _, error) = w.run_row(run).await?;
    assert_eq!(status, "Failed");
    assert_eq!(
        error.as_deref(),
        Some("Step 1 (Post a status page announcement) failed: None of the status pages this step posts on exists any more. Pick the pages again on the playbook.")
    );
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Runs of one step: a person's or a policy's from a case, and OneUptime AI's
// ---------------------------------------------------------------------------------------

impl World {
    /// The runs of the case with no playbook: their trigger, who started them and their status.
    async fn runs_without_playbook(&self) -> TestResult<Vec<(String, Option<Uuid>, String)>> {
        Ok(sqlx::query_as(
            r#"SELECT "trigger", "triggeredByUserId", "status" FROM "SecurityPlaybookRun"
               WHERE "securityCaseId" = $1 AND "securityPlaybookId" IS NULL ORDER BY "createdAt""#,
        )
        .bind(self.case)
        .fetch_all(&self.pool)
        .await?)
    }

    fn one_step(
        &self,
        user: Option<Uuid>,
        policy: Option<Uuid>,
        targets: Vec<Value>,
    ) -> OneStepRunRequest {
        OneStepRunRequest {
            project_id: self.project,
            security_case_id: self.case,
            user_id: user,
            automatic_response_policy_id: policy,
            policy_name: Some("Scanners".to_string()),
            step: json!({ "id": "block", "action": "Block Address", "config": {} }),
            targets,
        }
    }
}

/// Why a start was refused, in the words its caller is told; or that it was not.
fn refusal<T>(result: Result<T, DbError>) -> String {
    match result {
        Err(DbError::BadData(message)) => message,
        Err(other) => format!("refused otherwise: {other}"),
        Ok(_) => "not refused".to_string(),
    }
}

fn address(value: &str) -> Value {
    json!({ "type": "IP Address", "value": value, "reason": "On the Case", "state": "Proposed" })
}

/// A one-step run is asked for by a person or by an automatic response policy - never by neither
/// nor both - names its case and acts on something; a refused run writes nothing. A valid one is
/// stored as its starter asked, queued and handed to the worker; the same block on the same
/// address while it waits is refused.
#[tokio::test]
async fn a_one_step_run_is_refused_unless_it_is_one_a_person_or_policy_may_start() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;

    assert_eq!(
        refusal(
            start_one_step_run(
                &w.service,
                &w.one_step(None, None, vec![address("203.0.113.9")])
            )
            .await
        ),
        "A one-step run is asked for by a person or by an automatic response policy."
    );
    assert_eq!(
        refusal(
            start_one_step_run(
                &w.service,
                &w.one_step(
                    Some(w.ana),
                    Some(Uuid::new_v4()),
                    vec![address("203.0.113.9")]
                )
            )
            .await
        ),
        "A one-step run is asked for by a person or by an automatic response policy."
    );
    assert_eq!(
        refusal(start_one_step_run(&w.service, &w.one_step(Some(w.ana), None, Vec::new())).await),
        "A one-step run needs one step of an action it can take, and what it acts on."
    );
    let mut note = w.one_step(Some(w.ana), None, vec![address("203.0.113.9")]);
    note.step = json!({ "id": "note", "action": "Add Case Note", "config": { "note": "x" } });
    assert_eq!(
        refusal(start_one_step_run(&w.service, &note).await),
        "\"Add Case Note\" cannot be run on its own from a case."
    );
    // Marked as a one-step run, but naming no case: refused by the run's own rules.
    let mut no_case = CreateBy::new(
        Map::from_iter([
            ("projectId".to_string(), json!(w.project)),
            (
                "steps".to_string(),
                json!([{ "id": "block", "action": "Block Address", "config": {} }]),
            ),
        ]),
        InteractionProps::root(),
    );
    no_case
        .misc_data_props
        .insert("securityPlaybookOneStepRun".to_string(), json!(true));
    let runs = find_table("SecurityPlaybookRun").ok_or("SecurityPlaybookRun")?;
    assert_eq!(
        refusal(w.service.create_with(runs, no_case).await.map(|_| ())),
        "A one-step run names its case."
    );
    assert!(
        w.runs_without_playbook().await?.is_empty(),
        "a refused run writes nothing"
    );
    assert!(w.queued(RUN_PLAYBOOK_JOB).await?.is_empty());

    // Ana blocks the address from the case: stored as hers, queued and handed to the worker.
    start_one_step_run(
        &w.service,
        &w.one_step(Some(w.ana), None, vec![address("203.0.113.9")]),
    )
    .await?;
    assert_eq!(
        w.runs_without_playbook().await?,
        [("Manual".to_string(), Some(w.ana), "Queued".to_string())]
    );
    assert_eq!(w.queued(RUN_PLAYBOOK_JOB).await?.len(), 1);
    let (name, results): (String, Value) = sqlx::query_as(
        r#"SELECT "playbookName", "stepResults" FROM "SecurityPlaybookRun"
           WHERE "securityCaseId" = $1 AND "securityPlaybookId" IS NULL"#,
    )
    .bind(w.case)
    .fetch_one(&pool)
    .await?;
    assert_eq!(name, "Block the address");
    assert_eq!(results[0]["targets"][0]["value"], json!("203.0.113.9"));

    // A policy's block of the same address while hers waits: refused, saying for what.
    let scanners = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityAutomaticResponsePolicy" ("_id", "version", "projectId", "name", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Scanners', NOW(), NOW())"#,
    )
    .bind(scanners)
    .bind(w.project)
    .execute(&pool)
    .await?;
    assert_eq!(
        refusal(
            start_one_step_run(
                &w.service,
                &w.one_step(None, Some(scanners), vec![address("203.0.113.9")])
            )
            .await
        ),
        "Block the address is already waiting or running for 203.0.113.9 on this case. Wait for it to finish, or cancel it first."
    );
    assert_eq!(w.runs_without_playbook().await?.len(), 1);

    // The policy's block of another address: stored as the policy's, by its name.
    start_one_step_run(
        &w.service,
        &w.one_step(None, Some(scanners), vec![address("198.51.100.7")]),
    )
    .await?;
    let (name, trigger, policy): (String, String, Option<Uuid>) = sqlx::query_as(
        r#"SELECT "playbookName", "trigger", "securityAutomaticResponsePolicyId" FROM "SecurityPlaybookRun"
           WHERE "securityCaseId" = $1 AND "securityPlaybookId" IS NULL AND "triggeredByUserId" IS NULL"#,
    )
    .bind(w.case)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        (name.as_str(), trigger.as_str(), policy),
        ("Scanners", "Automatic Response", Some(scanners))
    );
    Ok(())
}

/// OneUptime AI's run is one step of an action it takes, on the case it names, once at a time; a
/// refused run writes nothing, and a valid one is stored as OneUptime AI's and queued.
#[tokio::test]
async fn oneuptime_ai_s_run_is_one_step_of_an_action_it_takes_once_at_a_time() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    let step = |action: &str, config: Value| AiStep {
        run_id: Uuid::new_v4(),
        project_id: w.project,
        security_case_id: w.case,
        step: json!({ "id": "ai", "action": action, "config": config }),
        targets: None,
    };

    assert_eq!(
        refusal(
            start_ai_step_run(
                &w.service,
                &step("Email People", json!({ "userIds": [w.ben.to_string()] }))
            )
            .await
        ),
        "\"Email People\" is not an action OneUptime AI runs on a case."
    );
    let runs = find_table("SecurityPlaybookRun").ok_or("SecurityPlaybookRun")?;
    let marked = |data: Vec<(&str, Value)>| {
        let mut create_by = CreateBy::new(
            data.into_iter()
                .map(|(key, value)| (key.to_string(), value))
                .collect(),
            InteractionProps::root(),
        );
        create_by
            .misc_data_props
            .insert("securityPlaybookAiStepRun".to_string(), json!(true));
        create_by
    };
    let priority =
        json!({ "id": "ai", "action": "Set Case Priority", "config": { "priorityId": w.high } });
    assert_eq!(
        refusal(
            w.service
                .create_with(
                    runs,
                    marked(vec![
                        ("projectId", json!(w.project)),
                        ("steps", json!([priority]))
                    ])
                )
                .await
                .map(|_| ())
        ),
        "OneUptime AI's step names its case."
    );
    assert_eq!(
        refusal(
            w.service
                .create_with(
                    runs,
                    marked(vec![
                        ("projectId", json!(w.project)),
                        ("securityCaseId", json!(w.case)),
                        ("steps", json!([priority, priority])),
                    ])
                )
                .await
                .map(|_| ())
        ),
        "OneUptime AI's run is one step of an action it takes."
    );
    assert!(
        w.runs_without_playbook().await?.is_empty(),
        "a refused run writes nothing"
    );

    start_ai_step_run(
        &w.service,
        &step("Set Case Priority", json!({ "priorityId": w.high })),
    )
    .await?;
    assert_eq!(
        w.runs_without_playbook().await?,
        [("OneUptime AI".to_string(), None, "Queued".to_string())]
    );
    assert_eq!(w.queued(RUN_PLAYBOOK_JOB).await?.len(), 1);
    assert_eq!(
        refusal(
            start_ai_step_run(
                &w.service,
                &step("Set Case Priority", json!({ "priorityId": w.high }))
            )
            .await
        ),
        "OneUptime AI's Set the priority is already waiting or running on this case."
    );
    assert_eq!(w.runs_without_playbook().await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn page_on_call_clips_overlong_security_case_title() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(&pool).await?;
    let _ = w.alert_values().await?;
    let policy = w.on_call_policy("Long Title On-Call").await?;
    sqlx::query(r#"UPDATE "SecurityCase" SET "title" = $1 WHERE "_id" = $2"#)
        .bind("z".repeat(500))
        .bind(w.case)
        .execute(&pool)
        .await?;
    let playbook = w
        .playbook(
            "Page Long",
            json!([step(
                "page",
                "Page On-Call",
                json!({ "onCallPolicyId": policy })
            )]),
        )
        .await?;
    let run = w.start(playbook).await?;
    assert_eq!(w.run_queued().await?, 1);
    assert_eq!(w.step_statuses(run).await?, ["Succeeded"]);

    let title: String = sqlx::query_scalar(r#"SELECT "title" FROM "Alert" WHERE "projectId" = $1"#)
        .bind(w.project)
        .fetch_one(&pool)
        .await?;
    assert_eq!(title.chars().count(), 500);
    assert!(title.starts_with("Security case SEC-1: "), "{title}");
    Ok(())
}
