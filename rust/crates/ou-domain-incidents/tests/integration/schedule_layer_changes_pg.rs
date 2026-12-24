//! A change of an on-call schedule's layers, told as the server tells it:
//!
//! - one made through the API waits until it is quiet, then `OnCallDutySchedule:TellLayerChanges`
//!   tells it once: who is on call is worked out and told, the schedule's shift version moves
//!   on, whoever now holds a shift inside one of their reminder leads that nobody reminded
//!   them of gets a catch-up, and whoever was reminded of a shift that is no longer theirs is
//!   told who covers it;
//! - one saved on the Dashboard's Layers page is told at once, and the jobs then find nothing
//!   left to tell (#14815);
//! - a holiday calendar deleted from under a layer puts the layer back on call, told by the next
//!   run (#16828).

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{DateTime, Duration as ChronoDuration, DurationRound, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::build_router;
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::policy_runs::chat_people::PolicyChannels;
use ou_domain_incidents::policy_runs::schedule_handoff::{
    EVENT_NEXT_ON_CALL_ROSTER, EVENT_NO_LONGER_ON_CALL_ROSTER, EVENT_ON_CALL_ROSTER,
};
use ou_domain_incidents::policy_runs::schedule_roster::ScheduleChangeTeller;
use ou_domain_incidents::policy_runs::shift_reminders::{
    run_shift_reminder_sweep, ShiftReminderDeps, EVENT_BEFORE_SHIFT_STARTS, EVENT_SHIFT_REASSIGNED,
};
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, ManualClock, OnCallStore, ReferenceAiDraftProvider,
    ReferenceTranscriptProvider, UndeliveredNotificationDispatcher,
};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_runtime::app_metrics::notification::ON_CALL_SHIFT_REMINDERS;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::not_ported::NOT_PORTED_JOBS;
use ou_workers::user_notifications::{ChannelDispatcher, UserNotificationService};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SECRET: &str = "layer-changes-test-secret";

/// The emails sent, as the mail server would have received them.
#[derive(Debug, Default)]
struct Mailbox {
    sent: Mutex<Vec<EmailMessage>>,
}

