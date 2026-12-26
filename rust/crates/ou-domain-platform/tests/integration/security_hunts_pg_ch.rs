//! Scheduled hunts on the test PostgreSQL and ClickHouse (#14511): hunts saved through their
//! hooks as people save them, security events stored as ingest stores them, the server's
//! registry running `SecurityHunts:RunScheduledHunts` and `SecurityHunts:SendNotification`,
//! and the effects read back - each run's row in the hunt's history, what the hunt says of its
//! runs, the notification queued, the emails people got and the posts to the channels. Node's
//! `SecurityHuntService`, `SecurityHuntScheduler` and `SecurityHuntNotifications` are the
//! reference.
//!
//! The project: Maya and Noor are Security Admins; Pat reads security events of the services
//! labelled Payments only; Sam is on SOC (Security Members), where Tia has not accepted her
//! invitation; Cy is a member whose role reads no security events. A schedule's hour passing is
//! the hunt's window moved back an hour, or a run made an hour on.

// A security event row has more columns than `json!` expands by default.
use async_trait::async_trait;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_base_api::pg_auth::props_of_person_in_project;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient};
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, PlaybookApproval, WorkspaceChannelNameSource, WorkspaceChannelsCreated,
    WorkspaceEventType, WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessagesOfMany,
    WorkspaceMessaging, WorkspacePostedMessage, WorkspaceRecord, WorkspaceRecordChannel,
};
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor,
};
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_hunts::hunt::{messages, run_errors};
use ou_domain_platform::security_hunts::notifications::{
    EVENT_SECURITY_HUNT_FOUND, SECURITY_HUNT_NOTIFICATION_JOB,
};
use ou_domain_platform::security_hunts::scheduler::{
    due_hunts, run_due_hunts, run_hunt, RUN_SCHEDULED_HUNTS_JOB,
};
use ou_jobs::PgJobQueue;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_testkit::{TestClickHouseDatabase, TestPgDatabase};
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::testing::run_owed_notices;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "security-hunts-test-encryption-secret-0123456789";
const SEARCH: &str = "processname:powershell.exe commandline:-enc";

/// The emails sent.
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
        _timeout: Option<StdDuration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(ToMailbox(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(ToMailbox(Arc::clone(&self.0)))
    }
}

/// The messages posted to the workspaces' channels.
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

struct World {
    // Kept for as long as the test runs: dropping one drops its database.
    _postgres: TestPgDatabase,
    _clickhouse: TestClickHouseDatabase,
    pool: PgPool,
    ch: ClickHouseClient,
    service: Arc<PgService>,
    deps: ExecutorDeps,
    mailbox: Arc<Mailbox>,
    channels: Arc<Channels>,
    project: Uuid,
    other_project: Uuid,
    maya: Uuid,
    noor: Uuid,
    pat: Uuid,
    cy: Uuid,
    sam: Uuid,
    tia: Uuid,
    soc: Uuid,
    payments: Uuid,
    billing: Uuid,
}

async fn team(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    permission: &str,
    labels: &[Uuid],
) -> TestResult<Uuid> {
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
    let grant = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "scope", "isBlockPermission", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, 'All', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(grant)
    .bind(project)
    .bind(id)
    .bind(permission)
    .execute(pool)
    .await?;
    for label in labels {
        sqlx::query(
            r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ($1, $2)"#,
        )
        .bind(grant)
        .bind(label)
        .execute(pool)
        .await?;
    }
    Ok(id)
}

fn email_of(name: &str) -> String {
    format!("{}@acme.example.com", name.to_lowercase())
}

async fn person(pool: &PgPool, project: Uuid, team: Uuid, name: &str) -> TestResult<Uuid> {
    invited(pool, project, team, name, true).await
}

async fn invited(
    pool: &PgPool,
    project: Uuid,
    team: Uuid,
    name: &str,
    accepted: bool,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(name)
    .bind(email_of(name))
    .bind(format!("usr-{}", id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team)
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
    .bind(email_of(name))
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

fn hooked_service(pool: &PgPool) -> TestResult<Arc<PgService>> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
    )))
}

async fn world() -> TestResult<Option<World>> {
    let Some((postgres, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let Some((clickhouse, ch)) = fresh_clickhouse_tables(&["SecurityEventItemV1"]).await? else {
        return Ok(None);
    };
    let project = Uuid::new_v4();
    let other_project = Uuid::new_v4();
    for (id, name) in [(project, "Acme"), (other_project, "Other")] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(name)
        .bind(format!("{}-{}", name.to_lowercase(), id.simple()))
        .execute(&pool)
        .await?;
    }
    let label = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $2, 'Payments', $3, '#000000')"#,
    )
    .bind(label)
    .bind(project)
    .bind(format!("payments-{}", label.simple()))
    .execute(&pool)
    .await?;
    let (payments, billing) = (Uuid::new_v4(), Uuid::new_v4());
    for (id, name) in [(payments, "payments-api"), (billing, "billing-api")] {
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(format!("{name}-{}", id.simple()))
        .execute(&pool)
        .await?;
    }
    sqlx::query(r#"INSERT INTO "ServiceLabel" ("serviceId", "labelId") VALUES ($1, $2)"#)
        .bind(payments)
        .bind(label)
        .execute(&pool)
        .await?;
    let security = team(&pool, project, "Security", "SecurityAdmin", &[]).await?;
    let payments_team = team(&pool, project, "Payments", "SecurityViewer", &[label]).await?;
    let cases = team(&pool, project, "Cases", "ReadSecurityCase", &[]).await?;
    let maya = person(&pool, project, security, "Maya").await?;
    let noor = person(&pool, project, security, "Noor").await?;
    let pat = person(&pool, project, payments_team, "Pat").await?;
    let cy = person(&pool, project, cases, "Cy").await?;
    let soc = team(&pool, project, "SOC", "SecurityMember", &[]).await?;
    let sam = person(&pool, project, soc, "Sam").await?;
    let tia = invited(&pool, project, soc, "Tia", false).await?;
    mail_server(&pool).await?;
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let service = hooked_service(&pool)?;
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
    let channels = Arc::new(Channels::default());
    let workspace: Arc<dyn WorkspaceMessaging> = channels.clone();
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(ch.clone())
    .with_env(EnvSource::from_pairs([
        ("HOST", "oneuptime.example.com"),
        ("HTTP_PROTOCOL", "https"),
    ]))
    .with_mail_service(mail)
    .with_workspace_messaging(workspace);
    Ok(Some(World {
        _postgres: postgres,
        _clickhouse: clickhouse,
        pool,
        ch,
        service,
        deps,
        mailbox,
        channels,
        project,
        other_project,
        maya,
        noor,
        pat,
        cy,
        sam,
        tia,
        soc,
        payments,
        billing,
    }))
}

