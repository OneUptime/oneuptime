//! Automatic response decisions on a test PostgreSQL and ClickHouse, as the server makes them
//! (#14511): a detection is recorded through the case ingest as the detection rules record it,
//! which queues `SecurityAutomaticResponse:Decide`; the server's registry runs the job; and each
//! test looks at what was done - the policy's records, the case's timeline, the block's run and
//! the page at the hourly limit - never at what a job reported.
//!
//! The project: Ana is its Security Admin. Its case is about 35.205.11.131, an address that
//! guessed passwords (ATT&CK T1110).

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient};
use ou_db_pg::testing::Outage;
use ou_db_pg::workspace_messaging::NotPortedWorkspaceMessaging;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_incidents::hooks::IncidentsHookDeps;
use ou_domain_platform::security_automatic_response::decide::{DecideJob, DECIDE_JOB};
use ou_domain_platform::security_automatic_response::recorder::{
    record_block_step, record_blocks_taking_hold, BlockStepRecord, HoldSweep,
};
use ou_domain_platform::security_automatic_response::trial::finish_due_trials;
use ou_domain_platform::security_case_ingest::{record_detections, SecurityDetectionSignal};
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::testing::refused_writes::{refuse_inserts, PASSES};
use ou_domain_security::playbook::engine::RUN_PLAYBOOK_JOB;
use ou_jobs::PgJobQueue;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::owed_emails::SEND_OWED_EMAIL_JOB;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry, JobExecutionResult};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::{DeadlineReason, JobDeadline};
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

mod signed_in_users;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "security-automatic-response-test-secret";
const ATTACKER: &str = "35.205.11.131";

/// Mail that is kept.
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

/// What a policy recorded of one decision.
/// An action as the test reads it back: value, outcome, whether a trial run, duration, prior
/// blocks, detail, when paged, and its block.
type ActionRow = (
    String,
    String,
    bool,
    Option<String>,
    Option<i32>,
    Option<String>,
    Option<chrono::DateTime<Utc>>,
    Option<Uuid>,
);

/// An alert as the test reads it back: its id, title, description, root cause and state.
type AlertRow = (Uuid, String, Option<String>, Option<String>, Option<Uuid>);

#[derive(Debug, Clone, PartialEq)]
struct Action {
    value: String,
    outcome: String,
    is_trial_run: bool,
    duration: Option<String>,
    prior_block_count: Option<i32>,
    detail: Option<String>,
    paged: bool,
    run: Option<Uuid>,
}

struct World {
    pool: PgPool,
    deps: ExecutorDeps,
    mailbox: Arc<Mailbox>,
    project: Uuid,
    case: Uuid,
    ana: Uuid,
    ch: ClickHouseClient,
}

async fn world(pool: &PgPool, ch: &ClickHouseClient) -> TestResult<World> {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    // The server's own mail settings, as an install that sends email has them.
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
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "securityCaseNumberPrefix", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Acme', $2, 'SEC-', NOW(), NOW())"#,
    )
    .bind(project)
    .bind(format!("acme-{}", project.simple()))
    .execute(pool)
    .await?;
    for (name, flag, order) in [
        ("High", "isHighPriority", 1i16),
        ("Low", "isLowPriority", 2),
    ] {
        let sql = format!(
            r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "{flag}", "order", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#ef4444', TRUE, $5, NOW(), NOW())"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(name)
            .bind(name.to_lowercase())
            .bind(order)
            .execute(pool)
            .await?;
    }
    for (name, flag, order) in [
        ("New", "isNewStatus", 1i16),
        ("Investigating", "isAcknowledgedStatus", 2),
        ("Closed", "isClosedStatus", 3),
    ] {
        let sql = format!(
            r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "{flag}", "order", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#3b82f6', TRUE, $5, NOW(), NOW())"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(name)
            .bind(name.to_lowercase())
            .bind(order)
            .execute(pool)
            .await?;
    }
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Critical', 'critical', '#ef4444', 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Created', '#ef4444', 1, TRUE, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .execute(pool)
    .await?;
    let team = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Security', $3, NOW(), NOW(), 1)"#,
    )
    .bind(team)
    .bind(project)
    .bind(format!("team-{}", team.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "scope", "isBlockPermission", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'SecurityAdmin', 'All', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team)
    .execute(pool)
    .await?;
    let ana = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Ana Lee', $2, $3, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(ana)
    .bind(format!("ana-{}@acme.example.com", ana.simple()))
    .bind(format!("usr-{}", ana.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team)
    .bind(ana)
    .execute(pool)
    .await?;

    let mut hooks = PgHookRegistry::new();
    ou_domain_incidents::hooks::register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false).with_postgres(pool.clone()),
    )?;
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    ou_domain_security::register_model_hooks(
        &mut hooks,
        Some(pool.clone()),
        Arc::new(NotPortedWorkspaceMessaging),
    )?;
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
    .with_clickhouse(ch.clone());

    // The case, opened by OneUptime through its hooks.
    let mut record: PgRow = Map::new();
    record.insert("projectId".to_string(), json!(project));
    record.insert(
        "title".to_string(),
        json!("Password guessing from 35.205.11.131"),
    );
    record.insert("source".to_string(), json!("Manual"));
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
        deps,
        mailbox,
        project,
        case,
        ana,
        ch: ch.clone(),
    };
    world.queued("").await?;
    Ok(world)
}