impl Mailbox {
    /// What was sent since the last look, as (to, subject), sorted. How many minutes a late
    /// reminder says are left depends on the moment the job ran: it reads "N minutes".
    fn take(&self) -> Vec<(String, String)> {
        let mut sent: Vec<(String, String)> = std::mem::take(&mut *self.sent.lock())
            .into_iter()
            .map(|email| {
                let subject = match email.subject.strip_prefix("Heads up: on-call in ") {
                    Some(rest) if rest.contains(" minutes: ") => format!(
                        "Heads up: on-call in N minutes: {}",
                        rest.split(" minutes: ").nth(1).unwrap_or_default()
                    ),
                    _ => email.subject,
                };
                (email.to, subject)
            })
            .collect();
        sent.sort();
        sent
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

fn deps(pool: &PgPool, mailbox: &Arc<Mailbox>) -> ExecutorDeps {
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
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

async fn exec(pool: &PgPool, sql: &'static str, ids: &[Uuid]) -> TestResult {
    let mut query = sqlx::query(sql);
    for id in ids {
        query = query.bind(*id);
    }
    query.execute(pool).await?;
    Ok(())
}

/// A member of the project, told of every on-call event by email, reminded `leads` minutes
/// before a shift.
async fn person(
    pool: &PgPool,
    project: Uuid,
    team: Uuid,
    (name, email): (&str, &str),
    leads: &[i32],
) -> TestResult<Uuid> {
    let user = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "isEmailVerified", "timezone",
                              "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, 'Europe/Berlin', NOW(), NOW(), 1)"#,
    )
    .bind(user)
    .bind(email)
    .bind(name)
    .bind(format!("{}-{}", name.to_lowercase(), user.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation",
                                    "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team)
    .bind(user)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "projectId", "userId", "email", "isVerified",
                                   "verificationCode", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, '000000', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(user)
    .bind(email)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationEmailRollupSetting" ("_id", "projectId", "userId", "isEnabled",
                                                            "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(user)
    .execute(pool)
    .await?;
    for event_type in [
        EVENT_ON_CALL_ROSTER,
        EVENT_NEXT_ON_CALL_ROSTER,
        EVENT_NO_LONGER_ON_CALL_ROSTER,
        EVENT_BEFORE_SHIFT_STARTS,
        EVENT_SHIFT_REASSIGNED,
    ] {
        sqlx::query(
            r#"INSERT INTO "UserNotificationSetting" ("_id", "projectId", "userId", "eventType",
                                                     "alertByEmail", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(user)
        .bind(event_type)
        .execute(pool)
        .await?;
    }
    for lead in leads {
        sqlx::query(
            r#"INSERT INTO "UserOnCallShiftReminder" ("_id", "projectId", "userId", "minutesBeforeShift",
                                                     "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(user)
        .bind(*lead)
        .execute(pool)
        .await?;
    }
    Ok(user)
}

/// What [`seed`] made.
struct Seeded {
    project: Uuid,
    owner: Uuid,
    schedule: Uuid,
    layer: Uuid,
    ana: Uuid,
    bob: Uuid,
    cy: Uuid,
    /// When Bob's turn starts.
    turn: DateTime<Utc>,
}

/// A project that sends email, with Ana, Bob and Cy - each reminded an hour before a shift -
/// and schedule Primary: a daily rotation of Ana, then Bob, whose turn starts in half an
/// hour; policy Payments pages it. Its roster is stored, as the hand-off job stores it.
async fn seed(pool: &PgPool, deps: &ExecutorDeps) -> TestResult<Seeded> {
    exec(pool, r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version") VALUES ($1, NOW(), NOW(), 1) ON CONFLICT ("_id") DO NOTHING"#, &[Uuid::nil()]).await?;
    exec(pool, r#"UPDATE "GlobalConfig" SET "emailServerType" = 'Custom SMTP', "smtpHost" = 'smtp.test.local', "smtpPort" = 587, "smtpFromEmail" = 'alerts@oneuptime.com', "smtpFromName" = 'OneUptime' WHERE "_id" = $1"#, &[Uuid::nil()]).await?;
    let (project, team, schedule, layer) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    exec(pool, r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version") VALUES ($1, 'Acme', 'acme-' || $1::text, NOW(), NOW(), 1)"#, &[project]).await?;
    exec(pool, r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'Responders', 'responders-' || $1::text, NOW(), NOW(), 1)"#, &[team, project]).await?;
    let owner = person(pool, project, team, ("Owen", "owen@acme.test"), &[]).await?;
    let ana = person(pool, project, team, ("Ana", "ana@acme.test"), &[60]).await?;
    let bob = person(pool, project, team, ("Bob", "bob@acme.test"), &[60]).await?;
    let cy = person(pool, project, team, ("Cy", "cy@acme.test"), &[60]).await?;

    let turn = Utc::now().duration_trunc(ChronoDuration::minutes(1))? + ChronoDuration::minutes(30);
    exec(pool, r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "timezone", "version", "createdByActorType", "createdAt", "updatedAt") VALUES ($1, $2, 'Primary', 'primary-' || $1::text, 'UTC', 1, 'User', NOW(), NOW())"#, &[schedule, project]).await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", "projectId", "onCallDutyPolicyScheduleId",
               "name", "order", "startsAt", "handOffTime", "rotation", "version",
               "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'Layer 1', 1, $4, $4, $5, 1, 'User', NOW(), NOW())"#,
    )
    .bind(layer)
    .bind(project)
    .bind(schedule)
    .bind(turn - ChronoDuration::days(1))
    .bind(json!({"_type": "Recurring", "value": {"intervalType": "Day", "intervalCount": {"_type": "PositiveNumber", "value": 1}}}))
    .execute(pool)
    .await?;
    for (order, user) in [(1, ana), (2, bob)] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyScheduleLayerUser" ("_id", "projectId", "onCallDutyPolicyScheduleId",
                   "onCallDutyPolicyScheduleLayerId", "userId", "order", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, 1, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(schedule)
        .bind(layer)
        .bind(user)
        .bind(order)
        .execute(pool)
        .await?;
    }
    let (policy, rule) = (Uuid::new_v4(), Uuid::new_v4());
    exec(pool, r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt") VALUES ($1, $2, 'Payments', 'payments-' || $1::text, 1, NOW(), NOW())"#, &[policy, project]).await?;
    exec(pool, r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes", "version", "createdAt", "updatedAt") VALUES ($1, $2, $3, 'First line', 1, 10, 1, NOW(), NOW())"#, &[rule, project, policy]).await?;
    exec(pool, r#"INSERT INTO "OnCallDutyPolicyEscalationRuleSchedule" ("_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyScheduleId", "pageNextInRotation", "version", "createdAt", "updatedAt") VALUES ($1, $2, $3, $4, $5, FALSE, 1, NOW(), NOW())"#, &[Uuid::new_v4(), project, policy, rule, schedule]).await?;

    // The roster as the hand-off job stores it (Ana on call, Bob next), and Bob reminded of
    // his turn half an hour ago, an hour before it.
    let run = |job: &'static str| run_job(deps, job);
    run("OnCallDutySchedule:RefreshHandoffTime").await?;
    let store = PgOnCallStore::new(pool.clone(), String::new(), None);
    let notifications = UserNotificationService::from_executor_deps(deps);
    let public_base_url = deps.public_base_url();
    let cache = LocalCacheBackend::new(1_000);
    let reminders = ShiftReminderDeps {
        pool,
        oncall_store: &store,
        notifications: &notifications,
        public_base_url: &public_base_url,
        cache: Some(&cache),
    };
    let stats =
        run_shift_reminder_sweep(&reminders, turn - ChronoDuration::minutes(60), &|| false).await?;
    assert_eq!(stats.sent, 1, "{stats:?}");
    Ok(Seeded {
        project,
        owner,
        schedule,
        layer,
        ana,
        bob,
        cy,
        turn,
    })
}

/// Runs `job` as the server's registry resolves it.
async fn run_job(deps: &ExecutorDeps, job: &'static str) -> TestResult<u64> {
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_workers::register_executors(&mut registry, deps);
    ou_domain_incidents::register_executors(&mut registry, deps);
    let spec = find_job_spec(job, false).ok_or("the job is in the catalog")?;
    assert!(registry.runs(spec), "{job} runs on the server");
    let ctx = WorkerJobContext::new(job, spec.queue, json!({}), JobDeadline::none());
    Ok(registry
        .resolve(spec)
        .execute(spec, &ctx)
        .await?
        .records_processed)
}

async fn shift_version(pool: &PgPool, schedule: Uuid) -> TestResult<i64> {
    Ok(sqlx::query_scalar(
        r#"SELECT COALESCE("shiftConfigVersion", 0)::bigint FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
    )
    .bind(schedule)
    .fetch_one(pool)
    .await?)
}

async fn waiting(pool: &PgPool, schedule: Uuid) -> TestResult<bool> {
    Ok(sqlx::query_scalar(
        r#"SELECT "rosterRefreshDueAt" IS NOT NULL FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
    )
    .bind(schedule)
    .fetch_one(pool)
    .await?)
}

#[tokio::test]
async fn a_layer_change_made_through_the_api_tells_catch_ups_and_reassigned_shifts_once_quiet(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(&pool, &mailbox);
    let seeded = seed(&pool, &deps).await?;
    mailbox.take();
    let job = "OnCallDutySchedule:TellLayerChanges";
    assert!(
        NOT_PORTED_JOBS.iter().all(|entry| entry.job != job),
        "{job} is no longer in the register"
    );

    // Through the API, Cy takes Bob's place in the rotation: the change waits until quiet.
    let store = PgOnCallStore::new(pool.clone(), String::new(), None);
    let mut schedule = store
        .get_schedule(&seeded.schedule.to_string())
        .await?
        .ok_or("the schedule")?;
    for layer in &mut schedule.layers {
        for user in &mut layer.layer_users {
            if user.user_id.eq_ignore_ascii_case(&seeded.bob.to_string()) {
                user.user_id = seeded.cy.to_string();
            }
        }
    }
    store.upsert_schedule(schedule).await?;
    assert!(waiting(&pool, seeded.schedule).await?);
    let version = shift_version(&pool, seeded.schedule).await?;
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicySchedule" SET "rosterRefreshDueAt" = NOW() - INTERVAL '1 second' WHERE "_id" = $1"#,
    )
    .bind(seeded.schedule)
    .execute(&pool)
    .await?;

    // Quiet: Cy hears she is next, and - never reminded of the turn that starts in half an
    // hour - gets a late reminder; Bob hears his turn is Cy's now.
    assert_eq!(run_job(&deps, job).await?, 1);
    assert_eq!(
        mailbox.take(),
        vec![
            (
                "bob@acme.test".to_string(),
                "Your on-call shift on Primary is now covered by Cy".to_string()
            ),
            (
                "cy@acme.test".to_string(),
                "Heads up: on-call in N minutes: Primary".to_string()
            ),
            (
                "cy@acme.test".to_string(),
                "You are next on-call for Payments".to_string()
            ),
        ]
    );
    assert!(!waiting(&pool, seeded.schedule).await?);
    assert!(shift_version(&pool, seeded.schedule).await? > version);
    let ledger: Vec<(Uuid, i32, String, DateTime<Utc>)> = sqlx::query_as(
        r#"SELECT "userId", "minutesBeforeShift", "kind", "shiftStartsAt"
           FROM "UserOnCallShiftReminderLog" WHERE "sentAt" IS NOT NULL ORDER BY "kind""#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        ledger,
        vec![
            (seeded.cy, 60, "catch-up".to_string(), seeded.turn),
            (seeded.bob, 0, "reassigned".to_string(), seeded.turn),
            (seeded.bob, 60, "reminder".to_string(), seeded.turn),
        ]
    );
    // Each counted by how it went (`OnCallShiftReminderRunner.recordMetric`). The counts are this
    // process's, and nextest runs each test in a process of its own.
    let told = |outcome: &str| {
        ON_CALL_SHIFT_REMINDERS.sum_of(&[("oneuptime.oncall_shift_reminder.outcome", outcome)])
    };
    assert_eq!((told("catch_up_sent"), told("reassigned_sent")), (1.0, 1.0));

    // Told once: the next runs tell nobody.
    assert_eq!(run_job(&deps, job).await?, 0);
    assert_eq!(
        run_job(&deps, "OnCallDutySchedule:RefreshHandoffTime").await?,
        0
    );
    assert!(mailbox.take().is_empty());
    assert_eq!((told("catch_up_sent"), told("reassigned_sent")), (1.0, 1.0));
    Ok(())
}

/// Who is on call on the schedule, as it is kept.
async fn on_call(pool: &PgPool, schedule: Uuid) -> TestResult<Option<Uuid>> {
    Ok(sqlx::query_scalar(
        r#"SELECT "currentUserIdOnRoster" FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
    )
    .bind(schedule)
    .fetch_one(pool)
    .await?)
}

/// #16828: a layer is off on its calendar's holidays. A calendar deleted on one of them left the
/// schedule with nobody on call, for everything that reads its roster, until its next hand-over.
#[tokio::test]
async fn deleting_a_holiday_calendar_puts_its_layers_back_on_call() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(&pool, &mailbox);
    let seeded = seed(&pool, &deps).await?;
    mailbox.take();
    let job = "OnCallDutySchedule:TellLayerChanges";
    assert_eq!(on_call(&pool, seeded.schedule).await?, Some(seeded.ana));

    // The layer is off on a calendar with a holiday today, and the schedule knows it.
    let calendar = Uuid::new_v4();
    exec(&pool, r#"INSERT INTO "HolidayCalendar" ("_id", "projectId", "name", "version", "createdAt", "updatedAt") VALUES ($1, $2, 'Company days', 1, NOW(), NOW())"#, &[calendar, seeded.project]).await?;
    exec(&pool, r#"INSERT INTO "Holiday" ("_id", "projectId", "holidayCalendarId", "name", "startsOn", "endsOn", "version", "createdAt", "updatedAt") VALUES (gen_random_uuid(), $1, $2, 'Break', CURRENT_DATE - 2, CURRENT_DATE + 2, 1, NOW(), NOW())"#, &[seeded.project, calendar]).await?;
    exec(
        &pool,
        r#"UPDATE "OnCallDutyPolicyScheduleLayer" SET "holidayCalendarId" = $2 WHERE "_id" = $1"#,
        &[seeded.layer, calendar],
    )
    .await?;
    exec(&pool, r#"UPDATE "OnCallDutyPolicySchedule" SET "rosterRefreshDueAt" = NOW() - INTERVAL '1 second' WHERE "_id" = $1"#, &[seeded.schedule]).await?;
    assert_eq!(run_job(&deps, job).await?, 1);
    assert_eq!(on_call(&pool, seeded.schedule).await?, None);
    mailbox.take();
    let version = shift_version(&pool, seeded.schedule).await?;

    // The project's owner deletes the calendar, as the product deletes a record.
    let mut hooks = PgHookRegistry::new();
    let hook_deps = IncidentsHookDeps::new(false).with_postgres(pool.clone());
    register_model_hooks(&mut hooks, &hook_deps)?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let mut owner = InteractionProps::public();
    owner.user_id = Some(seeded.owner.to_string());
    owner.tenant_id = Some(seeded.project.to_string());
    owner.current_plan = Some(PlanType::Enterprise);
    owner.user_tenant_access_permission.insert(
        seeded.project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    let calendars = find_table("HolidayCalendar").ok_or("the HolidayCalendar table")?;
    let query = Map::from_iter([("_id".to_string(), json!(calendar))]);
    assert_eq!(
        service
            .delete_by(calendars, DeleteBy::new(query, owner))
            .await?,
        1
    );

    // The next run finds the schedule waiting: Ana is on call again, and hears so.
    assert!(waiting(&pool, seeded.schedule).await?);
    assert!(shift_version(&pool, seeded.schedule).await? > version);
    assert_eq!(run_job(&deps, job).await?, 1);
    assert_eq!(on_call(&pool, seeded.schedule).await?, Some(seeded.ana));
    let told = mailbox.take();
    let on_call_now = (
        "ana@acme.test".to_string(),
        "You are now on-call for Payments".to_string(),
    );
    assert!(told.contains(&on_call_now), "{told:?}");
    Ok(())
}

fn sign_in(resolver: &InMemoryAuthResolver, project: Uuid, user: Uuid) -> TestResult<String> {
    resolver.set_user_global_permissions(
        user.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        user.to_string(),
        project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    Ok(format!("Bearer {token}"))
}

async fn call(
    router: &axum::Router,
    token: &str,
    project: Uuid,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(HEADER_PROJECT_ID, project.to_string())
        .header("authorization", token)
        .header("content-type", "application/json")
        .body(match body {
            Some(body) => Body::from(serde_json::to_vec(&body)?),
            None => Body::empty(),
        })?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

/// #14815: a save of the Layers page tells its hand-off at once, through each person's
/// settings, and the jobs find nothing left to tell.
#[tokio::test]
async fn saving_a_schedules_layers_tells_the_hand_off_it_makes_at_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(&pool, &mailbox);
    let seeded = seed(&pool, &deps).await?;
    mailbox.take();

    let resolver = Arc::new(InMemoryAuthResolver::default());
    resolver.add_project(ProjectAuthState {
        project_id: seeded.project.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let token = sign_in(&resolver, seeded.project, seeded.owner)?;
    let state = IncidentsDomainState::new(
        resolver,
        Arc::new(PgIncidentsStore::new(pool.clone())),
        Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None)),
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(UndeliveredNotificationDispatcher),
        SECRET,
        Arc::new(ManualClock::new(Utc::now())),
        IncidentsSharedParts::in_process(),
    );
    state.set_public_base_url("https://app.example.com");
    state.set_schedule_change_teller(ScheduleChangeTeller::new(
        pool.clone(),
        UserNotificationService::new(ChannelDispatcher::from_executor_deps(&deps)),
        Semaphore::in_process(),
        PolicyChannels::from_executor_deps(&deps),
    ));
    let router = build_router(Arc::clone(&state));

    // The Layers page reads the layers, puts Bob before Ana, and saves.
    let uri = format!("/on-call-duty-policy-schedule/{}/layers", seeded.schedule);
    let (status, mut layers) =
        call(&router, &token, seeded.project, Method::GET, &uri, None).await?;
    assert_eq!(status, StatusCode::OK, "{layers}");
    let users = layers["layers"][0]["users"]
        .as_array_mut()
        .ok_or("the layer's users")?;
    users.reverse();
    assert_eq!(
        layers["layers"][0]["layerId"],
        json!(seeded.layer.to_string())
    );
    let uri = format!(
        "/on-call-duty-policy-schedule/{}/save-layers",
        seeded.schedule
    );
    let (status, saved) = call(
        &router,
        &token,
        seeded.project,
        Method::POST,
        &uri,
        Some(layers),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{saved}");

    // Told at once: Bob is on call now and Ana next. Ana's turn in half an hour, which
    // Bob was reminded of, is hers now: she gets a late reminder, and Bob hears she has it.
    assert_eq!(
        mailbox.take(),
        vec![
            (
                "ana@acme.test".to_string(),
                "Heads up: on-call in N minutes: Primary".to_string()
            ),
            (
                "ana@acme.test".to_string(),
                "You are next on-call for Payments".to_string()
            ),
            (
                "ana@acme.test".to_string(),
                "You are no longer on-call for Payments".to_string()
            ),
            (
                "bob@acme.test".to_string(),
                "You are now on-call for Payments".to_string()
            ),
            (
                "bob@acme.test".to_string(),
                "Your on-call shift on Primary is now covered by Ana".to_string()
            ),
        ]
    );
    let roster: (Option<Uuid>, Option<Uuid>, bool) = sqlx::query_as(
        r#"SELECT "currentUserIdOnRoster", "nextUserIdOnRoster", "rosterRefreshDueAt" IS NOT NULL
           FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
    )
    .bind(seeded.schedule)
    .fetch_one(&pool)
    .await?;
    assert_eq!(roster, (Some(seeded.bob), Some(seeded.ana), false));

    // Nothing is left for the jobs to tell.
    assert_eq!(
        run_job(&deps, "OnCallDutySchedule:TellLayerChanges").await?,
        0
    );
    assert_eq!(
        run_job(&deps, "OnCallDutySchedule:RefreshHandoffTime").await?,
        0
    );
    assert!(mailbox.take().is_empty());
    let _ = seeded.cy;
    Ok(())
}