/// A security event about a process, stored as ingest stores one: it happened at `time` and
/// arrived at `arrived`, in `project`, from the source `source`.
#[allow(clippy::too_many_arguments)]
fn process_event(
    project: Uuid,
    source: Uuid,
    user: &str,
    process: &str,
    command_line: &str,
    status: &str,
    time: DateTime<Utc>,
    arrived: DateTime<Utc>,
) -> Value {
    json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_clickhouse_datetime(arrived),
        "projectId": project.to_string(),
        "primaryEntityId": source.to_string(),
        "primaryEntityType": "Service",
        "time": format_clickhouse_datetime64(time),
        "eventUid": Uuid::new_v4().to_string(),
        "categoryUid": 1,
        "categoryName": "System Activity",
        "classUid": 1007,
        "className": "Process Activity",
        "activityName": "Launch",
        "severityId": 3,
        "severityName": "Medium",
        "statusName": status,
        "message": format!("{process} {command_line}"),
        "vendorName": "Microsoft",
        "productName": "Sysmon",
        "ruleId": "", "ruleName": "",
        "mitreTactics": [], "mitreTechniques": [],
        "principalUser": user, "principalHost": "ws-07", "principalIp": "10.0.0.7", "principalProcess": "",
        "processName": process, "processPath": format!("C:\\Windows\\System32\\{process}"),
        "processCommandLine": format!("{process} {command_line}"),
        "parentProcessName": "", "parentProcessPath": "", "parentProcessCommandLine": "",
        "targetUser": "", "targetHost": "", "targetIp": "", "targetPort": 0, "targetResource": "",
        "observables": [user],
        "traceId": "", "spanId": "", "sessionId": "", "requestOutcome": "",
        "attributes": { "oneuptime.log.format": "sysmon" },
        "retentionDate": format_clickhouse_datetime(arrived + Duration::days(30)),
    })
}

impl World {
    async fn props(&self, user: Uuid) -> TestResult<InteractionProps> {
        Ok(
            props_of_person_in_project(&self.pool, &user.to_string(), &self.project.to_string())
                .await?,
        )
    }

    async fn store(&self, rows: &[Value]) -> TestResult {
        let mut body = String::new();
        for row in rows {
            body.push_str(&row.to_string());
            body.push('\n');
        }
        self.ch
            .insert_json_each_row_bytes("SecurityEventItemV1", body.as_bytes())
            .await?;
        Ok(())
    }