impl World {
    /// A policy of the project, `kind` in `mode`; an On policy turned on by Ana a day ago.
    async fn policy(&self, kind: &str, mode: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let (name, action, duration, conditions) = match kind {
            "Scanners" => (
                "Scanners",
                "Challenge",
                "OneHour",
                json!({ "mitreTechniques": ["T1595", "T1190"], "requiresEveryRequestTurnedAway": true }),
            ),
            "KnownBadAddresses" => (
                "Known-Bad Addresses",
                "Block",
                "OneDay",
                json!({ "requiresThreatIntel": true }),
            ),
            _ => (
                "Password Guessing",
                "Block",
                "OneHour",
                json!({ "mitreTechniques": ["T1110"] }),
            ),
        };
        let on = mode == "On";
        sqlx::query(
            r#"INSERT INTO "SecurityAutomaticResponsePolicy" ("_id", "version", "projectId", "kind",
                   "name", "mode", "blockAction", "duration", "matchConditions", "turnedOnAt",
                   "turnedOnByUserId", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(kind)
        .bind(name)
        .bind(mode)
        .bind(action)
        .bind(duration)
        .bind(conditions)
        .bind(on.then(|| Utc::now() - ChronoDuration::days(1)))
        .bind(on.then_some(self.ana))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A detection of the case about `address`, with ATT&CK `techniques`, that kept `events`.
    async fn detection(
        &self,
        address: &str,
        techniques: &[&str],
        events: Value,
    ) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityDetection" ("_id", "version", "projectId", "securityCaseId",
                   "title", "source", "fingerprint", "groupValue", "mitreTechniques",
                   "matchedEvents", "firstSeenAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'Password guessing', 'Detection Rule', $4, $5, $6, $7,
                       NOW() - INTERVAL '2 minutes', NOW(), NOW())"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(self.case)
        .bind(format!("rule:{id}"))
        .bind(address)
        .bind(json!(techniques))
        .bind(json!({ "events": events, "outcomes": { "Rejected": 30 } }))
        .execute(&self.pool)
        .await?;
        Ok(id)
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

    /// Runs `job` with `payload` as the server's registry resolves it, as its only try.
    async fn run(&self, job: &str, payload: Value) -> Result<JobExecutionResult, HandlerError> {
        self.run_as(job, payload, (1, 1)).await
    }

    /// Runs `job` with `payload` as the try `attempt` of `attempts`.
    async fn run_as(
        &self,
        job: &str,
        payload: Value,
        (attempt, attempts): (i32, i32),
    ) -> Result<JobExecutionResult, HandlerError> {
        let mut registry = DomainExecutorRegistry::ported_only();
        ou_workers::register_executors(&mut registry, &self.deps);
        ou_domain_platform::register_executors(&mut registry, &self.deps);
        ou_domain_security::register_executors(&mut registry, &self.deps);
        let spec = find_job_spec(job, false)
            .ok_or_else(|| HandlerError::Failed(format!("{job} is in the catalog")))?;
        assert!(registry.runs(spec), "{job} runs on the server");
        let ctx = WorkerJobContext::new(job, spec.queue, payload, JobDeadline::none())
            .with_attempt(attempt, attempts);
        registry.resolve(spec).execute(spec, &ctx).await
    }

    /// The policy decides about `address` of `detection`, as the job the screen queued asks.
    async fn decide(
        &self,
        policy: Uuid,
        detection: Uuid,
        address: &str,
    ) -> TestResult<JobExecutionResult> {
        Ok(self
            .try_to_decide(policy, detection, address, (1, 1))
            .await?)
    }

    /// [`Self::decide`] as the try `attempt` of `attempts`.
    async fn try_to_decide(
        &self,
        policy: Uuid,
        detection: Uuid,
        address: &str,
        attempt_of: (i32, i32),
    ) -> Result<JobExecutionResult, HandlerError> {
        let job = DecideJob {
            project_id: self.project,
            policy_id: policy,
            security_case_id: self.case,
            security_detection_id: detection,
            address: address.to_string(),
            first_event_at: None,
        };
        let payload = json!({ "jobName": DECIDE_JOB, "data": job.to_json() });
        self.run_as(DECIDE_JOB, payload, attempt_of).await
    }

    /// Gives the table `from` the name `to`: what reads it fails until it has its own again.
    async fn rename(&self, from: &str, to: &str) -> TestResult {
        let sql = format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// What `policy` recorded, the oldest first.
    async fn actions(&self, policy: Uuid) -> TestResult<Vec<Action>> {
        let rows: Vec<ActionRow> = sqlx::query_as(
            r#"SELECT "value", "outcome", "isTrialRun", "duration", "priorBlockCount", "detail",
                          "pagedAt", "securityPlaybookRunId"
                   FROM "SecurityAutomaticResponseAction"
                   WHERE "securityAutomaticResponsePolicyId" = $1 ORDER BY "createdAt", "_id""#,
        )
        .bind(policy)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(
                |(
                    value,
                    outcome,
                    is_trial_run,
                    duration,
                    prior_block_count,
                    detail,
                    paged_at,
                    run,
                )| Action {
                    value,
                    outcome,
                    is_trial_run,
                    duration,
                    prior_block_count,
                    detail,
                    paged: paged_at.is_some(),
                    run,
                },
            )
            .collect())
    }

    /// What the case's timeline says of its responses, the oldest first.
    async fn lines(&self) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "feedInfoInMarkdown" FROM "SecurityCaseFeed"
               WHERE "securityCaseId" = $1 AND "securityCaseFeedEventType" = 'ResponseAction'
               ORDER BY "createdAt", "_id""#,
        )
        .bind(self.case)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The playbook runs on the case: who started them, for which policy, and their steps.
    async fn runs(&self) -> TestResult<Vec<(Uuid, String, Option<Uuid>, String, Value)>> {
        Ok(sqlx::query_as(
            r#"SELECT "_id", "trigger", "securityAutomaticResponsePolicyId", "playbookName", "steps"
               FROM "SecurityPlaybookRun" WHERE "securityCaseId" = $1 ORDER BY "createdAt""#,
        )
        .bind(self.case)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Has Ana emailed at `address` at once about a new alert of the project's severity, by a rule
    /// of her own, as a person's default rules do.
    async fn email_rule_for_alerts(&self, address: &str) -> TestResult {
        let email = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "UserEmail" ("_id", "projectId", "userId", "email", "verificationCode",
                   "isVerified", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, '123456', TRUE, 1, NOW(), NOW())"#,
        )
        .bind(email)
        .bind(self.project)
        .bind(self.ana)
        .bind(address)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserNotificationRule" ("_id", "projectId", "userId", "ruleType",
                   "alertSeverityId", "userEmailId", "notifyAfterMinutes", "isOptOut", "version",
                   "createdAt", "updatedAt")
               SELECT $1, $2, $3, 'When alert on-call policy is executed', s."_id", $4, 0, FALSE,
                      1, NOW(), NOW()
               FROM "AlertSeverity" s WHERE s."projectId" = $2"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project)
        .bind(self.ana)
        .bind(email)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The mail sent since the last look, once the queue sent what waits in it: to whom, and its
    /// subject and HTML.
    async fn mail(&self) -> TestResult<Vec<(String, String, String)>> {
        let mail = self.deps.effective_mail_service();
        for email in self.queued(SEND_OWED_EMAIL_JOB).await? {
            mail.send_owed_email_of(&email).await?;
        }
        let sent = std::mem::take(&mut *self.mailbox.0.lock());
        let sent = sent.into_iter();
        Ok(sent
            .map(|message| (message.to, message.subject, message.html))
            .collect())
    }

    /// A record of `policy` about `value`, made `minutes_ago`, as a decision wrote it.
    async fn action(
        &self,
        policy: Uuid,
        value: &str,
        (outcome, is_trial_run, minutes_ago): (&str, bool, i64),
        (block, run): (Option<Uuid>, Option<Uuid>),
    ) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityAutomaticResponseAction" ("_id", "version", "projectId",
                   "securityAutomaticResponsePolicyId", "policyName", "securityCaseId", "value",
                   "outcome", "isTrialRun", "blockAction", "duration", "priorBlockCount",
                   "firstRequestAt", "securityBlockId", "securityPlaybookRunId", "createdAt",
                   "updatedAt")
               VALUES ($1, 1, $2, $3, 'Password Guessing', $4, $5, $6, $7, 'Block', 'OneDay', 0,
                       NOW() - make_interval(mins => $8) - INTERVAL '41 seconds', $9, $10,
                       NOW() - make_interval(mins => $8), NOW())"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(policy)
        .bind(self.case)
        .bind(value)
        .bind(outcome)
        .bind(is_trial_run)
        .bind(i32::try_from(minutes_ago)?)
        .bind(block)
        .bind(run)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// An active block of `value`, made `minutes_ago` by a policy.
    async fn block(&self, value: &str, minutes_ago: i64) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityBlock" ("_id", "version", "projectId", "indicatorType", "value",
                   "action", "state", "source", "reach", "securityCaseId", "expiresAt",
                   "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'IpAddress', $3, 'Block', 'Active', 'AutomaticResponse', 'Edge',
                       $4, NOW() + INTERVAL '1 day', NOW() - make_interval(mins => $5), NOW())"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(value)
        .bind(self.case)
        .bind(i32::try_from(minutes_ago)?)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// The block holds at Cloudflare from now on.
    async fn holds_at_cloudflare(&self, block: Uuid) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "SecurityBlockEnforcement" ("_id", "version", "projectId",
                   "securityBlockId", "destinationKey", "provider", "destinationName", "state",
                   "appliedAt", "lastConfirmedAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'Cloudflare', 'Cloudflare', 'Applied', NOW(), NOW(),
                       NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project)
        .bind(block)
        .bind(format!("Cloudflare:{}", Uuid::new_v4()))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// A server span of the project's app, `hours_ago`, from `address`, naming `user`.
    async fn request(&self, address: &str, user: &str, hours_ago: i64) -> TestResult {
        let time = Utc::now() - ChronoDuration::hours(hours_ago);
        let row = json!({
            "projectId": self.project.to_string(),
            "primaryEntityId": self.project.to_string(),
            "startTime": format_clickhouse_datetime64(time),
            "endTime": format_clickhouse_datetime64(time),
            "traceId": Uuid::new_v4().simple().to_string(),
            "spanId": Uuid::new_v4().simple().to_string()[..16].to_string(),
            "name": "POST /login",
            "kind": "SPAN_KIND_SERVER",
            "attributes": { "client.address": address, "enduser.id": user },
            "_id": Uuid::now_v7().to_string(),
            "createdAt": format_clickhouse_datetime(time),
            "retentionDate": format_clickhouse_datetime(time + ChronoDuration::days(30)),
        });
        self.ch
            .insert_json_each_row_bytes("SpanItemV3", format!("{row}\n").as_bytes())
            .await?;
        Ok(())
    }
}

/// An event the detection kept: a request from `address`, read from the connection itself.
fn kept_from(address: &str) -> Value {
    json!([{
        "eventUid": Uuid::new_v4().to_string(),
        "time": (Utc::now() - ChronoDuration::minutes(3)).to_rfc3339(),
        "principalIp": address,
        "attributes": { "oneuptime.request.client_address_trust": "peer" },
    }])
}

const TABLES: [&str; 4] = [
    "SecurityEventItemV1",
    "SpanItemV3",
    "LogItemV3",
    "ThreatIntelIndicatorItemV1",
];

/// A policy in its trial run records what it would have done - a block for the ladder's first
/// length - says so on the case, and does nothing else: no run, no block. The same address is not
/// decided about again while that block would hold.
#[tokio::test]
async fn a_trial_run_records_what_it_would_have_done_and_blocks_nothing() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    let policy = w.policy("PasswordGuessing", "TrialRun").await?;
    let detection = w
        .detection(ATTACKER, &["T1110.003"], kept_from(ATTACKER))
        .await?;
    w.decide(policy, detection, ATTACKER).await?;
    let actions = w.actions(policy).await?;
    assert_eq!(
        actions,
        [Action {
            value: ATTACKER.to_string(),
            outcome: "Blocked".to_string(),
            is_trial_run: true,
            duration: Some("OneHour".to_string()),
            prior_block_count: Some(0),
            detail: None,
            paged: false,
            run: None,
        }]
    );
    assert_eq!(
        w.lines().await?,
        ["🧪 Trial run: the Password Guessing policy would have blocked `35.205.11.131` for 1 hour. It only records what it would do until it is turned on, so nothing was blocked."]
    );
    assert!(w.runs().await?.is_empty());
    let blocks: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "SecurityBlock" WHERE "projectId" = $1"#)
            .bind(w.project)
            .fetch_one(&w.pool)
            .await?;
    assert_eq!(blocks, 0);

    // Decided lately: the next detection of the address in the hour adds nothing.
    let again = w
        .detection(ATTACKER, &["T1110"], kept_from(ATTACKER))
        .await?;
    w.decide(policy, again, ATTACKER).await?;
    assert_eq!(w.actions(policy).await?.len(), 1);
    Ok(())
}

/// A policy that is on blocks through the playbook engine: a one-step run of Block the address
/// for the policy, with nobody's approval to wait for - the step says Ana turned it on - queued
/// to run; its record names the run.
#[tokio::test]
async fn a_policy_that_is_on_starts_its_block_as_a_one_step_run() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    let policy = w.policy("PasswordGuessing", "On").await?;
    let detection = w
        .detection(ATTACKER, &["T1110"], kept_from(ATTACKER))
        .await?;
    w.decide(policy, detection, ATTACKER).await?;
    let actions = w.actions(policy).await?;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].outcome, "Blocked");
    assert!(!actions[0].is_trial_run);
    let runs = w.runs().await?;
    assert_eq!(runs.len(), 1);
    let (run, trigger, run_policy, name, steps) = &runs[0];
    assert_eq!(actions[0].run, Some(*run));
    assert_eq!(trigger, "Automatic Response");
    assert_eq!(*run_policy, Some(policy));
    assert_eq!(name, "Password Guessing");
    assert_eq!(steps[0]["action"], "Block Address");
    assert_eq!(steps[0]["config"]["blockAction"], "Block");
    assert_eq!(steps[0]["config"]["duration"], "OneHour");
    assert_eq!(steps[0]["approvalTurnedOff"]["byUserId"], w.ana.to_string());
    let queued = w.queued(RUN_PLAYBOOK_JOB).await?;
    assert_eq!(queued.len(), 1, "{queued:?}");
    Ok(())
}

/// The guardrails, each said on the policy's record and the case: never one of the project's own
/// addresses (without naming the host that holds it); never an address a signed-in user used
/// lately; never an address a private proxy nothing vouches for forwarded; never while a scrub
/// rule hides the addresses a signed-in user would be seen from.
#[tokio::test]
async fn the_guardrails_spare_an_address_and_say_why() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    let policy = w.policy("PasswordGuessing", "On").await?;

    // One of the project's own: a host holds it.
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "hostIpAddresses")
           VALUES ($1, 1, $2, 'web-3', 'web-3', 'host-web-3', '203.0.113.7')"#,
    )
    .bind(Uuid::new_v4())
    .bind(w.project)
    .execute(&w.pool)
    .await?;
    let own = w
        .detection("203.0.113.7", &["T1110"], kept_from("203.0.113.7"))
        .await?;
    w.decide(policy, own, "203.0.113.7").await?;

    // A signed-in user's: Jane signed in from it yesterday.
    w.request("198.51.100.23", "jane@example.com", 24).await?;
    let jane = w
        .detection("198.51.100.23", &["T1110"], kept_from("198.51.100.23"))
        .await?;
    w.decide(policy, jane, "198.51.100.23").await?;

    // Forwarded by a private proxy the project never listed.
    let forwarded = json!([{
        "eventUid": Uuid::new_v4().to_string(),
        "time": (Utc::now() - ChronoDuration::minutes(3)).to_rfc3339(),
        "principalIp": "198.51.100.40",
        "attributes": {
            "oneuptime.request.client_address_trust": "trusted-proxy",
            "oneuptime.request.forwarded_by": "10.0.0.9",
        },
    }]);
    let proxied = w.detection("198.51.100.40", &["T1110"], forwarded).await?;
    w.decide(policy, proxied, "198.51.100.40").await?;

    // A detection that kept no event cannot say how its address was read.
    let unread = w.detection("198.51.100.41", &["T1110"], json!([])).await?;
    w.decide(policy, unread, "198.51.100.41").await?;

    // A scrub rule redacts client addresses in logs: who signed in cannot be told.
    sqlx::query(
        r#"INSERT INTO "LogScrubRule" ("_id", "version", "projectId", "name", "patternType",
               "scrubAction", "fieldsToScrub", "isEnabled", "sortOrder", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Hide addresses', 'ipAddress', 'redact', 'both', TRUE, 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(w.project)
    .execute(&w.pool)
    .await?;
    let hidden = w
        .detection("198.51.100.50", &["T1110"], kept_from("198.51.100.50"))
        .await?;
    w.decide(policy, hidden, "198.51.100.50").await?;

    let actions = w.actions(policy).await?;
    let outcomes: Vec<(&str, &str)> = actions
        .iter()
        .map(|action| (action.value.as_str(), action.outcome.as_str()))
        .collect();
    assert_eq!(
        outcomes,
        [
            ("203.0.113.7", "SparedProtected"),
            ("198.51.100.23", "SparedSignedIn"),
            ("198.51.100.40", "SparedUnvouchedProxy"),
            ("198.51.100.41", "SparedUnvouchedProxy"),
            ("198.51.100.50", "SparedCannotTell"),
        ]
    );
    let detail = |index: usize| actions[index].detail.clone().unwrap_or_default();
    assert_eq!(
        detail(0),
        "203.0.113.7 is one of your project's own addresses."
    );
    assert!(detail(1).starts_with("A signed-in user used 198.51.100.23 in the last 30 days: jane@example.com on your app's requests."), "{}", detail(1));
    assert!(
        detail(2).starts_with(
            "198.51.100.40 came through 10.0.0.9, a private address you haven't listed as a proxy."
        ),
        "{}",
        detail(2)
    );
    assert!(
        detail(3).starts_with("198.51.100.41 came through proxies OneUptime can't name"),
        "{}",
        detail(3)
    );
    assert_eq!(
        detail(4),
        "Your scrub rule Hide addresses hides client addresses in your logs, so OneUptime cannot tell whether a signed-in user used 198.51.100.50. It is left for a person: hash addresses instead to let OneUptime check."
    );
    // Nothing was blocked, and the case says why each address was left alone.
    assert!(w.runs().await?.is_empty());
    let lines = w.lines().await?;
    assert_eq!(lines.len(), 5);
    assert!(
        lines[0].starts_with("🛡️ The Password Guessing policy left `203.0.113.7` alone."),
        "{}",
        lines[0]
    );
    assert!(!lines.concat().contains("web-3"));
    Ok(())
}