    /// Saves a hunt as `by` through its hooks: what the Dashboard sends.
    async fn save_hunt(&self, by: Uuid, data: Value) -> Result<Uuid, DbError> {
        let mut record: PgRow = Map::new();
        record.insert("projectId".into(), json!(self.project.to_string()));
        if let Value::Object(fields) = data {
            record.extend(fields);
        }
        let props = self
            .props(by)
            .await
            .map_err(|error| DbError::Database(error.to_string()))?;
        let created = self
            .service
            .create(
                find_table("SecurityHunt").ok_or_else(|| DbError::Database("no table".into()))?,
                record,
                &props,
                Vec::new(),
            )
            .await?;
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| DbError::Database("the hunt has no id".into()))
    }

    /// Changes a hunt as `by` through its hooks.
    async fn change_hunt(&self, by: Uuid, hunt: Uuid, data: Value) -> TestResult {
        let Value::Object(fields) = data else {
            return Err("an object".into());
        };
        self.service
            .update_one_by_id(
                find_table("SecurityHunt").ok_or("SecurityHunt")?,
                hunt,
                fields,
                None,
                &self.props(by).await?,
            )
            .await?;
        Ok(())
    }

    /// How many hunts the project keeps.
    async fn hunt_count(&self) -> TestResult<i64> {
        Ok(
            sqlx::query_scalar(r#"SELECT count(*) FROM "SecurityHunt" WHERE "projectId" = $1"#)
                .bind(self.project)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// The hunt's columns, as JSON.
    async fn hunt(&self, hunt: Uuid) -> TestResult<Value> {
        let row =
            sqlx::query(r#"SELECT to_jsonb(h) AS hunt FROM "SecurityHunt" h WHERE "_id" = $1"#)
                .bind(hunt)
                .fetch_one(&self.pool)
                .await?;
        Ok(row.try_get("hunt")?)
    }

    async fn moment(&self, hunt: Uuid, column: &str) -> TestResult<Option<DateTime<Utc>>> {
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{column}" AS at FROM "SecurityHunt" WHERE "_id" = $1"#
        )))
        .bind(hunt)
        .fetch_one(&self.pool)
        .await?;
        Ok(row.try_get("at")?)
    }

    /// The hunt's run history, oldest first: each run's window, count and error.
    async fn runs(
        &self,
        hunt: Uuid,
    ) -> TestResult<Vec<(DateTime<Utc>, DateTime<Utc>, Option<i32>, Option<String>)>> {
        Ok(sqlx::query_as(
            r#"SELECT "windowStartAt", "windowEndAt", "eventCount", "error"
               FROM "SecurityHuntRun" WHERE "securityHuntId" = $1 ORDER BY "createdAt", "windowStartAt""#,
        )
        .bind(hunt)
        .fetch_all(&self.pool)
        .await?)
    }

    /// An hour of the hunt's schedule gone by: its window and its next run, `minutes` back.
    async fn pass_time(&self, hunt: Uuid, minutes: i64) -> TestResult {
        sqlx::query(
            r#"UPDATE "SecurityHunt"
               SET "searchedUpToAt" = "searchedUpToAt" - make_interval(mins => $2),
                   "nextRunAt" = "nextRunAt" - make_interval(mins => $2)
               WHERE "_id" = $1"#,
        )
        .bind(hunt)
        .bind(i32::try_from(minutes)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Runs the scheduled hunts' job as the server's registry resolves it.
    async fn run_job(&self) -> TestResult<String> {
        self.run(RUN_SCHEDULED_HUNTS_JOB, json!({})).await
    }

    /// The server's jobs, each with what carries it out.
    fn registry(&self) -> DomainExecutorRegistry {
        let mut registry = DomainExecutorRegistry::ported_only();
        ou_workers::register_executors(&mut registry, &self.deps);
        ou_domain_platform::register_executors(&mut registry, &self.deps);
        registry
    }

    /// Runs `job` with `data`, handed over as the queue does, as the server's registry resolves
    /// it: its summary.
    async fn run(&self, job: &str, data: Value) -> TestResult<String> {
        let registry = self.registry();
        let spec = find_job_spec(job, false).ok_or("the job is in the catalog")?;
        assert!(registry.runs(spec), "{job} runs on the server");
        let entry = json!({ "jobName": job, "data": data });
        let ctx = WorkerJobContext::new(job, spec.queue, entry, JobDeadline::none());
        let ended = registry.resolve(spec).execute(spec, &ctx).await?;
        // What it tells people goes out behind it.
        ou_workers::notices_on_their_way::finish().await;
        Ok(ended.summary)
    }

    /// The notifications queued since the last look, each one's data; the queue is emptied.
    async fn queued_notifications(&self) -> TestResult<Vec<Value>> {
        let payloads: Vec<Value> =
            sqlx::query_scalar(r#"SELECT "payload" FROM "ou_jobs" ORDER BY "id""#)
                .fetch_all(&self.pool)
                .await?;
        sqlx::query(r#"DELETE FROM "ou_jobs""#)
            .execute(&self.pool)
            .await?;
        Ok(payloads
            .into_iter()
            .filter(|payload| payload["jobName"] == SECURITY_HUNT_NOTIFICATION_JOB)
            .map(|payload| payload["data"].clone())
            .collect())
    }
}

fn whole_second(at: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp(at.timestamp(), 0).unwrap_or(at)
}

#[tokio::test]
async fn a_due_hunt_counts_what_its_search_finds_among_what_arrived_in_its_window_once(
) -> TestResult {
    let Some(w) = world().await? else {
        return Ok(());
    };
    let saved_at = Utc::now();
    let hunt = w
        .save_hunt(
            w.maya,
            json!({
                "name": "Encoded PowerShell",
                "searchQuery": SEARCH,
                "filters": { "!statusName": ["Failure"] },
                "schedule": "Every Hour",
                "notifyUsers": [{ "_id": w.maya.to_string() }],
            }),
        )
        .await?;
    // Its hooks start the schedule now, as Maya: from two minutes ago, first due in an hour.
    let saved = w.hunt(hunt).await?;
    assert_eq!(
        saved["scheduledByUserId"],
        json!(w.maya.to_string()),
        "{saved}"
    );
    let searched_up_to = w
        .moment(hunt, "searchedUpToAt")
        .await?
        .ok_or("searchedUpToAt")?;
    let next_run = w.moment(hunt, "nextRunAt").await?.ok_or("nextRunAt")?;
    assert!(
        (searched_up_to - (saved_at - Duration::minutes(2)))
            .num_seconds()
            .abs()
            < 5
    );
    assert_eq!((next_run - searched_up_to).num_seconds(), 62 * 60);

    // An hour goes by.
    w.pass_time(hunt, 61).await?;
    let start = w
        .moment(hunt, "searchedUpToAt")
        .await?
        .ok_or("searchedUpToAt")?;
    let due_at = w.moment(hunt, "nextRunAt").await?.ok_or("nextRunAt")?;
    let now = Utc::now();
    let arrived = now - Duration::minutes(30);
    let (p, s) = (w.project, w.payments);
    w.store(&[
        // Found: happened half an hour before it arrived...
        process_event(
            p,
            s,
            "alice",
            "powershell.exe",
            "-enc SQBFAFgA",
            "Success",
            arrived - Duration::minutes(30),
            arrived,
        ),
        // ...and from a source whose clock runs half an hour ahead.
        process_event(
            p,
            s,
            "bob",
            "powershell.exe",
            "-EncodedCommand -enc QQBC",
            "Success",
            arrived + Duration::minutes(30),
            arrived,
        ),
        // Left out by the chip, and by the search.
        process_event(
            p,
            s,
            "carol",
            "powershell.exe",
            "-enc SQBFAFgA",
            "Failure",
            arrived,
            arrived,
        ),
        process_event(
            p, s, "dave", "cmd.exe", "/c -enc", "Success", arrived, arrived,
        ),
        // Happened more than a day before it arrived: stored, but no run counts it.
        process_event(
            p,
            s,
            "erin",
            "powershell.exe",
            "-enc SQBFAFgA",
            "Success",
            arrived - Duration::hours(25),
            arrived,
        ),
        // Another project's.
        process_event(
            w.other_project,
            s,
            "frank",
            "powershell.exe",
            "-enc SQBFAFgA",
            "Success",
            arrived,
            arrived,
        ),
        // Arrived before the window: the run before counted it.
        process_event(
            p,
            s,
            "gina",
            "powershell.exe",
            "-enc SQBFAFgA",
            "Success",
            start - Duration::minutes(5),
            start - Duration::minutes(5),
        ),
        // Arrived after the window: the next run counts it.
        process_event(
            p,
            s,
            "hugo",
            "powershell.exe",
            "-enc SQBFAFgA",
            "Success",
            now - Duration::seconds(30),
            now - Duration::seconds(30),
        ),
    ])
    .await?;

    let summary = w.run_job().await?;
    assert!(summary.contains("1 found events"), "{summary}");
    let runs = w.runs(hunt).await?;
    assert_eq!(runs.len(), 1, "{runs:?}");
    let (window_start, window_end, count, error) = runs[0].clone();
    assert_eq!(count, Some(2), "{runs:?}");
    assert_eq!(error, None);
    assert_eq!(window_start, whole_second(start));
    assert!(window_end <= whole_second(Utc::now() - Duration::minutes(2)));
    assert!(window_end >= whole_second(now - Duration::minutes(3)));
    let ran = w.hunt(hunt).await?;
    assert_eq!(ran["lastRunEventCount"], json!(2), "{ran}");
    assert_eq!(ran["lastFoundEventCount"], json!(2), "{ran}");
    assert_eq!(ran["lastRunError"], Value::Null, "{ran}");
    assert_eq!(w.moment(hunt, "searchedUpToAt").await?, Some(window_end));
    assert_eq!(w.moment(hunt, "lastFoundAt").await?, Some(window_end));
    assert_eq!(
        w.moment(hunt, "lastFoundSinceAt").await?,
        Some(window_start)
    );
    // Due a minute ago, every hour: an hour after it was due.
    assert_eq!(
        w.moment(hunt, "nextRunAt").await?,
        Some(due_at + Duration::hours(1))
    );

    // Not due again yet: nothing runs.
    w.run_job().await?;
    assert_eq!(w.runs(hunt).await?.len(), 1);

    // An hour on, the next run counts what arrived since, never the same window twice.
    let later = due_at + Duration::hours(1) + Duration::minutes(1);
    let due = due_hunts(&w.pool, w.project, later).await?;
    assert_eq!(due.len(), 1);
    let outcome = run_hunt(&w.deps, &w.ch, &due[0], later).await;
    assert_eq!(outcome.event_count, Some(1), "{outcome:?}");
    assert!(outcome.is_recorded && outcome.is_kept_in_history);
    let runs = w.runs(hunt).await?;
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert_eq!(runs[1].0, window_end);
    // A second worker that read the hunt before that run records nothing.
    let stale = run_hunt(&w.deps, &w.ch, &due[0], later).await;
    assert!(!stale.is_recorded && !stale.is_kept_in_history, "{stale:?}");
    assert_eq!(w.runs(hunt).await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_run_whose_author_left_says_why_keeps_its_window_and_runs_again_once_a_teammate_saves_it(
) -> TestResult {
    let Some(w) = world().await? else {
        return Ok(());
    };
    let hunt = w
        .save_hunt(
            w.maya,
            json!({
                "name": "Encoded PowerShell",
                "searchQuery": SEARCH,
                "schedule": "Every Day",
                "notifyUsers": [{ "_id": w.noor.to_string() }],
            }),
        )
        .await?;
    w.pass_time(hunt, 24 * 60 + 1).await?;
    let window_start = w
        .moment(hunt, "searchedUpToAt")
        .await?
        .ok_or("searchedUpToAt")?;
    let now = Utc::now();
    w.store(&[process_event(
        w.project,
        w.payments,
        "alice",
        "powershell.exe",
        "-enc SQBFAFgA",
        "Success",
        now - Duration::hours(3),
        now - Duration::hours(3),
    )])
    .await?;
    // Maya leaves the project.
    sqlx::query(r#"DELETE FROM "TeamMember" WHERE "userId" = $1"#)
        .bind(w.maya)
        .execute(&w.pool)
        .await?;

    let pass = run_due_hunts(&w.deps, now, StdDuration::from_secs(120)).await?;
    assert_eq!((pass.ran, pass.failed, pass.found), (1, 1, 0), "{pass:?}");
    let failed = w.hunt(hunt).await?;
    assert_eq!(
        failed["lastRunError"],
        json!(run_errors::SCHEDULER_CANNOT_READ),
        "{failed}"
    );
    assert_eq!(failed["lastRunEventCount"], Value::Null, "{failed}");
    // Its window stays where it was; a daily hunt that failed is tried again within the hour.
    assert_eq!(w.moment(hunt, "searchedUpToAt").await?, Some(window_start));
    let retry = w.moment(hunt, "nextRunAt").await?.ok_or("nextRunAt")?;
    assert_eq!(
        retry,
        DateTime::from_timestamp_micros((now + Duration::hours(1)).timestamp_micros())
            .ok_or("time")?
    );
    let runs = w.runs(hunt).await?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].2, None);
    assert_eq!(
        runs[0].3.as_deref(),
        Some(run_errors::SCHEDULER_CANNOT_READ)
    );

    // Noor saves its schedule as it is: its runs are hers from where they had got to.
    w.change_hunt(w.noor, hunt, json!({ "schedule": "Every Day" }))
        .await?;
    let taken = w.hunt(hunt).await?;
    assert_eq!(
        taken["scheduledByUserId"],
        json!(w.noor.to_string()),
        "{taken}"
    );
    assert_eq!(taken["lastRunError"], Value::Null, "{taken}");
    assert_eq!(w.moment(hunt, "searchedUpToAt").await?, Some(window_start));

    let later = retry + Duration::minutes(1);
    let due = due_hunts(&w.pool, w.project, later).await?;
    let outcome = run_hunt(&w.deps, &w.ch, &due[0], later).await;
    assert_eq!(
        (outcome.event_count, outcome.error),
        (Some(1), None),
        "{outcome:?}"
    );
    assert_eq!(w.runs(hunt).await?[1].0, whole_second(window_start));
    Ok(())
}

#[tokio::test]
async fn a_run_reads_only_what_its_author_may_read_as_they_may_read_it_now() -> TestResult {
    let Some(w) = world().await? else {
        return Ok(());
    };
    let hunt = w
        .save_hunt(
            w.maya,
            json!({
                "name": "Root's processes",
                "searchQuery": "user:root",
                "schedule": "Every Hour",
                "notifyUsers": [{ "_id": w.maya.to_string() }],
            }),
        )
        .await?;
    w.pass_time(hunt, 61).await?;
    let now = Utc::now();
    let arrived = now - Duration::minutes(10);
    w.store(&[
        process_event(
            w.project, w.payments, "root", "bash", "-c id", "Success", arrived, arrived,
        ),
        process_event(
            w.project, w.billing, "root", "bash", "-c id", "Success", arrived, arrived,
        ),
    ])
    .await?;
    // Read as Maya, a Security Admin: both services' events.
    let due = due_hunts(&w.pool, w.project, now).await?;
    assert_eq!(
        run_hunt(&w.deps, &w.ch, &due[0], now).await.event_count,
        Some(2)
    );

    // Run as Pat, who reads the Payments services' security events only: one.
    sqlx::query(r#"UPDATE "SecurityHunt" SET "scheduledByUserId" = $2, "nextRunAt" = $3, "searchedUpToAt" = $4 WHERE "_id" = $1"#)
        .bind(hunt)
        .bind(w.pat)
        .bind(now - Duration::minutes(1))
        .bind(now - Duration::minutes(62))
        .execute(&w.pool)
        .await?;
    let due = due_hunts(&w.pool, w.project, now).await?;
    let outcome = run_hunt(&w.deps, &w.ch, &due[0], now).await;
    assert_eq!(
        (outcome.event_count, outcome.error),
        (Some(1), None),
        "{outcome:?}"
    );

    // Run as Cy, whose role reads no security events: nothing is read, and the hunt says why.
    sqlx::query(
        r#"UPDATE "SecurityHunt" SET "scheduledByUserId" = $2, "nextRunAt" = $3 WHERE "_id" = $1"#,
    )
    .bind(hunt)
    .bind(w.cy)
    .bind(now - Duration::minutes(1))
    .execute(&w.pool)
    .await?;
    let due = due_hunts(&w.pool, w.project, now + Duration::hours(1)).await?;
    let refused = run_hunt(&w.deps, &w.ch, &due[0], now + Duration::hours(1)).await;
    assert_eq!(refused.event_count, None);
    assert_eq!(refused.error, Some(run_errors::SCHEDULER_CANNOT_READ));
    Ok(())
}

#[tokio::test]
async fn a_run_reads_its_watchlists_now_and_says_so_when_one_is_gone() -> TestResult {
    let Some(w) = world().await? else {
        return Ok(());
    };
    let list = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityWatchlist" ("_id", "version", "projectId", "name", "entityType", "source", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'vip_users', 'User', 'Values', NOW(), NOW())"#,
    )
    .bind(list)
    .bind(w.project)
    .execute(&w.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityWatchlistItem" ("_id", "version", "projectId", "securityWatchlistId", "value", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'alice', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(w.project)
    .bind(list)
    .execute(&w.pool)
    .await?;
    // A search reading a list the project does not have is refused when it is saved.
    let refused = w
        .save_hunt(
            w.maya,
            json!({ "name": "Nope", "searchQuery": "user:%nope%" }),
        )
        .await;
    assert!(
        matches!(&refused, Err(DbError::BadData(message)) if message.contains("There is no watchlist named nope")),
        "{refused:?}"
    );
    let hunt = w
        .save_hunt(
            w.maya,
            json!({
                "name": "VIPs launching PowerShell",
                "searchQuery": "user:%VIP_Users% processname:powershell.exe",
                "schedule": "Every Hour",
                "notifyTeams": [],
                "notifyUsers": [{ "_id": w.maya.to_string() }],
            }),
        )
        .await?;
    w.pass_time(hunt, 61).await?;
    let now = Utc::now();
    let arrived = now - Duration::minutes(10);
    w.store(&[
        process_event(
            w.project,
            w.payments,
            "alice",
            "powershell.exe",
            "-nop",
            "Success",
            arrived,
            arrived,
        ),
        process_event(
            w.project,
            w.payments,
            "bob",
            "powershell.exe",
            "-nop",
            "Success",
            arrived,
            arrived,
        ),
    ])
    .await?;
    let due = due_hunts(&w.pool, w.project, now).await?;
    let outcome = run_hunt(&w.deps, &w.ch, &due[0], now).await;
    assert_eq!(
        (outcome.event_count, outcome.error),
        (Some(1), None),
        "{outcome:?}"
    );

    // The list is deleted: the next run says so, and keeps its window.
    sqlx::query(r#"UPDATE "SecurityWatchlist" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(list)
        .execute(&w.pool)
        .await?;
    let later = now + Duration::hours(1);
    let searched_up_to = w.moment(hunt, "searchedUpToAt").await?;
    let due = due_hunts(&w.pool, w.project, later).await?;
    let missing = run_hunt(&w.deps, &w.ch, &due[0], later).await;
    assert_eq!(
        missing.error,
        Some(run_errors::WATCHLIST_MISSING),
        "{missing:?}"
    );
    assert_eq!(w.moment(hunt, "searchedUpToAt").await?, searched_up_to);
    Ok(())
}

#[tokio::test]
async fn a_hunt_is_saved_as_node_checks_it_and_its_schedule_is_oneuptime_s_to_keep() -> TestResult {
    let Some(w) = world().await? else {
        return Ok(());
    };
    let refusal = |result: Result<Uuid, DbError>| match result {
        Err(DbError::BadData(message)) => message,
        other => format!("not refused: {other:?}"),
    };
    assert_eq!(
        refusal(
            w.save_hunt(w.maya, json!({ "name": " ", "searchQuery": "x" }))
                .await
        ),
        messages::ENTER_NAME
    );
    assert_eq!(
        refusal(
            w.save_hunt(w.maya, json!({ "name": "All", "searchQuery": "  " }))
                .await
        ),
        messages::ENTER_SEARCH
    );
    assert_eq!(
        refusal(
            w.save_hunt(
                w.maya,
                json!({ "name": "A", "searchQuery": "x", "schedule": "Daily" })
            )
            .await
        ),
        messages::UNKNOWN_SCHEDULE
    );
    assert_eq!(
        refusal(
            w.save_hunt(
                w.maya,
                json!({ "name": "A", "searchQuery": "x", "timeRange": "Last 24 Hours" })
            )
            .await
        ),
        messages::UNKNOWN_TIME_RANGE
    );
    assert_eq!(
        refusal(
            w.save_hunt(
                w.maya,
                json!({ "name": "A", "searchQuery": "x", "schedule": "Every Hour" })
            )
            .await
        ),
        messages::CHOOSE_RECIPIENTS
    );
    assert_eq!(
        refusal(
            w.save_hunt(
                w.maya,
                json!({ "name": "A", "filters": { "projectId": ["x"] } })
            )
            .await
        ),
        messages::UNKNOWN_FILTER
    );
    assert_eq!(
        refusal(
            w.save_hunt(
                w.maya,
                json!({ "name": "A", "searchQuery": "x", "libraryHuntId": "nope" })
            )
            .await
        ),
        messages::UNKNOWN_LIBRARY_HUNT
    );

    // A refused save writes nothing.
    assert_eq!(w.hunt_count().await?, 0);

    // Whose access its runs read with is OneUptime's to write: a create that names somebody is
    // saved without it, and runs as the person who saved it.
    let chosen = w
        .save_hunt(
            w.noor,
            json!({
                "name": "As Maya",
                "searchQuery": "x",
                "schedule": "Every Hour",
                "notifyUsers": [{ "_id": w.noor.to_string() }],
                "scheduledByUserId": w.maya.to_string(),
            }),
        )
        .await?;
    let saved_as = w.hunt(chosen).await?;
    assert_eq!(
        saved_as["scheduledByUserId"],
        json!(w.noor.to_string()),
        "{saved_as}"
    );
    sqlx::query(r#"DELETE FROM "SecurityHunt" WHERE "_id" = $1"#)
        .bind(chosen)
        .execute(&w.pool)
        .await?;

    // Opened by hand only, over the past week, by default; added from the library, its starter kept.
    let hunt = w
        .save_hunt(
            w.maya,
            json!({ "name": " Encoded PowerShell ", "searchQuery": SEARCH, "libraryHuntId": "encoded-powershell" }),
        )
        .await?;
    let saved = w.hunt(hunt).await?;
    assert_eq!(saved["name"], json!("Encoded PowerShell"), "{saved}");
    assert_eq!(saved["schedule"], json!("Not Scheduled"), "{saved}");
    assert_eq!(saved["timeRange"], json!("Past 1 Week"), "{saved}");
    assert_eq!(
        saved["libraryHuntId"],
        json!("encoded-powershell"),
        "{saved}"
    );
    for column in ["scheduledByUserId", "nextRunAt", "searchedUpToAt"] {
        assert_eq!(saved[column], Value::Null, "{column}: {saved}");
    }

    // Given a schedule, it runs as the person who gave it, from now on.
    w.change_hunt(
        w.noor,
        hunt,
        json!({ "schedule": "Every 6 Hours", "notifyUsers": [{ "_id": w.noor.to_string() }] }),
    )
    .await?;
    let scheduled = w.hunt(hunt).await?;
    assert_eq!(
        scheduled["scheduledByUserId"],
        json!(w.noor.to_string()),
        "{scheduled}"
    );
    let next = w.moment(hunt, "nextRunAt").await?.ok_or("nextRunAt")?;
    let from = w
        .moment(hunt, "searchedUpToAt")
        .await?
        .ok_or("searchedUpToAt")?;
    assert_eq!((next - from).num_seconds(), 6 * 3600 + 120);

    // Nor may a change name whom it runs as, or its window; one its rules refuse writes nothing.
    for sent in [
        json!({ "scheduledByUserId": w.maya.to_string() }),
        json!({ "searchedUpToAt": "2020-01-01T00:00:00.000Z" }),
        json!({ "nextRunAt": "2020-01-01T00:00:00.000Z" }),
        json!({ "searchQuery": " ", "filters": {} }),
    ] {
        let refused = w.change_hunt(w.noor, hunt, sent.clone()).await;
        assert!(refused.is_err(), "{sent}: {refused:?}");
    }
    let unchanged = w.hunt(hunt).await?;
    assert_eq!(
        unchanged["scheduledByUserId"],
        json!(w.noor.to_string()),
        "{unchanged}"
    );
    assert_eq!(unchanged["searchQuery"], json!(SEARCH), "{unchanged}");
    assert_eq!(w.moment(hunt, "nextRunAt").await?, Some(next));
    assert_eq!(w.moment(hunt, "searchedUpToAt").await?, Some(from));

    // What its runs found stays when it is taken off its schedule; it runs no more, as nobody.
    sqlx::query(r#"UPDATE "SecurityHunt" SET "lastFoundEventCount" = 4 WHERE "_id" = $1"#)
        .bind(hunt)
        .execute(&w.pool)
        .await?;
    w.change_hunt(w.maya, hunt, json!({ "schedule": "Not Scheduled" }))
        .await?;
    let stopped = w.hunt(hunt).await?;
    for column in ["scheduledByUserId", "nextRunAt", "searchedUpToAt"] {
        assert_eq!(stopped[column], Value::Null, "{column}: {stopped}");
    }
    assert_eq!(stopped["lastFoundEventCount"], json!(4), "{stopped}");

    // A project keeps at most 200 hunts.
    sqlx::query(
        r#"INSERT INTO "SecurityHunt" ("_id", "version", "projectId", "name", "searchQuery", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), 1, $1, 'Hunt ' || n, 'x', NOW(), NOW() FROM generate_series(1, 199) AS n"#,
    )
    .bind(w.project)
    .execute(&w.pool)
    .await?;
    assert_eq!(
        refusal(
            w.save_hunt(w.maya, json!({ "name": "One more", "searchQuery": "x" }))
                .await
        ),
        messages::TOO_MANY_HUNTS
    );
    Ok(())
}

fn recipients(mail: &[EmailMessage]) -> Vec<String> {
    let mut to: Vec<String> = mail.iter().map(|message| message.to.clone()).collect();
    to.sort();
    to
}

fn to(names: &[&str]) -> Vec<String> {
    let mut to: Vec<String> = names.iter().map(|name| email_of(name)).collect();
    to.sort();
    to
}

#[tokio::test]
async fn a_run_that_finds_events_tells_the_hunt_s_people_and_teams_who_may_read_it_and_nobody_else(
) -> TestResult {
    let Some(w) = world().await? else {
        return Ok(());
    };
    let hunt = w
        .save_hunt(
            w.maya,
            json!({
                "name": "Encoded PowerShell",
                "searchQuery": SEARCH,
                "filters": { "!statusName": ["Failure"] },
                "schedule": "Every Hour",
                "notifyUsers": [
                    { "_id": w.noor.to_string() },
                    { "_id": w.pat.to_string() },
                    { "_id": w.cy.to_string() },
                ],
                "notifyTeams": [{ "_id": w.soc.to_string() }],
            }),
        )
        .await?;
    w.pass_time(hunt, 61).await?;
    let now = Utc::now();
    let arrived = now - Duration::minutes(20);
    let (p, s) = (w.project, w.payments);
    w.store(&[
        process_event(
            p,
            s,
            "alice",
            "powershell.exe",
            "-enc SQBFAFgA",
            "Success",
            arrived,
            arrived,
        ),
        process_event(
            p,
            s,
            "bob",
            "powershell.exe",
            "-enc QQBC",
            "Success",
            arrived,
            arrived,
        ),
    ])
    .await?;

    w.run_job().await?;
    // The run queued one notification: its hunt, its count and its window.
    let queued = w.queued_notifications().await?;
    assert_eq!(queued.len(), 1, "{queued:?}");
    let runs = w.runs(hunt).await?;
    let (start, end, _, _) = runs[0].clone();
    assert_eq!(queued[0]["securityHuntId"], json!(hunt.to_string()));
    assert_eq!(queued[0]["projectId"], json!(w.project.to_string()));
    assert_eq!(queued[0]["eventCount"], json!(2));
    let at = |key: &str| {
        queued[0][key]
            .as_str()
            .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
            .map(|at| at.with_timezone(&Utc))
    };
    assert_eq!((at("startTime"), at("endTime")), (Some(start), Some(end)));

    let summary = w
        .run(SECURITY_HUNT_NOTIFICATION_JOB, queued[0].clone())
        .await?;
    // Three people, and the channels.
    assert!(summary.contains("4 told"), "{summary}");
    // Noor and Pat, named, and Sam, on SOC: each can read hunts and security events. Not Cy,
    // whose role reads no security events; not Tia, who has not joined; not Maya, not named.
    let mail = w.mailbox.take();
    assert_eq!(recipients(&mail), to(&["Noor", "Pat", "Sam"]), "{mail:?}");
    // The link opens the hunt's page on exactly the events the run counted: its arrivals, as
    // `encodeURIComponent` writes them.
    let encoded = |at: DateTime<Utc>| {
        whole_second(at)
            .to_rfc3339_opts(SecondsFormat::Millis, true)
            .replace(':', "%3A")
    };
    let page = format!(
        "https://oneuptime.example.com/dashboard/{}/security-events/hunts/{hunt}?range=Custom&start=",
        w.project
    );
    let arrivals = format!(
        "&arrivedAfter={}&arrivedUntil={}\"",
        encoded(start),
        encoded(end)
    );
    for message in &mail {
        // The email's HTML escapes `=` and `&` where the link sits, as Node's templates do.
        let html = message.html.replace("&#x3D;", "=").replace("&amp;", "&");
        assert_eq!(
            message.subject,
            "Hunt found 2 security events: Encoded PowerShell"
        );
        assert!(
            html.contains("The scheduled hunt Encoded PowerShell found 2 security events."),
            "{html}"
        );
        assert!(html.contains(&page) && html.contains(&arrivals), "{html}");
        assert!(
            !html.contains("alice") && !html.contains("SQBFAFgA"),
            "no event's own words travel"
        );
    }
    // Each person told has the event's setting now.
    let set: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "UserNotificationSetting" WHERE "projectId" = $1 AND "eventType" = $2"#,
    )
    .bind(w.project)
    .bind(EVENT_SECURITY_HUNT_FOUND)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(set, 3);
    // The Security Hunt rules' channels get it too, once, with no channel of its own.
    let posts = w.channels.take();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(posts[0].record.event_type, WorkspaceEventType::SecurityHunt);
    assert_eq!(posts[0].record.id, hunt.to_string());
    assert!(
        posts[0].markdown.contains("Hunt found 2 security events"),
        "{}",
        posts[0].markdown
    );
    assert_eq!(
        posts[0].notification_text.as_deref(),
        Some("Hunt found 2 security events: Encoded PowerShell")
    );
    let _ = (w.tia, w.sam);
    Ok(())
}

#[tokio::test]
async fn only_a_recorded_run_that_found_events_tells_anybody_and_only_while_its_hunt_runs(
) -> TestResult {
    let Some(w) = world().await? else {
        return Ok(());
    };
    let hunt = w
        .save_hunt(
            w.maya,
            json!({
                "name": "Encoded PowerShell",
                "searchQuery": SEARCH,
                "schedule": "Every Hour",
                "notifyUsers": [{ "_id": w.noor.to_string() }],
            }),
        )
        .await?;
    w.pass_time(hunt, 61).await?;
    // Nothing found: nobody is told.
    let now = Utc::now();
    let due = due_hunts(&w.pool, w.project, now).await?;
    let nothing = run_hunt(&w.deps, &w.ch, &due[0], now).await;
    assert_eq!(nothing.event_count, Some(0));
    assert!(!nothing.is_notification_queued);
    // Found, but recorded by another worker first: nobody is told twice.
    let arrived = now - Duration::minutes(1) + Duration::seconds(30);
    let later = due[0].next_run_at.ok_or("due")? + Duration::hours(1) + Duration::minutes(1);
    w.store(&[process_event(
        w.project,
        w.payments,
        "alice",
        "powershell.exe",
        "-enc SQBFAFgA",
        "Success",
        arrived,
        arrived,
    )])
    .await?;
    let fresh = due_hunts(&w.pool, w.project, later).await?;
    let found = run_hunt(&w.deps, &w.ch, &fresh[0], later).await;
    assert_eq!(
        (found.event_count, found.is_notification_queued),
        (Some(1), true),
        "{found:?}"
    );
    let stale = run_hunt(&w.deps, &w.ch, &fresh[0], later).await;
    assert!(
        !stale.is_recorded && !stale.is_notification_queued,
        "{stale:?}"
    );
    let queued = w.queued_notifications().await?;
    assert_eq!(queued.len(), 1, "{queued:?}");

    // Taken off its schedule since it ran: nobody is waiting to hear, and nothing is posted.
    w.change_hunt(w.maya, hunt, json!({ "schedule": "Not Scheduled" }))
        .await?;
    w.run(SECURITY_HUNT_NOTIFICATION_JOB, queued[0].clone())
        .await?;
    assert!(w.mailbox.take().is_empty());
    assert!(w.channels.take().is_empty());
    // A notification without its count tells nobody anything, and fails.
    let mut no_count = queued[0].clone();
    no_count["eventCount"] = json!(0);
    let refused = w.run(SECURITY_HUNT_NOTIFICATION_JOB, no_count).await;
    assert!(refused.is_err(), "{refused:?}");
    Ok(())
}

#[tokio::test]
async fn somebody_of_whom_it_is_not_known_whether_they_may_read_hunts_is_asked_about_again(
) -> TestResult {
    let Some(w) = world().await? else {
        return Ok(());
    };
    let hunt = w
        .save_hunt(
            w.maya,
            json!({
                "name": "Encoded PowerShell",
                "searchQuery": SEARCH,
                "schedule": "Every Hour",
                "notifyUsers": [{ "_id": w.noor.to_string() }, { "_id": w.cy.to_string() }],
            }),
        )
        .await?;
    w.pass_time(hunt, 61).await?;
    let arrived = Utc::now() - Duration::minutes(20);
    w.store(&[process_event(
        w.project,
        w.payments,
        "alice",
        "powershell.exe",
        "-enc SQBFAFgA",
        "Success",
        arrived,
        arrived,
    )])
    .await?;
    w.run_job().await?;

    // What anybody may read cannot be read for a while: only the channels hear of it.
    let jobs = w.registry();
    let rename = async |from: &str, to: &str| {
        let sql = format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&w.pool).await
    };
    rename("TeamPermission", "TeamPermissionAway").await?;
    let failures = run_owed_notices(&jobs, &w.pool).await?;
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert!(w.mailbox.take().is_empty());
    assert_eq!(w.channels.take().len(), 1);

    // Then Noor hears of it, once, and Cy may not; the channels had it.
    rename("TeamPermissionAway", "TeamPermission").await?;
    let failures = run_owed_notices(&jobs, &w.pool).await?;
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(recipients(&w.mailbox.take()), to(&["Noor"]));
    assert!(w.channels.take().is_empty());
    Ok(())
}