/// The repeat-offender ladder lengthens the block of an address blocked before - an expired block
/// counts, a lifted one does not - and the project's hourly limit stops the policies and pages the
/// project's security owners, once an hour: an alert of the project, and a direct page of each of
/// them about it through their own notification rules.
#[tokio::test]
async fn the_ladder_lengthens_a_block_and_the_hourly_limit_stops_and_pages() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    let policy = w.policy("PasswordGuessing", "TrialRun").await?;
    for (state, days) in [("Expired", 3), ("Lifted", 2)] {
        sqlx::query(
            r#"INSERT INTO "SecurityBlock" ("_id", "version", "projectId", "indicatorType", "value",
                   "action", "state", "source", "reach", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'IpAddress', $3, 'Block', $4, 'Person', 'Edge',
                       NOW() - make_interval(days => $5), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(w.project)
        .bind(ATTACKER)
        .bind(state)
        .bind(days)
        .execute(&w.pool)
        .await?;
    }
    let detection = w
        .detection(ATTACKER, &["T1110"], kept_from(ATTACKER))
        .await?;
    w.decide(policy, detection, ATTACKER).await?;
    let first = w.actions(policy).await?;
    assert_eq!(first[0].duration.as_deref(), Some("OneDay"));
    assert_eq!(first[0].prior_block_count, Some(1));
    assert!(w.lines().await?[0]
        .contains("For that long because it was blocked once before in the last 30 days."));

    // The project allows one automatic block an hour, and an On policy made it already.
    sqlx::query(
        r#"UPDATE "Project" SET "securityAutomaticResponseMaxBlocksPerHour" = 1 WHERE "_id" = $1"#,
    )
    .bind(w.project)
    .execute(&w.pool)
    .await?;
    // Ana, its Security Admin, is emailed at once about a new alert of the project's severity.
    let on_call_email = "ana-on-call@acme.example.com";
    w.email_rule_for_alerts(on_call_email).await?;
    // A project has one policy of each ready kind: the one that is on is its own.
    let on = w.policy("Custom", "On").await?;
    let made = w
        .detection("198.51.100.60", &["T1110"], kept_from("198.51.100.60"))
        .await?;
    w.decide(on, made, "198.51.100.60").await?;
    let stopped = w
        .detection("198.51.100.61", &["T1110"], kept_from("198.51.100.61"))
        .await?;
    w.decide(on, stopped, "198.51.100.61").await?;
    let again = w
        .detection("198.51.100.62", &["T1110"], kept_from("198.51.100.62"))
        .await?;
    w.decide(on, again, "198.51.100.62").await?;
    let actions = w.actions(on).await?;
    let outcomes: Vec<(&str, bool)> = actions
        .iter()
        .map(|action| (action.outcome.as_str(), action.paged))
        .collect();
    // The first stop paged the security owners; the next, within the hour, did not page again.
    assert_eq!(
        outcomes,
        [
            ("Blocked", false),
            ("StoppedAtLimit", true),
            ("StoppedAtLimit", false)
        ]
    );
    assert_eq!(
        actions[1].detail.as_deref(),
        Some("The project's policies reached its limit of 1 automatic block an hour.")
    );

    // The page is an alert of the project, in its created state, saying what stopped and where it
    // came from...
    let alerts: Vec<AlertRow> = sqlx::query_as(
        r#"SELECT "_id", "title", "description", "rootCause", "currentAlertStateId"
               FROM "Alert" WHERE "projectId" = $1"#,
    )
    .bind(w.project)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(alerts.len(), 1, "{alerts:?}");
    let (alert, title, description, root_cause, state) = &alerts[0];
    assert_eq!(
        title,
        "Automatic response stopped at its limit of 1 automatic block an hour"
    );
    assert_eq!(
        description.as_deref(),
        Some("Your automatic response policies reached your project's limit of 1 automatic block an hour, so they stopped blocking. An attack this large needs a person.\n\nThe Password Guessing policy did not act on `198.51.100.61`. Open Security Events -> Playbooks -> Automatic Response to see what the policies did, or to change the limit under More settings, and the case to block addresses by hand.")
    );
    assert_eq!(
        root_cause.as_deref(),
        Some("Paged by an automatic response policy of Security Events.")
    );
    assert!(state.is_some(), "the alert is in its created state");

    // ...and a direct page of Ana about it: a run with no policy behind it, her page, and the
    // email her rule sent.
    let runs: Vec<(Option<Uuid>, String, String, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "onCallDutyPolicyId", "status", "statusMessage", "triggeredByAlertId"
           FROM "OnCallDutyPolicyExecutionLog" WHERE "projectId" = $1"#,
    )
    .bind(w.project)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(
        runs,
        [(
            None,
            "Executing".to_string(),
            "1 person was paged.".to_string(),
            Some(*alert)
        )]
    );
    let pages: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "userId", "triggeredByAlertId" FROM "UserOnCallLog" WHERE "projectId" = $1"#,
    )
    .bind(w.project)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(pages, [(w.ana, Some(*alert))]);
    let paged: Vec<String> = w
        .mail()
        .await?
        .into_iter()
        .filter(|(to, ..)| to == on_call_email)
        .map(|(_, subject, _)| subject)
        .collect();
    assert_eq!(paged.len(), 1, "{paged:?}");

    // The case says so on both stops.
    let lines = w.lines().await?;
    let limited: Vec<&String> = lines.iter().filter(|line| line.starts_with("⚠️")).collect();
    assert_eq!(limited.len(), 2);
    assert!(
        limited.iter().all(|line| line
            .ends_with("Your security owners were paged: an attack this large needs a person.")),
        "{limited:?}"
    );
    Ok(())
}

/// At the hourly limit a project with nobody to page - no Security Admin and no Project Owner -
/// pages nobody and raises no alert, and the case says the owners could not be paged.
#[tokio::test]
async fn the_hourly_limit_of_a_project_with_nobody_to_page_says_so() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    sqlx::query(r#"DELETE FROM "TeamPermission" WHERE "projectId" = $1"#)
        .bind(w.project)
        .execute(&w.pool)
        .await?;
    sqlx::query(
        r#"UPDATE "Project" SET "securityAutomaticResponseMaxBlocksPerHour" = 1 WHERE "_id" = $1"#,
    )
    .bind(w.project)
    .execute(&w.pool)
    .await?;
    let on = w.policy("Custom", "On").await?;
    for address in ["198.51.100.60", "198.51.100.61"] {
        let detection = w.detection(address, &["T1110"], kept_from(address)).await?;
        w.decide(on, detection, address).await?;
    }
    let outcomes: Vec<(String, bool)> = w
        .actions(on)
        .await?
        .into_iter()
        .map(|action| (action.outcome, action.paged))
        .collect();
    assert_eq!(
        outcomes,
        [
            ("Blocked".to_string(), false),
            ("StoppedAtLimit".to_string(), false)
        ]
    );
    for table in ["Alert", "OnCallDutyPolicyExecutionLog", "UserOnCallLog"] {
        let rows: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*) FROM "{table}" WHERE "projectId" = $1"#
        )))
        .bind(w.project)
        .fetch_one(&w.pool)
        .await?;
        assert_eq!(rows, 0, "{table}");
    }
    let lines = w.lines().await?;
    assert!(
        lines.iter().any(|line| line.starts_with("⚠️") && line.ends_with(
            "OneUptime could not page your security owners: make sure the project has a Security Admin or a Project Owner who can be paged."
        )),
        "{lines:?}"
    );
    Ok(())
}

/// While the only security owner is away with nobody covering, further addresses past the hourly
/// limit raise no second alert; once the owner returns within the hour, the next address pages
/// them about that same alert; an hour later, a new limit hit raises a new alert (#20938).
#[tokio::test]
async fn at_the_hourly_limit_while_nobody_can_be_paged_there_is_one_alert_an_hour() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    sqlx::query(
        r#"UPDATE "Project" SET "securityAutomaticResponseMaxBlocksPerHour" = 1 WHERE "_id" = $1"#,
    )
    .bind(w.project)
    .execute(&w.pool)
    .await?;
    let on_call_email = "ana-on-call@acme.example.com";
    w.email_rule_for_alerts(on_call_email).await?;
    // Ana is away with nobody covering for her.
    let away_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyUserOverride" (
               "_id", "version", "projectId", "overrideUserId", "routeAlertsToUserId",
               "startsAt", "endsAt", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, NULL, NOW() - interval '1 hour', NOW() + interval '1 hour', 'System', NOW(), NOW())"#,
    )
    .bind(away_id)
    .bind(w.project)
    .bind(w.ana)
    .execute(&w.pool)
    .await?;

    let on = w.policy("Custom", "On").await?;
    let first = w
        .detection("198.51.100.60", &["T1110"], kept_from("198.51.100.60"))
        .await?;
    w.decide(on, first, "198.51.100.60").await?;
    for last in 61..=70 {
        let address = format!("198.51.100.{last}");
        let detection = w
            .detection(&address, &["T1110"], kept_from(&address))
            .await?;
        w.decide(on, detection, &address).await?;
    }

    let alerts: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Alert" WHERE "projectId" = $1 ORDER BY "createdAt" ASC"#,
    )
    .bind(w.project)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(alerts.len(), 1, "one alert for all ten stops: {alerts:?}");
    let first_alert = alerts[0];
    let runs_while_away: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog" WHERE "projectId" = $1"#,
    )
    .bind(w.project)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(runs_while_away, 1, "no repeated empty runs while away");
    assert!(w.actions(on).await?.iter().all(|action| !action.paged));
    let away_lines: Vec<String> = w
        .lines()
        .await?
        .into_iter()
        .filter(|line| line.starts_with("⚠️"))
        .collect();
    assert_eq!(away_lines.len(), 10);
    assert!(
        away_lines.iter().all(|line| line.ends_with(
            "OneUptime could not page your security owners: make sure the project has a Security Admin or a Project Owner who can be paged."
        )),
        "{away_lines:?}"
    );

    // Ana returns within the hour: the next address pages her about that same alert.
    sqlx::query(r#"DELETE FROM "OnCallDutyPolicyUserOverride" WHERE "_id" = $1"#)
        .bind(away_id)
        .execute(&w.pool)
        .await?;
    for address in ["198.51.100.71", "198.51.100.72"] {
        let detection = w.detection(address, &["T1110"], kept_from(address)).await?;
        w.decide(on, detection, address).await?;
    }
    let alerts_after_return: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Alert" WHERE "projectId" = $1 ORDER BY "createdAt" ASC"#,
    )
    .bind(w.project)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(alerts_after_return, [first_alert]);
    let pages: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "userId", "triggeredByAlertId" FROM "UserOnCallLog" WHERE "projectId" = $1"#,
    )
    .bind(w.project)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(pages, [(w.ana, Some(first_alert))]);
    let paged_actions: Vec<bool> = w
        .actions(on)
        .await?
        .into_iter()
        .filter(|action| action.outcome == "StoppedAtLimit")
        .map(|action| action.paged)
        .collect();
    assert_eq!(paged_actions.iter().filter(|paged| **paged).count(), 1);
    let paged_mail: Vec<String> = w
        .mail()
        .await?
        .into_iter()
        .filter(|(to, ..)| to == on_call_email)
        .map(|(_, subject, _)| subject)
        .collect();
    assert_eq!(paged_mail.len(), 1, "{paged_mail:?}");

    // An hour later, hitting the limit again raises a new alert and pages Ana about it.
    for statement in [
        r#"UPDATE "Alert" SET "createdAt" = NOW() - interval '2 hours' WHERE "projectId" = $1"#,
        r#"UPDATE "SecurityAutomaticResponseAction"
           SET "createdAt" = NOW() - interval '2 hours',
               "pagedAt" = CASE WHEN "pagedAt" IS NOT NULL THEN NOW() - interval '2 hours' END
           WHERE "projectId" = $1"#,
        r#"UPDATE "SecurityBlock" SET "createdAt" = NOW() - interval '2 hours' WHERE "projectId" = $1"#,
    ] {
        sqlx::query(statement)
            .bind(w.project)
            .execute(&w.pool)
            .await?;
    }
    for address in ["198.51.100.80", "198.51.100.81"] {
        let detection = w.detection(address, &["T1110"], kept_from(address)).await?;
        w.decide(on, detection, address).await?;
    }
    let alerts_next_hour: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Alert" WHERE "projectId" = $1 ORDER BY "createdAt" ASC"#,
    )
    .bind(w.project)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(alerts_next_hour.len(), 2, "{alerts_next_hour:?}");
    let second_alert = alerts_next_hour[1];
    let pages_next_hour: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "userId", "triggeredByAlertId" FROM "UserOnCallLog"
           WHERE "projectId" = $1 ORDER BY "createdAt" ASC"#,
    )
    .bind(w.project)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(
        pages_next_hour,
        [(w.ana, Some(first_alert)), (w.ana, Some(second_alert))]
    );
    Ok(())
}

/// A detection recorded through the case ingest is screened by the project's policies at once:
/// a decision is queued for each policy in its trial run or on that may act on it, and none for a
/// policy that is off.
#[tokio::test]
async fn a_recorded_detection_is_screened_and_its_decision_queued() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    let trial = w.policy("PasswordGuessing", "TrialRun").await?;
    w.policy("Scanners", "Off").await?;
    let signal = SecurityDetectionSignal {
        project_id: w.project,
        source: "Detection Rule".to_string(),
        fingerprint: format!("rule:guessing:{ATTACKER}"),
        title: "Password guessing".to_string(),
        severity: "High".to_string(),
        event_count: 30,
        group_value: Some(ATTACKER.to_string()),
        mitre_techniques: vec!["T1110.001".to_string()],
        seen_at: Utc::now(),
        ..SecurityDetectionSignal::default()
    };
    let recorded = record_detections(&w.deps, vec![signal]).await;
    assert_eq!(recorded.cases_opened, 1);
    let decisions = w.queued(DECIDE_JOB).await?;
    assert_eq!(decisions.len(), 1, "{decisions:?}");
    let job = DecideJob::read(&decisions[0]["data"]).ok_or("a decision")?;
    assert_eq!(job.policy_id, trial);
    assert_eq!(job.address, ATTACKER);
    let detection: Uuid =
        sqlx::query_scalar(r#"SELECT "securityCaseId" FROM "SecurityDetection" WHERE "_id" = $1"#)
            .bind(job.security_detection_id)
            .fetch_one(&w.pool)
            .await?;
    assert_eq!(detection, job.security_case_id);
    Ok(())
}

/// A decision that waits for another one of its project, or that cannot read or write what it
/// needs, is made by a later try: one block and one record of it, however many tries it takes.
#[tokio::test]
async fn a_decision_that_cannot_be_made_now_is_made_by_a_later_try_once() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    let policy = w.policy("PasswordGuessing", "On").await?;
    let detection = w
        .detection(ATTACKER, &["T1110"], kept_from(ATTACKER))
        .await?;

    // Another decision of the project is being made.
    let locks = Semaphore::from_backend(None);
    let lock = LockRequest::new("SecurityAutomaticResponse", w.project.to_string());
    let held = locks.lock(lock).await?;
    let waits = w.try_to_decide(policy, detection, ATTACKER, (1, 10)).await;
    assert!(
        matches!(waits, Err(HandlerError::NotItsTurn { .. })),
        "{waits:?}"
    );
    locks.release(&held).await?;

    // The blocklist cannot be read.
    w.rename("SecurityBlock", "Away").await?;
    let failed = w.try_to_decide(policy, detection, ATTACKER, (1, 10)).await;
    assert!(matches!(failed, Err(HandlerError::Failed(_))), "{failed:?}");
    w.rename("Away", "SecurityBlock").await?;

    // The database takes neither the block's run nor, at the next try, its record.
    for table in ["SecurityPlaybookRun", "SecurityAutomaticResponseAction"] {
        refuse_inserts(&w.pool, table, "", 1, PASSES).await?;
        let failed = w.try_to_decide(policy, detection, ATTACKER, (2, 10)).await;
        assert!(
            matches!(failed, Err(HandlerError::Failed(_))),
            "{table}: {failed:?}"
        );
    }
    assert!(w.actions(policy).await?.is_empty());
    assert!(w.runs().await?.is_empty(), "a block without its record");
    assert!(w.lines().await?.is_empty());

    for attempt in [3, 4] {
        w.try_to_decide(policy, detection, ATTACKER, (attempt, 10))
            .await?;
    }
    let actions = w.actions(policy).await?;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].outcome, "Blocked");
    let runs = w.runs().await?;
    assert_eq!(runs.len(), 1);
    assert_eq!(actions[0].run, Some(runs[0].0));

    // A person closed the case before the next decision was made: it is not made any more.
    let late = w
        .detection("198.51.100.77", &["T1110"], kept_from("198.51.100.77"))
        .await?;
    sqlx::query(r#"UPDATE "SecurityCase" SET "closedAt" = NOW() WHERE "_id" = $1"#)
        .bind(w.case)
        .execute(&w.pool)
        .await?;
    w.try_to_decide(policy, late, "198.51.100.77", (1, 10))
        .await?;
    assert_eq!(w.actions(policy).await?.len(), 1);
    Ok(())
}

/// Known-bad addresses are what a policy is for, and whether the project's threat intel lists one
/// cannot be read: it is asked again, and the address is left to a person after that, as the case
/// says.
#[tokio::test]
async fn an_address_whose_threat_intel_cannot_be_read_is_left_to_a_person() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    let policy = w.policy("KnownBadAddresses", "On").await?;
    let detection = w.detection(ATTACKER, &[], kept_from(ATTACKER)).await?;
    w.ch.execute("RENAME TABLE ThreatIntelIndicatorItemV1 TO Away")
        .await?;
    let failed = w.try_to_decide(policy, detection, ATTACKER, (1, 10)).await;
    assert!(matches!(failed, Err(HandlerError::Failed(_))), "{failed:?}");
    assert!(w.actions(policy).await?.is_empty());

    w.try_to_decide(policy, detection, ATTACKER, (5, 10))
        .await?;
    let actions = w.actions(policy).await?;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].outcome, "SparedCannotTell");
    let lines = w.lines().await?;
    assert_eq!(lines.len(), 1);
    assert!(
        lines[0].contains("cannot tell whether it lists"),
        "{}",
        lines[0]
    );
    assert!(w.runs().await?.is_empty());
    Ok(())
}

/// A decision that could not be made by its last try is said on the case, which a person takes from
/// there.
#[tokio::test]
async fn a_decision_that_is_never_made_is_said_on_its_case() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    let policy = w.policy("PasswordGuessing", "On").await?;
    let detection = w
        .detection(ATTACKER, &["T1110"], kept_from(ATTACKER))
        .await?;
    w.rename("SecurityBlock", "Away").await?;
    let failed = w.try_to_decide(policy, detection, ATTACKER, (10, 10)).await;
    assert!(matches!(failed, Err(HandlerError::Failed(_))), "{failed:?}");
    assert!(w.actions(policy).await?.is_empty());
    let lines = w.lines().await?;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].starts_with(
            "🛡️ The Password Guessing policy left `35.205.11.131` alone. OneUptime tried several times"
        ),
        "{}",
        lines[0]
    );
    Ok(())
}

/// A policy's block is said on its case once a destination holds it - where, for how long, and
/// how long after the address's first request - and the case's time to block is its; a record
/// whose block was never made within half an hour is failed with its run's words.
#[tokio::test]
async fn a_block_that_took_hold_is_said_on_the_case_and_one_never_made_fails() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    let policy = w.policy("PasswordGuessing", "On").await?;
    let block = w.block(ATTACKER, 1).await?;
    // Decided just now: its block holds at Cloudflare from now on.
    let held = w
        .action(policy, ATTACKER, ("Blocked", false, 0), (Some(block), None))
        .await?;
    w.holds_at_cloudflare(block).await?;
    // A run that failed before it made its block, 40 minutes ago.
    let run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybookRun" ("_id", "version", "projectId", "securityCaseId",
               "playbookName", "trigger", "status", "errorMessage", "steps", "stepResults",
               "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Password Guessing', 'Automatic Response', 'Failed',
                   'Not enforced anywhere: connect Cloudflare, AWS WAF or a firewall.', '[]', '[]',
                   NOW(), NOW())"#,
    )
    .bind(run)
    .bind(w.project)
    .bind(w.case)
    .execute(&w.pool)
    .await?;
    let lost = w
        .action(
            policy,
            "198.51.100.70",
            ("Blocked", false, 40),
            (None, Some(run)),
        )
        .await?;
    let young = w
        .action(policy, "198.51.100.71", ("Blocked", false, 5), (None, None))
        .await?;

    w.run(
        "SecurityAutomaticResponse:RecordBlocksTakingHold",
        json!({}),
    )
    .await?;

    let (applied, seconds, enforced): (Option<chrono::DateTime<Utc>>, Option<i32>, Option<Value>) =
        sqlx::query_as(
            r#"SELECT "appliedAt", "timeToBlockInSeconds", "enforcedAt"
               FROM "SecurityAutomaticResponseAction" WHERE "_id" = $1"#,
        )
        .bind(held)
        .fetch_one(&w.pool)
        .await?;
    assert!(applied.is_some());
    // First request 41 seconds before the record, held right away.
    assert!(
        seconds.is_some_and(|seconds| (41..=50).contains(&seconds)),
        "{seconds:?}"
    );
    assert_eq!(
        enforced,
        Some(json!({ "destinations": [{ "name": "Cloudflare", "heldAsBlock": false }] }))
    );
    let lines = w.lines().await?;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].starts_with("🛡️ OneUptime blocked `35.205.11.131` at Cloudflare for 24 hours (Password Guessing policy), "),
        "{}",
        lines[0]
    );
    let case_blocked: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "blockedAt" FROM "SecurityCase" WHERE "_id" = $1"#)
            .bind(w.case)
            .fetch_one(&w.pool)
            .await?;
    assert!(case_blocked.is_some());
    let outcome = |id: Uuid| {
        let pool = w.pool.clone();
        async move {
            sqlx::query_as::<_, (String, Option<String>)>(
                r#"SELECT "outcome", "detail" FROM "SecurityAutomaticResponseAction" WHERE "_id" = $1"#,
            )
            .bind(id)
            .fetch_one(&pool)
            .await
        }
    };
    assert_eq!(
        outcome(lost).await?,
        (
            "Failed".to_string(),
            Some("The block was never made: Not enforced anywhere: connect Cloudflare, AWS WAF or a firewall.".to_string())
        )
    );
    assert_eq!(outcome(young).await?, ("Blocked".to_string(), None));

    // Said once: the next sweep finds nothing more to say.
    w.run(
        "SecurityAutomaticResponse:RecordBlocksTakingHold",
        json!({}),
    )
    .await?;
    assert_eq!(w.lines().await?.len(), 1);
    Ok(())
}

/// A block that holds nowhere keeps no place in front of the others, and a sweep goes on until no
/// record is left, however few one statement reads (#17772).
#[tokio::test]
async fn a_block_that_holds_nowhere_stands_in_front_of_no_other() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    let policy = w.policy("PasswordGuessing", "On").await?;
    let mut blocks: Vec<Uuid> = Vec::new();
    for (address, minutes) in [
        ("198.51.100.1", 90),
        ("198.51.100.2", 80),
        ("198.51.100.3", 70),
    ] {
        let block = w.block(address, minutes).await?;
        w.action(
            policy,
            address,
            ("Blocked", false, minutes),
            (Some(block), None),
        )
        .await?;
        blocks.push(block);
    }
    w.action(policy, "198.51.100.4", ("Blocked", false, 60), (None, None))
        .await?;
    // The oldest holds nowhere yet.
    w.holds_at_cloudflare(blocks[1]).await?;
    w.holds_at_cloudflare(blocks[2]).await?;

    // A sweep whose time is over settles nothing, and says how many it left.
    let over = JobDeadline::none();
    over.end(DeadlineReason::Timeout("time is up".to_string()));
    assert_eq!(
        record_blocks_taking_hold(&w.deps, Utc::now(), &over, 1).await?,
        HoldSweep { held: 0, left: 3 }
    );
    let time = JobDeadline::none();
    assert_eq!(
        record_blocks_taking_hold(&w.deps, Utc::now(), &time, 1).await?,
        HoldSweep { held: 2, left: 0 }
    );
    let lines = w.lines().await?;
    assert_eq!(lines.len(), 2, "{lines:?}");
    let never_made: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityAutomaticResponseAction"
           WHERE "value" = '198.51.100.4' AND "outcome" = 'Failed'"#,
    )
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(never_made, 1);

    // Once it holds, the oldest is said on its case too.
    w.holds_at_cloudflare(blocks[0]).await?;
    assert_eq!(
        record_blocks_taking_hold(&w.deps, Utc::now(), &time, 1).await?,
        HoldSweep { held: 1, left: 0 }
    );
    assert_eq!(w.lines().await?.len(), 3);
    Ok(())
}

/// A signed-in user seen from an address a policy blocked, after it blocked it: the block is lifted
/// as OneUptime, the case says so, and Ana is told; a trial run's would-be block records the doubt
/// so its summary can count it.
#[tokio::test]
async fn a_block_is_lifted_once_a_signed_in_user_is_seen_from_its_address() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    let on = w.policy("PasswordGuessing", "On").await?;
    // A project has one policy of each ready kind: the one in its trial run is its own.
    let trial = w.policy("Custom", "TrialRun").await?;
    let block = w.block(ATTACKER, 120).await?;
    let live = w
        .action(on, ATTACKER, ("Blocked", false, 120), (Some(block), None))
        .await?;
    let would = w
        .action(trial, "198.51.100.80", ("Blocked", true, 120), (None, None))
        .await?;
    // Not seen since: Bob's request came before the block.
    let quiet = w
        .action(trial, "198.51.100.81", ("Blocked", true, 30), (None, None))
        .await?;
    w.request(ATTACKER, "jane@example.com", 1).await?;
    w.request("198.51.100.80", "jane@example.com", 1).await?;
    w.request("198.51.100.81", "bob@example.com", 2).await?;

    w.run("SecurityAutomaticResponse:LiftOnDoubt", json!({}))
        .await?;

    let doubt = |id: Uuid| {
        let pool = w.pool.clone();
        async move {
            sqlx::query_scalar::<_, Option<String>>(
                r#"SELECT "doubtDetail" FROM "SecurityAutomaticResponseAction" WHERE "_id" = $1"#,
            )
            .bind(id)
            .fetch_one(&pool)
            .await
        }
    };
    assert_eq!(
        doubt(live).await?.as_deref(),
        Some("A signed-in user was seen from 35.205.11.131 after the policy acted on it: jane@example.com.")
    );
    assert!(doubt(would).await?.is_some());
    assert_eq!(doubt(quiet).await?, None);
    let (state, reason): (String, Option<String>) =
        sqlx::query_as(r#"SELECT "state", "liftReason" FROM "SecurityBlock" WHERE "_id" = $1"#)
            .bind(block)
            .fetch_one(&w.pool)
            .await?;
    assert_eq!(state, "Lifted");
    assert_eq!(
        reason.as_deref(),
        Some("A signed-in user (jane@example.com) was seen from 35.205.11.131, so the Password Guessing policy lifted its block.")
    );
    let lines = w.lines().await?;
    assert!(
        lines.iter().any(|line| line.starts_with("↩️ The Password Guessing policy lifted its block of `35.205.11.131`: a signed-in user was seen from it since (jane@example.com). Your security owners were told.")),
        "{lines:?}"
    );
    let mail = w.mail().await?;
    assert_eq!(mail.len(), 1, "{mail:?}");
    assert!(mail[0].0.starts_with("ana-"));
    assert_eq!(
        mail[0].1,
        "Password Guessing policy lifted its block of 35.205.11.131"
    );
    Ok(())
}

/// A trial run whose week is up is written down as finished, once, and Ana is told what it would
/// have done and asked to turn it on.
#[tokio::test]
async fn a_finished_trial_run_is_written_down_and_its_owners_told() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    let policy = w.policy("PasswordGuessing", "TrialRun").await?;
    sqlx::query(
        r#"UPDATE "SecurityAutomaticResponsePolicy"
           SET "trialStartedAt" = NOW() - INTERVAL '7 days', "trialEndsAt" = NOW() - INTERVAL '1 minute'
           WHERE "_id" = $1"#,
    )
    .bind(policy)
    .execute(&w.pool)
    .await?;
    w.action(policy, ATTACKER, ("Blocked", true, 60), (None, None))
        .await?;
    w.action(policy, "198.51.100.90", ("Blocked", true, 50), (None, None))
        .await?;
    w.action(
        policy,
        "203.0.113.7",
        ("SparedProtected", true, 40),
        (None, None),
    )
    .await?;

    w.run("SecurityAutomaticResponse:FinishTrials", json!({}))
        .await?;
    w.run("SecurityAutomaticResponse:FinishTrials", json!({}))
        .await?;

    let finished: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "trialFinishedAt" FROM "SecurityAutomaticResponsePolicy" WHERE "_id" = $1"#,
    )
    .bind(policy)
    .fetch_one(&w.pool)
    .await?;
    assert!(finished.is_some());
    let mail = w.mail().await?;
    assert_eq!(mail.len(), 1, "{mail:?}");
    assert_eq!(
        mail[0].1,
        "Your Password Guessing policy finished its trial run"
    );
    assert!(
        mail[0]
            .2
            .contains("In 7 days it would have blocked 2 addresses."),
        "{}",
        mail[0].2
    );
    assert!(
        mail[0].2.contains("security-events/automatic-response"),
        "{}",
        mail[0].2
    );
    Ok(())
}

/// A finished trial run that hit the hourly limit across many addresses in one hour (and again in
/// another hour) counts the hours it would have paged and the addresses it would have left alone
/// separately, and never says "None had signed-in users" when an address could not be checked.
#[tokio::test]
async fn a_finished_trial_run_counts_stopped_hours_and_addresses_and_keeps_signed_in_honest(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    let policy = w.policy("PasswordGuessing", "TrialRun").await?;
    sqlx::query(
        r#"UPDATE "SecurityAutomaticResponsePolicy"
           SET "trialStartedAt" = NOW() - INTERVAL '7 days', "trialEndsAt" = NOW() - INTERVAL '1 minute'
           WHERE "_id" = $1"#,
    )
    .bind(policy)
    .execute(&w.pool)
    .await?;

    // Hour 1 (240 minutes ago): 50 blocked and 300 stopped at the limit, plus 1 that could not be
    // checked for signed-in users.
    for i in 0..50_i64 {
        w.action(
            policy,
            &format!("198.51.100.{i}"),
            ("Blocked", true, 240),
            (None, None),
        )
        .await?;
    }
    for i in 0..300_i64 {
        w.action(
            policy,
            &format!("203.0.{}.{}", i / 256, i % 256),
            ("StoppedAtLimit", true, 235),
            (None, None),
        )
        .await?;
    }
    w.action(
        policy,
        "198.51.101.99",
        ("SparedCannotTell", true, 230),
        (None, None),
    )
    .await?;

    w.run("SecurityAutomaticResponse:FinishTrials", json!({}))
        .await?;

    let mail = w.mail().await?;
    assert_eq!(mail.len(), 1, "{mail:?}");
    let body = &mail[0].2;
    assert!(
        body.contains("In 7 days it would have blocked 50 addresses."),
        "{body}"
    );
    assert!(
        body.contains("in an hour once, and paged your security owners. It would have left 300 addresses alone past the hourly limit."),
        "{body}"
    );
    assert!(!body.contains("None had signed-in users"), "{body}");
    assert!(body.contains("None were yours."), "{body}");
    assert!(
        body.contains("It could not tell whether signed-in users had used 1 address, so it left it for a person."),
        "{body}"
    );

    // A second policy with two such hours reports 2 times and 600 addresses left alone.
    let second = w.policy("Scanners", "TrialRun").await?;
    sqlx::query(
        r#"UPDATE "SecurityAutomaticResponsePolicy"
           SET "trialStartedAt" = NOW() - INTERVAL '7 days', "trialEndsAt" = NOW() - INTERVAL '1 minute'
           WHERE "_id" = $1"#,
    )
    .bind(second)
    .execute(&w.pool)
    .await?;
    for i in 0..300_i64 {
        w.action(
            second,
            &format!("203.1.{}.{}", i / 256, i % 256),
            ("StoppedAtLimit", true, 240),
            (None, None),
        )
        .await?;
        w.action(
            second,
            &format!("203.2.{}.{}", i / 256, i % 256),
            ("StoppedAtLimit", true, 120),
            (None, None),
        )
        .await?;
    }
    w.run("SecurityAutomaticResponse:FinishTrials", json!({}))
        .await?;
    let mail = w.mail().await?;
    assert_eq!(mail.len(), 1, "{mail:?}");
    let body = &mail[0].2;
    assert!(
        body.contains("in an hour 2 times, and paged your security owners. It would have left 600 addresses alone past the hourly limit."),
        "{body}"
    );
    Ok(())
}

/// While the queue takes no email a trial run whose week is up is not written down as finished:
/// the next pass does both, once.
#[tokio::test]
async fn a_trial_run_is_finished_once_its_email_is_on_its_way() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;
    let policy = w.policy("PasswordGuessing", "TrialRun").await?;
    sqlx::query(
        r#"UPDATE "SecurityAutomaticResponsePolicy"
           SET "trialStartedAt" = NOW() - INTERVAL '7 days', "trialEndsAt" = NOW() - INTERVAL '1 minute'
           WHERE "_id" = $1"#,
    )
    .bind(policy)
    .execute(&w.pool)
    .await?;
    let is_finished = || async {
        sqlx::query_scalar::<_, bool>(
            r#"SELECT "trialFinishedAt" IS NOT NULL FROM "SecurityAutomaticResponsePolicy" WHERE "_id" = $1"#,
        )
        .bind(policy)
        .fetch_one(&w.pool)
        .await
    };

    let outage = Outage::of_writes(&w.pool, &["ou_jobs"]).await?;
    w.run("SecurityAutomaticResponse:FinishTrials", json!({}))
        .await?;
    outage.end(&w.pool).await?;
    assert!(!is_finished().await?);
    assert!(w.mail().await?.is_empty());

    for _ in 0..2 {
        w.run("SecurityAutomaticResponse:FinishTrials", json!({}))
            .await?;
    }
    assert!(is_finished().await?);
    let mail = w.mail().await?;
    assert_eq!(mail.len(), 1, "{mail:?}");
    assert_eq!(
        mail[0].1,
        "Your Password Guessing policy finished its trial run"
    );
    Ok(())
}

/// While Security Events is switched off, `finish_due_trials` pauses running trials by one sweep
/// instead of finishing them; and `record_block_step` falls back to matching by policy + value
/// when the action row has no `securityPlaybookRunId`, marking the action `Failed` on refusal.
#[tokio::test]
async fn trials_pause_while_security_events_is_off_and_recorder_marks_failed_steps_by_policy(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let w = world(&pool, &ch).await?;

    // 1. Running trial with Security Events off -> `pause_running_trials` advances `trialEndsAt`
    //    by one sweep (60s) and finishes 0 trials.
    let policy = w.policy("PasswordGuessing", "TrialRun").await?;
    let initial_end = Utc::now() - ChronoDuration::minutes(2);
    sqlx::query(
        r#"UPDATE "SecurityAutomaticResponsePolicy"
           SET "trialStartedAt" = $2 - INTERVAL '7 days', "trialEndsAt" = $2
           WHERE "_id" = $1"#,
    )
    .bind(policy)
    .bind(initial_end)
    .execute(&w.pool)
    .await?;

    let off_deps = w.deps.clone().with_env(EnvSource::from_pairs([
        ("HOST", "oneuptime.example.com"),
        ("HTTP_PROTOCOL", "https"),
        ("SERVER_PRODUCTS", "monitors"),
    ]));
    let finished = finish_due_trials(&off_deps, Utc::now())
        .await
        .map_err(|e| format!("finish_due_trials off: {e}"))?;
    assert_eq!(finished, 0);

    let (moved_end, finished_at): (Option<chrono::DateTime<Utc>>, Option<chrono::DateTime<Utc>>) =
        sqlx::query_as(
            r#"SELECT "trialEndsAt", "trialFinishedAt" FROM "SecurityAutomaticResponsePolicy"
           WHERE "_id" = $1"#,
        )
        .bind(policy)
        .fetch_one(&w.pool)
        .await?;
    assert_eq!(finished_at, None);
    let moved_end = moved_end.ok_or("trialEndsAt missing")?;
    assert!(
        (moved_end - initial_end).num_seconds() >= 59,
        "expected trialEndsAt to move by 60s: initial={initial_end}, moved={moved_end}"
    );
    assert!(w.mail().await?.is_empty());

    // 2. `record_block_step`: action with NULL run ID is found via `find_action_of_step`'s policy
    //    fallback and marked `Failed` when `block_id` is None with a failure message.
    let action_id = w
        .action(policy, ATTACKER, ("Blocked", false, 1), (None, None))
        .await?;
    let wrote = record_block_step(
        &w.deps,
        &BlockStepRecord {
            project_id: w.project,
            run_id: Uuid::new_v4(),
            policy_id: policy,
            security_case_id: w.case,
            value: ATTACKER,
            block_id: None,
            block_created_at: None,
            failure: Some("Cloudflare rejected block"),
        },
        Utc::now(),
    )
    .await;
    assert!(!wrote);

    let (outcome, detail): (String, Option<String>) = sqlx::query_as(
        r#"SELECT "outcome", "detail" FROM "SecurityAutomaticResponseAction" WHERE "_id" = $1"#,
    )
    .bind(action_id)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(outcome, "Failed");
    assert_eq!(detail.as_deref(), Some("Cloudflare rejected block"));
    Ok(())
}
