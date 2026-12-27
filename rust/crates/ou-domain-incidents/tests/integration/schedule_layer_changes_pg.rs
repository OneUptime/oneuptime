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
//!   run (#16828);
//! - the roster either stores is who the pages go to, however the rows were written: one
//!   request at a time, or with the people picked for a new schedule (#16945);
//! - a schedule given another time zone takes all its layers along, and is told once, after the
//!   last of them (#18316).

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{DateTime, Datelike, Days, Duration as ChronoDuration, DurationRound, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{
    find_table, CreateBy, DbError, DeleteBy, InteractionProps, PgHookRegistry, PgService,
    PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_incidents::build_router;
use ou_domain_incidents::escalation::schedule_layer_inputs;
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::policy_runs::chat_people::PolicyChannels;
use ou_domain_incidents::policy_runs::schedule_handoff::{
    ServerUrl, EVENT_NEXT_ON_CALL_ROSTER, EVENT_NO_LONGER_ON_CALL_ROSTER, EVENT_ON_CALL_ROSTER,
};
use ou_domain_incidents::policy_runs::schedule_roster::{
    ScheduleChangeTeller, ScheduleChangeTellerRelay,
};
use ou_domain_incidents::policy_runs::shift_reminders::{
    run_shift_reminder_sweep, ShiftReminderDeps, EVENT_BEFORE_SHIFT_STARTS, EVENT_SHIFT_REASSIGNED,
};
use ou_domain_incidents::schedule_math::{parse_timezone, LayerInput, ScheduleResolution};
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, ManualClock, OnCallStore, ReferenceAiDraftProvider,
    ReferenceTranscriptProvider, UndeliveredNotificationDispatcher,
};
use ou_model_hooks::{
    register_model_hooks as register_base_model_hooks, ModelHookDeps, ScheduleRosterRefresher,
    ScheduleRosterRefresherRelay,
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
use ou_workers::notices_on_their_way;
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
    /// What was sent since the last look, once all is, as (to, subject), sorted. How many minutes
    /// a late reminder says are left depends on the moment the job ran: it reads "N minutes".
    async fn take(&self) -> Vec<(String, String)> {
        notices_on_their_way::finish().await;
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
    mailbox.take().await;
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
        mailbox.take().await,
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
    assert!(mailbox.take().await.is_empty());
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
    mailbox.take().await;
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
    mailbox.take().await;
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
    let told = mailbox.take().await;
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
    mailbox.take().await;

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
        mailbox.take().await,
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
    assert!(mailbox.take().await.is_empty());
    let _ = seeded.cy;
    Ok(())
}

/// The service requests write through, with the hooks the server has. A change of layers is
/// told at once through `teller` where it is filled, as the server fills it.
fn hooked_service(pool: &PgPool, teller: ScheduleRosterRefresherRelay) -> TestResult<PgService> {
    hooked_service_telling(pool, teller, ScheduleChangeTellerRelay::default())
}

/// The same, with a change of a schedule itself told through `changes`.
fn hooked_service_telling(
    pool: &PgPool,
    teller: ScheduleRosterRefresherRelay,
    changes: ScheduleChangeTellerRelay,
) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    let base = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_schedule_roster_refresher(teller);
    register_base_model_hooks(&mut hooks, &base)?;
    let incidents = IncidentsHookDeps::default()
        .with_postgres(pool.clone())
        .with_schedule_change_teller(changes);
    register_model_hooks(&mut hooks, &incidents)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// Tells a change of layers at once, as the server's own does.
#[derive(Debug)]
struct TellerAtOnce {
    teller: ScheduleChangeTeller,
    store: PgOnCallStore,
}

#[async_trait]
impl ScheduleRosterRefresher for TellerAtOnce {
    async fn refresh_schedule(&self, project: Uuid, schedule: Uuid, users: &[Uuid]) {
        let (store, server) = (&self.store, ServerUrl::new("https://app.example.com"));
        self.teller
            .tell(store, &server, project, schedule, users, Utc::now())
            .await;
    }
}

/// The server's own, sending through `deps`.
fn schedule_teller(pool: &PgPool, deps: &ExecutorDeps) -> ScheduleChangeTeller {
    ScheduleChangeTeller::new(
        pool.clone(),
        UserNotificationService::new(ChannelDispatcher::from_executor_deps(deps)),
        Semaphore::in_process(),
        PolicyChannels::from_executor_deps(deps),
    )
}

/// What tells a change of layers at once, sending through `deps`.
fn teller_at_once(pool: &PgPool, deps: &ExecutorDeps) -> ScheduleRosterRefresherRelay {
    let teller = schedule_teller(pool, deps);
    let relay = ScheduleRosterRefresherRelay::new();
    let store = PgOnCallStore::new(pool.clone(), SECRET, None);
    relay.fill(Arc::new(TellerAtOnce { teller, store }));
    relay
}

/// `props` with everything the project's owner may do in it.
fn as_owner_of(project: Uuid, mut props: InteractionProps) -> InteractionProps {
    let project = project.to_string();
    props.current_plan = Some(PlanType::Enterprise);
    if props.user_id.is_some() {
        props.user_global_access_permission = Some(UserGlobalAccessPermission {
            project_ids: vec![project.clone()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        });
    }
    props.user_tenant_access_permission.insert(
        project,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// An API key of the project, as Terraform and the CLI use one.
fn api_key(project: Uuid) -> InteractionProps {
    let key = Uuid::new_v4().to_string();
    as_owner_of(
        project,
        InteractionProps::for_api_key(project.to_string(), key, Some("Terraform")),
    )
}

/// Somebody signed in to the Dashboard.
fn signed_in(project: Uuid, user: Uuid) -> InteractionProps {
    let project_id = project.to_string();
    as_owner_of(
        project,
        InteractionProps::for_user(user.to_string(), Some(&project_id)),
    )
}

fn fields(row: Value) -> Map<String, Value> {
    match row {
        Value::Object(fields) => fields,
        _ => Map::new(),
    }
}

/// Makes a row by one request of `props`, with `asked` beside it in the request.
async fn request(
    service: &PgService,
    name: &str,
    row: Value,
    asked: Value,
    props: &InteractionProps,
) -> Result<Uuid, DbError> {
    let table = find_table(name).ok_or_else(|| DbError::NotFound(name.to_string()))?;
    let mut create = CreateBy::new(fields(row), props.clone());
    create.misc_data_props = fields(asked);
    let created = service.create_with(table, create).await?.record;
    created
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| DbError::Database(format!("a new {name} has no id")))
}

fn every(unit: &str, count: i64) -> Value {
    json!({"_type": "Recurring", "value": {"intervalType": unit,
        "intervalCount": {"_type": "PositiveNumber", "value": count}}})
}

/// Somebody's shift: who, since when, and until when.
type Shift = (Option<Uuid>, Option<DateTime<Utc>>, Option<DateTime<Utc>>);

/// The shift on call in a schedule, or the one after it, as the schedule says.
async fn shift_said(pool: &PgPool, schedule: Uuid, columns: &'static str) -> TestResult<Shift> {
    let read = format!(r#"SELECT {columns} FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#);
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(read))
        .bind(schedule)
        .fetch_one(pool)
        .await?)
}

/// Who a schedule says is on call, and who is next.
async fn roster(pool: &PgPool, schedule: Uuid) -> TestResult<(Shift, Shift)> {
    let current = r#""currentUserIdOnRoster", "rosterStartAt", "rosterHandoffAt""#;
    let next = r#""nextUserIdOnRoster", "rosterNextStartAt", "rosterNextHandoffAt""#;
    Ok((
        shift_said(pool, schedule, current).await?,
        shift_said(pool, schedule, next).await?,
    ))
}

/// The layers of a schedule as its pages read them.
async fn layers_paged(pool: &PgPool, schedule: Uuid) -> TestResult<Vec<LayerInput>> {
    let store = PgOnCallStore::new(pool.clone(), SECRET, None);
    let schedule = store.get_schedule(&schedule.to_string()).await?;
    Ok(schedule_layer_inputs(&store, &schedule.ok_or("the schedule")?).await?)
}

/// The quiet period of every change that waits is over.
async fn grow_quiet(pool: &PgPool) -> TestResult {
    exec(
        pool,
        r#"UPDATE "OnCallDutyPolicySchedule" SET "rosterRefreshDueAt" = NOW() - INTERVAL '1 second'
           WHERE "rosterRefreshDueAt" IS NOT NULL"#,
        &[],
    )
    .await
}

const TELL_CHANGES: &str = "OnCallDutySchedule:TellLayerChanges";

/// #16945: a layer whose first hand-off is on another day than its start, made one request at
/// a time through the API. Nobody hears of it until the requests are over; then it is told
/// once, and the roster names who the pages go to.
#[tokio::test]
async fn a_layer_made_one_request_at_a_time_shows_and_tells_who_is_on_call_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(&pool, &mailbox);
    let seeded = seed(&pool, &deps).await?;
    mailbox.take().await;
    let service = hooked_service(&pool, ScheduleRosterRefresherRelay::new())?;
    let key = api_key(seeded.project);
    let make = |name: &'static str, row: Value| request(&service, name, row, json!({}), &key);

    let schedule = make(
        "OnCallDutyPolicySchedule",
        json!({"projectId": seeded.project, "name": "Weekly", "timezone": "UTC"}),
    )
    .await?;
    exec(
        &pool,
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleSchedule" ("_id", "projectId",
               "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyScheduleId",
               "pageNextInRotation", "version", "createdAt", "updatedAt")
           SELECT $1, "projectId", "onCallDutyPolicyId", "_id", $2, FALSE, 1, NOW(), NOW()
           FROM "OnCallDutyPolicyEscalationRule""#,
        &[Uuid::new_v4(), schedule],
    )
    .await?;

    // Three weeks ago it started on a Monday, and first handed off that Thursday, at a time of
    // day no hand-off is near now: a turn that starts within the hour is a reminder too.
    let now = Utc::now();
    let monday = (now - ChronoDuration::days(21 + i64::from(now.weekday().num_days_from_monday())))
        .duration_trunc(ChronoDuration::days(1))?;
    let time_of_day = (now + ChronoDuration::hours(12)).duration_trunc(ChronoDuration::hours(1))?
        - (now + ChronoDuration::hours(12)).duration_trunc(ChronoDuration::days(1))?;
    let first_hand_off = monday + ChronoDuration::days(3) + time_of_day;
    let layer = make(
        "OnCallDutyPolicyScheduleLayer",
        json!({
            "projectId": seeded.project,
            "onCallDutyPolicyScheduleId": schedule,
            "name": "Weekly",
            "startsAt": monday.to_rfc3339(),
            "handOffTime": first_hand_off.to_rfc3339(),
            "rotation": every("Week", 1),
        }),
    )
    .await?;
    let people = [seeded.ana, seeded.bob, seeded.cy];
    for user in people {
        make(
            "OnCallDutyPolicyScheduleLayerUser",
            json!({
                "projectId": seeded.project,
                "onCallDutyPolicyScheduleId": schedule,
                "onCallDutyPolicyScheduleLayerId": layer,
                "userId": user,
            }),
        )
        .await?;
    }
    assert!(waiting(&pool, schedule).await?);
    assert_eq!(run_job(&deps, TELL_CHANGES).await?, 0);
    assert!(mailbox.take().await.is_empty());

    grow_quiet(&pool).await?;
    assert_eq!(run_job(&deps, TELL_CHANGES).await?, 1);
    // Each person has a week from Thursday on; the first had the days before it too.
    let week = ChronoDuration::weeks(1);
    let weeks = (now - first_hand_off).num_weeks();
    let since = first_hand_off + week * i32::try_from(weeks)?;
    let whose = |turn: i64| -> TestResult<Uuid> { Ok(people[usize::try_from(turn % 3)?]) };
    let stored = roster(&pool, schedule).await?;
    assert_eq!(
        stored,
        (
            (Some(whose(weeks + 1)?), Some(since), Some(since + week)),
            (
                Some(whose(weeks + 2)?),
                Some(since + week),
                Some(since + week * 2)
            )
        )
    );
    let snapshot = ScheduleResolution::roster_snapshot(
        &layers_paged(&pool, schedule).await?,
        &[],
        None,
        false,
        now,
    );
    let said = |shift: Shift| (shift.0.map(|user| user.to_string()), shift.1, shift.2);
    assert_eq!(
        (said(stored.0), said(stored.1)),
        (
            (
                snapshot.current_user_id,
                snapshot.roster_start_at,
                snapshot.roster_handoff_at
            ),
            (
                snapshot.next_user_id,
                snapshot.roster_next_start_at,
                snapshot.roster_next_handoff_at
            )
        )
    );
    let address = |user: Uuid| {
        let known = [(seeded.ana, "ana"), (seeded.bob, "bob"), (seeded.cy, "cy")];
        let name = known.into_iter().find(|(id, _)| *id == user);
        name.map(|(_, name)| format!("{name}@acme.test"))
            .unwrap_or_default()
    };
    let mut told = vec![
        (
            address(whose(weeks + 1)?),
            "You are now on-call for Payments".to_string(),
        ),
        (
            address(whose(weeks + 2)?),
            "You are next on-call for Payments".to_string(),
        ),
    ];
    told.sort();
    assert_eq!(mailbox.take().await, told);

    // A change that puts nobody else on call is worked out too, and tells nobody.
    let table = find_table("OnCallDutyPolicyScheduleLayer").ok_or("the table")?;
    let earlier = (monday - ChronoDuration::days(1)).to_rfc3339();
    service
        .update_one_by(
            table,
            fields(json!({"_id": layer})),
            fields(json!({"name": "Main", "startsAt": earlier})),
            &key,
        )
        .await?;
    grow_quiet(&pool).await?;
    assert_eq!(run_job(&deps, TELL_CHANGES).await?, 1);
    assert_eq!(roster(&pool, schedule).await?, stored);
    assert!(mailbox.take().await.is_empty());
    Ok(())
}

/// The next number below `below` of a sequence that is the same every run.
fn next(seed: &mut u64, below: i64) -> i64 {
    *seed = seed
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    i64::try_from(*seed >> 33).unwrap_or_default() % below
}

/// When a layer of the random schedules is on call: around the clock, for hours of the day, or
/// from one day of the week to another, on the schedule's clock.
fn some_hours(seed: &mut u64) -> Value {
    // 2026-01-05 is a Monday.
    let at = |day: i64, hour: i64| {
        json!({"_type": "DateTime",
            "value": format!("2026-01-{:02}T{hour:02}:00:00.000Z", 5 + day)})
    };
    let (kind, daily, windows) = match next(seed, 4) {
        0 | 1 => ("None", Value::Null, Vec::new()),
        2 => {
            let window =
                json!({"startTime": at(0, next(seed, 12)), "endTime": at(0, 12 + next(seed, 12))});
            ("Daily", window, Vec::new())
        }
        _ => {
            let days = [
                "Monday",
                "Tuesday",
                "Wednesday",
                "Thursday",
                "Friday",
                "Saturday",
                "Sunday",
            ];
            let (from, to) = (next(seed, 3), 3 + next(seed, 4));
            let day = |day: i64| usize::try_from(day).ok().and_then(|day| days.get(day));
            let window = json!({"startDay": day(from), "startTime": at(from, 9),
                "endDay": day(to), "endTime": at(to, 17)});
            ("Weekly", Value::Null, vec![window])
        }
    };
    json!({"_type": "RestrictionTimes", "value": {"restrictionType": kind,
        "dayRestrictionTimes": daily, "weeklyRestrictionTimes": windows}})
}

/// #16945: schedules of all kinds, made through the API one request at a time: who each says
/// is on call is who its pages go to.
#[tokio::test]
async fn the_roster_of_any_schedule_made_through_the_api_is_who_its_pages_go_to() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(&pool, &mailbox);
    let seeded = seed(&pool, &deps).await?;
    let service = hooked_service(&pool, ScheduleRosterRefresherRelay::new())?;
    let key = api_key(seeded.project);
    let make = |name: &'static str, row: Value| request(&service, name, row, json!({}), &key);
    let people = [seeded.ana, seeded.bob, seeded.cy, seeded.owner];
    // On the minute, as the hand-offs a schedule keeps are.
    let this_minute = Utc::now().duration_trunc(ChronoDuration::minutes(1))?;
    let mut seed = 16_945;
    let mut schedules = Vec::new();
    for number in 0..24 {
        let schedule = make(
            "OnCallDutyPolicySchedule",
            json!({"projectId": seeded.project, "name": format!("S{number:02}"),
                "timezone": "UTC"}),
        )
        .await?;
        for _ in 0..=next(&mut seed, 2) {
            let start = this_minute
                - ChronoDuration::days(next(&mut seed, 40))
                - ChronoDuration::minutes(next(&mut seed, 24 * 60));
            let hand_off = start + ChronoDuration::hours(1 + next(&mut seed, 9 * 24));
            let rotation = match next(&mut seed, 4) {
                0 => every("Hour", 1 + next(&mut seed, 36)),
                1 => every("Day", 1 + next(&mut seed, 5)),
                2 => every("Week", 1 + next(&mut seed, 2)),
                _ => every("Month", 1),
            };
            let layer = make(
                "OnCallDutyPolicyScheduleLayer",
                json!({
                    "projectId": seeded.project,
                    "onCallDutyPolicyScheduleId": schedule,
                    "name": "Layer",
                    "startsAt": start.to_rfc3339(),
                    "handOffTime": hand_off.to_rfc3339(),
                    "rotation": rotation,
                    "restrictionTimes": some_hours(&mut seed),
                }),
            )
            .await?;
            let first = usize::try_from(next(&mut seed, 4))?;
            for turn in 0..=usize::try_from(next(&mut seed, 4))? {
                make(
                    "OnCallDutyPolicyScheduleLayerUser",
                    json!({
                        "projectId": seeded.project,
                        "onCallDutyPolicyScheduleId": schedule,
                        "onCallDutyPolicyScheduleLayerId": layer,
                        "userId": people[(first + turn) % 4],
                    }),
                )
                .await?;
            }
        }
        schedules.push(schedule);
    }
    grow_quiet(&pool).await?;
    let before = Utc::now();
    assert_eq!(run_job(&deps, TELL_CHANGES).await?, 24);
    let after = Utc::now();

    let mut on_call = 0;
    for schedule in schedules {
        let layers = layers_paged(&pool, schedule).await?;
        let paged = |at: DateTime<Utc>| {
            ScheduleResolution::current_on_call_user(&layers, &[], None, at)
                .and_then(|user| Uuid::parse_str(&user).ok())
        };
        let (current, next) = roster(&pool, schedule).await?;
        on_call += usize::from(current.0.is_some());
        // A turn may end while the job runs.
        assert!(
            [paged(before), paged(after)].contains(&current.0),
            "{current:?} of {layers:#?}"
        );
        if let (Some(user), Some(starts), _) = next {
            assert_eq!(paged(starts), Some(user), "{next:?} of {layers:#?}");
        }
    }
    assert!(on_call >= 8, "{on_call} of 24 have somebody on call");
    Ok(())
}

/// A change made in the Dashboard is told as it is saved: nobody waits a minute to see, or
/// hear, that they are on call.
#[tokio::test]
async fn a_person_added_in_the_dashboard_is_on_call_and_told_at_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(&pool, &mailbox);
    let seeded = seed(&pool, &deps).await?;
    mailbox.take().await;
    let service = hooked_service(&pool, teller_at_once(&pool, &deps))?;
    let owner = signed_in(seeded.project, seeded.owner);
    // Cy takes the first turn of a layer above everybody else's.
    let below = r#"UPDATE "OnCallDutyPolicyScheduleLayer" SET "order" = 2 WHERE "_id" = $1"#;
    exec(&pool, below, &[seeded.layer]).await?;
    let hour_ago = Utc::now() - ChronoDuration::hours(1);
    let layer = request(
        &service,
        "OnCallDutyPolicyScheduleLayer",
        json!({
            "projectId": seeded.project,
            "onCallDutyPolicyScheduleId": seeded.schedule,
            "name": "Release week",
            "order": 1,
            "startsAt": hour_ago.to_rfc3339(),
            "handOffTime": (hour_ago + ChronoDuration::days(7)).to_rfc3339(),
        }),
        json!({}),
        &owner,
    )
    .await?;
    assert!(mailbox.take().await.is_empty());
    request(
        &service,
        "OnCallDutyPolicyScheduleLayerUser",
        json!({
            "projectId": seeded.project,
            "onCallDutyPolicyScheduleId": seeded.schedule,
            "onCallDutyPolicyScheduleLayerId": layer,
            "userId": seeded.cy,
        }),
        json!({}),
        &owner,
    )
    .await?;
    let (current, _) = roster(&pool, seeded.schedule).await?;
    assert_eq!(current.0, Some(seeded.cy));
    assert!(!waiting(&pool, seeded.schedule).await?);
    let told = mailbox.take().await;
    for (to, subject) in [
        ("cy@acme.test", "You are now on-call for Payments"),
        ("ana@acme.test", "You are no longer on-call for Payments"),
    ] {
        let sent = told
            .iter()
            .filter(|mail| (mail.0.as_str(), mail.1.as_str()) == (to, subject));
        assert_eq!(sent.count(), 1, "{told:?}");
    }
    assert_eq!(run_job(&deps, TELL_CHANGES).await?, 0);
    Ok(())
}

/// "Who takes turns?" of a new schedule: its first layer starts now with the people in the
/// order they were picked, and hands off one rotation later on the schedule's clock. People who
/// are not in the project, and a turn longer than any may be, are refused before anything is
/// saved.
#[tokio::test]
async fn a_schedule_made_with_people_has_them_on_call_from_the_start() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(&pool, &mailbox);
    let seeded = seed(&pool, &deps).await?;
    let service = hooked_service(&pool, teller_at_once(&pool, &deps))?;
    let owner = signed_in(seeded.project, seeded.owner);
    let new_schedule = |name: &str| json!({"projectId": seeded.project, "name": name, "timezone": "America/New_York"});
    let make = |name: &'static str, asked: Value, props: InteractionProps| {
        let row = new_schedule(name);
        let service = &service;
        async move { request(service, "OnCallDutyPolicySchedule", row, asked, &props).await }
    };

    for (asked, refusal) in [
        (
            json!({"firstLayerUsers": [seeded.ana, Uuid::new_v4()]}),
            "Some of the people picked to take turns are not members of this project.",
        ),
        (
            json!({"firstLayerUsers": [seeded.ana], "firstLayerRotation": every("Year", 11)}),
            "rotation.value.intervalCount is 11. With intervalType Year, set it to 10 or less: a turn lasts 10 years at most.",
        ),
    ] {
        let refused = make("Refused", asked, owner.clone()).await;
        assert!(
            matches!(&refused, Err(DbError::BadData(sentence)) if sentence == refusal),
            "{refused:?}"
        );
    }
    let saved: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicySchedule" WHERE "name" = 'Refused'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(saved, 0);

    let asked = json!({"firstLayerUsers": [seeded.bob, seeded.ana],
        "firstLayerRotation": every("Day", 2)});
    let before = Utc::now().duration_trunc(ChronoDuration::minutes(1))?;
    let schedule = make("In the Dashboard", asked.clone(), owner).await?;
    let (current, next) = roster(&pool, schedule).await?;
    let starts = current.1.ok_or("nobody is on call")?;
    assert!(before <= starts && starts <= Utc::now(), "{starts}");
    assert_eq!(starts, starts.duration_trunc(ChronoDuration::minutes(1))?);
    let new_york = parse_timezone(Some("America/New_York"));
    let two_days_on = |at: DateTime<Utc>| {
        at.with_timezone(&new_york)
            .checked_add_days(Days::new(2))
            .map(|at| at.with_timezone(&Utc))
    };
    assert_eq!(
        (current.0, current.2, next.0),
        (Some(seeded.bob), two_days_on(starts), Some(seeded.ana))
    );
    let layer: (String, i32, DateTime<Utc>, DateTime<Utc>) = sqlx::query_as(
        r#"SELECT "name", "order", "startsAt", "handOffTime"
           FROM "OnCallDutyPolicyScheduleLayer" WHERE "onCallDutyPolicyScheduleId" = $1"#,
    )
    .bind(schedule)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        (layer.0.as_str(), layer.1, layer.2, Some(layer.3)),
        ("Layer 1", 1, starts, two_days_on(starts))
    );

    // Asked for through the API, the same people, told once it is quiet.
    let schedule = make("Through the API", asked, api_key(seeded.project)).await?;
    assert!(waiting(&pool, schedule).await?);
    assert_eq!(roster(&pool, schedule).await?.0 .0, None);
    grow_quiet(&pool).await?;
    run_job(&deps, TELL_CHANGES).await?;
    let (current, next) = roster(&pool, schedule).await?;
    assert_eq!((current.0, next.0), (Some(seeded.bob), Some(seeded.ana)));
    Ok(())
}

/// What was sent since the last look, as (to, subject), sorted, once `expected` are there and no
/// more come: a notice may go out behind the change it is about.
async fn told(mailbox: &Mailbox, expected: usize) -> Vec<(String, String)> {
    let mut sent: Vec<(String, String)> = emails(mailbox, expected)
        .await
        .into_iter()
        .map(|email| (email.to, email.subject))
        .collect();
    sent.sort();
    sent
}

/// The emails sent since the last look, once `expected` are there and no more come.
async fn emails(mailbox: &Mailbox, expected: usize) -> Vec<EmailMessage> {
    let (mut seen, mut quiet) = (0, 0);
    for _ in 0..600 {
        let now = mailbox.sent.lock().len();
        quiet = if now == seen { quiet + 1 } else { 0 };
        seen = now;
        if now >= expected && quiet >= 6 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    std::mem::take(&mut *mailbox.sent.lock())
}

/// Whom each email went to and what it is about, sorted, and all links about on-call in them.
fn with_links(emails: Vec<EmailMessage>) -> (Vec<(String, String)>, Vec<String>) {
    let mut links = Vec::new();
    let mut sent = Vec::new();
    for email in emails {
        let hrefs = email.html.split("href=\"").skip(1);
        let hrefs = hrefs.filter_map(|rest| rest.split('"').next());
        links.extend(
            hrefs
                .filter(|link| link.contains("on-call-duty"))
                .map(|link| link.replace("&#x3D;", "=").replace("&amp;", "&")),
        );
        sent.push((email.to, email.subject));
    }
    sent.sort();
    (sent, links)
}

/// #17313: a schedule that is put on a policy tells whoever that puts on call at once, and so does
/// an override taken away. Every link of these messages is a page of the Dashboard. #20889: each
/// policy speaks for whom it pages, so the one that Cy covers on names Cy, before and after the
/// other pages the schedule too.
#[tokio::test]
async fn the_links_told_of_a_schedule_put_on_a_policy_or_an_override_taken_away_open() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(&pool, &mailbox);
    let seeded = seed(&pool, &deps).await?;
    mailbox.take().await;
    // Nobody has heard of its layers yet, and on Payments alone Cy covers for Ana.
    let covering = Uuid::new_v4();
    exec(&pool, r#"UPDATE "OnCallDutyPolicySchedule" SET "currentUserIdOnRoster" = NULL, "nextUserIdOnRoster" = NULL, "rosterTurnKey" = NULL WHERE "_id" = $1"#, &[seeded.schedule]).await?;
    exec(
        &pool,
        r#"INSERT INTO "OnCallDutyPolicyUserOverride" ("_id", "projectId", "overrideUserId",
               "routeAlertsToUserId", "onCallDutyPolicyId", "startsAt", "endsAt", "version",
               "createdAt", "updatedAt")
           SELECT $1, "projectId", $2, $3, "_id", NOW() - INTERVAL '1 hour', NOW() + INTERVAL '1 day',
               1, NOW(), NOW()
           FROM "OnCallDutyPolicy""#,
        &[covering, seeded.ana, seeded.cy],
    )
    .await?;
    let (policy, rule, project) = (Uuid::new_v4(), Uuid::new_v4(), seeded.project);
    exec(&pool, r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt") VALUES ($1, $2, 'Billing', 'billing', 1, NOW(), NOW())"#, &[policy, project]).await?;
    exec(&pool, r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes", "version", "createdAt", "updatedAt") VALUES ($1, $2, $3, 'First line', 1, 10, 1, NOW(), NOW())"#, &[rule, project, policy]).await?;
    let changes = ScheduleChangeTellerRelay::default();
    assert!(changes.fill(Arc::new(schedule_teller(&pool, &deps))));
    let service = hooked_service_telling(&pool, ScheduleRosterRefresherRelay::new(), changes)?;
    let key = api_key(project);
    let on_the_dashboard = format!("http://localhost/dashboard/{project}/on-call-duty/");
    let about = |who: &str, what: &str| (format!("{who}@acme.test"), what.to_string());

    let attached = "OnCallDutyPolicyEscalationRuleSchedule";
    let row = json!({
        "projectId": project, "onCallDutyPolicyId": policy, "onCallDutyPolicyEscalationRuleId": rule,
        "onCallDutyPolicyScheduleId": seeded.schedule,
    });
    let row = request(&service, attached, row, json!({}), &key).await?;
    let (sent, links) = with_links(emails(&mailbox, 4).await);
    assert_eq!(
        sent,
        [
            about("ana", "You are now on-call for Billing"),
            about("bob", "You are next on-call for Billing"),
            about("bob", "You are next on-call for Payments"),
            about("cy", "You are now on-call for Payments"),
        ]
    );
    for page in ["policies/", "user-overrides?coverStartsAt="] {
        let page = format!("{on_the_dashboard}{page}");
        assert!(
            links.iter().any(|link| link.starts_with(&page)),
            "{links:?}"
        );
    }
    let mut elsewhere = links;
    elsewhere.retain(|link| !link.starts_with(&on_the_dashboard));
    assert!(elsewhere.is_empty(), "{elsewhere:?}");

    // Off Billing again, Payments pages the same people as before.
    let table = find_table(attached).ok_or("the table")?;
    service.delete_one_by_id(table, row, false, &key).await?;
    assert_eq!(on_call(&pool, seeded.schedule).await?, Some(seeded.cy));
    assert!(told(&mailbox, 0).await.is_empty());

    let table = find_table("OnCallDutyPolicyUserOverride").ok_or("the table")?;
    service
        .delete_one_by_id(table, covering, false, &key)
        .await?;
    let (sent, links) = with_links(emails(&mailbox, 2).await);
    assert_eq!(
        sent,
        [
            about("ana", "You are now on-call for Payments"),
            about("cy", "You are no longer on-call for Payments"),
        ]
    );
    let policy_page = format!("{on_the_dashboard}policies/");
    assert!(links.len() >= 2, "{links:?}");
    for link in links {
        assert!(link.starts_with(&policy_page), "{link}");
    }
    Ok(())
}

/// #18316: a schedule with a layer for the day and one for the night is moved to the other side
/// of the world, and back. With only one of the layers moved nobody would be on call: nobody
/// hears of that, and whoever comes or goes hears it once.
#[tokio::test]
async fn a_schedule_in_another_time_zone_is_told_once_all_its_layers_have_moved() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(&pool, &mailbox);
    let seeded = seed(&pool, &deps).await?;
    let changes = ScheduleChangeTellerRelay::default();
    changes.fill(Arc::new(schedule_teller(&pool, &deps)));
    let service = hooked_service_telling(&pool, teller_at_once(&pool, &deps), changes)?;
    let owner = signed_in(seeded.project, seeded.owner);
    let make = |name: &'static str, row: Value| request(&service, name, row, json!({}), &owner);
    // The policy pages through the schedules made here alone: with Ana on call in another one, she
    // would not be told that she no longer is.
    exec(
        &pool,
        r#"DELETE FROM "OnCallDutyPolicyEscalationRuleSchedule"
           WHERE "onCallDutyPolicyScheduleId" = $1"#,
        &[seeded.schedule],
    )
    .await?;

    // The day began six hours ago and ends in six.
    let now = Utc::now();
    let (day, night) = (
        now - ChronoDuration::hours(6),
        now + ChronoDuration::hours(6),
    );
    for (name, by_day, by_night) in [
        ("Two people", seeded.ana, seeded.bob),
        ("One person", seeded.cy, seeded.cy),
    ] {
        let schedule = make(
            "OnCallDutyPolicySchedule",
            json!({"projectId": seeded.project, "name": name, "timezone": "UTC"}),
        )
        .await?;
        exec(
            &pool,
            r#"INSERT INTO "OnCallDutyPolicyEscalationRuleSchedule" ("_id", "projectId",
                   "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyScheduleId",
                   "pageNextInRotation", "version", "createdAt", "updatedAt")
               SELECT $1, "projectId", "onCallDutyPolicyId", "_id", $2, FALSE, 1, NOW(), NOW()
               FROM "OnCallDutyPolicyEscalationRule""#,
            &[Uuid::new_v4(), schedule],
        )
        .await?;
        for (layer, from, to, person) in
            [("Day", day, night, by_day), ("Night", night, day, by_night)]
        {
            let hours = json!({"_type": "RestrictionTimes", "value": {
                "restictionType": "Daily",
                "dayRestrictionTimes": {"startTime": from, "endTime": to},
                "weeklyRestrictionTimes": []}});
            let layer = make(
                "OnCallDutyPolicyScheduleLayer",
                json!({
                    "projectId": seeded.project,
                    "onCallDutyPolicyScheduleId": schedule,
                    "name": layer,
                    "startsAt": now - ChronoDuration::days(3),
                    "handOffTime": now + ChronoDuration::days(4),
                    "restrictionTimes": hours,
                }),
            )
            .await?;
            make(
                "OnCallDutyPolicyScheduleLayerUser",
                json!({
                    "projectId": seeded.project,
                    "onCallDutyPolicyScheduleId": schedule,
                    "onCallDutyPolicyScheduleLayerId": layer,
                    "userId": person,
                }),
            )
            .await?;
        }
        assert_eq!(on_call(&pool, schedule).await?, Some(by_day), "{name}");
        told(&mailbox, 0).await;

        let table = find_table("OnCallDutyPolicySchedule").ok_or("the table")?;
        // Twelve hours ahead of UTC, all year.
        for (zone, goes, comes, person) in [
            ("Pacific/Tarawa", "ana@acme.test", "bob@acme.test", by_night),
            ("UTC", "bob@acme.test", "ana@acme.test", by_day),
        ] {
            let moved = fields(json!({"timezone": zone}));
            service
                .update_one_by_id(table, schedule, moved, None, &owner)
                .await?;
            assert_eq!(on_call(&pool, schedule).await?, Some(person), "{name}");
            let mut news = Vec::new();
            if by_day != by_night {
                news.extend([
                    (
                        comes.to_string(),
                        "You are now on-call for Payments".to_string(),
                    ),
                    (
                        goes.to_string(),
                        "You are next on-call for Payments".to_string(),
                    ),
                    (
                        goes.to_string(),
                        "You are no longer on-call for Payments".to_string(),
                    ),
                ]);
                news.sort();
            }
            assert_eq!(told(&mailbox, news.len()).await, news, "{name}, {zone}");
            run_job(&deps, TELL_CHANGES).await?;
            run_job(&deps, "OnCallDutySchedule:RefreshHandoffTime").await?;
            assert!(told(&mailbox, 0).await.is_empty(), "{name}, {zone}");
        }
    }
    Ok(())
}

/// The calendars people subscribed to show a schedule's new name at their next fetch, and tell a
/// calendar app that the events changed: both go by the schedule's shift version. Nobody is told
/// anything, as who is on call stays the same.
#[tokio::test]
async fn the_calendars_that_show_a_schedule_are_made_again_with_its_new_name() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(&pool, &mailbox);
    let seeded = seed(&pool, &deps).await?;
    mailbox.take().await;
    let changes = ScheduleChangeTellerRelay::default();
    changes.fill(Arc::new(schedule_teller(&pool, &deps)));
    let service = hooked_service_telling(&pool, teller_at_once(&pool, &deps), changes)?;
    let owner = signed_in(seeded.project, seeded.owner);
    let table = find_table("OnCallDutyPolicySchedule").ok_or("the table")?;
    for (change, is_shown) in [
        (json!({"name": "Billing"}), true),
        (json!({"description": "Who answers for billing"}), false),
    ] {
        let before = shift_version(&pool, seeded.schedule).await?;
        service
            .update_one_by_id(table, seeded.schedule, fields(change), None, &owner)
            .await?;
        let after = shift_version(&pool, seeded.schedule).await?;
        assert_eq!(after - before, i64::from(is_shown));
    }
    assert!(told(&mailbox, 0).await.is_empty());
    Ok(())
}

/// #18316: hours whose times fall on other days than they name, as somebody in another zone set
/// them, move with the schedule like all others and go on naming those days. A layer the database
/// does not take keeps no other from it.
#[tokio::test]
async fn every_layer_keeps_its_times_on_the_clock_of_the_new_time_zone() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(&pool, &mailbox);
    let seeded = seed(&pool, &deps).await?;
    let service = hooked_service(&pool, teller_at_once(&pool, &deps))?;
    let owner = signed_in(seeded.project, seeded.owner);
    let schedule = request(
        &service,
        "OnCallDutyPolicySchedule",
        json!({"projectId": seeded.project, "name": "Office", "timezone": "Europe/Warsaw"}),
        json!({}),
        &owner,
    )
    .await?;
    // On call from 09:00 to 17:00 on Mondays, set as those hours of a Wednesday.
    let hours = |from: &str, to: &str| {
        let at = |time: &str| json!({"_type": "DateTime", "value": format!("{time}:00.000Z")});
        json!({"_type": "RestrictionTimes", "value": {
            "restictionType": "Weekly",
            "dayRestrictionTimes": null,
            "weeklyRestrictionTimes": [{"startDay": "Monday", "endDay": "Monday",
                "startTime": at(from), "endTime": at(to)}]}})
    };
    let in_warsaw = (
        "2026-03-02T08:00:00Z".parse::<DateTime<Utc>>()?,
        "2026-03-09T08:00:00Z".parse::<DateTime<Utc>>()?,
        hours("2026-03-04T08:00", "2026-03-04T16:00"),
    );
    for (order, name) in ["First", "Stuck", "Last"].into_iter().enumerate() {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", "projectId",
                   "onCallDutyPolicyScheduleId", "name", "order", "startsAt", "handOffTime",
                   "restrictionTimes", "rotation", "version", "createdByActorType", "createdAt",
                   "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 1, 'User',
                   NOW() + make_interval(secs => $5::int), NOW())"#,
        )
        .bind(Uuid::from_u128(u128::try_from(order)? + 1))
        .bind(seeded.project)
        .bind(schedule)
        .bind(name)
        .bind(i32::try_from(order)? + 1)
        .bind(in_warsaw.0)
        .bind(in_warsaw.1)
        .bind(&in_warsaw.2)
        .bind(every("Week", 1))
        .execute(&pool)
        .await?;
    }
    sqlx::raw_sql(
        r#"CREATE FUNCTION refuse_the_stuck_layer() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN
               IF NEW."name" = 'Stuck' THEN RAISE EXCEPTION 'cannot be written'; END IF;
               RETURN NEW;
           END $$;
           CREATE TRIGGER refuse_the_stuck_layer BEFORE UPDATE ON "OnCallDutyPolicyScheduleLayer"
               FOR EACH ROW EXECUTE FUNCTION refuse_the_stuck_layer()"#,
    )
    .execute(&pool)
    .await?;

    let table = find_table("OnCallDutyPolicySchedule").ok_or("the table")?;
    let moved = fields(json!({"timezone": "America/New_York"}));
    service
        .update_one_by_id(table, schedule, moved, None, &owner)
        .await?;
    let layers: Vec<(String, DateTime<Utc>, DateTime<Utc>, Value)> = sqlx::query_as(
        r#"SELECT "name", "startsAt", "handOffTime", "restrictionTimes"
           FROM "OnCallDutyPolicyScheduleLayer" WHERE "onCallDutyPolicyScheduleId" = $1
           ORDER BY "order""#,
    )
    .bind(schedule)
    .fetch_all(&pool)
    .await?;
    // Summer time begins in New York between the first day and the hand-off.
    let in_new_york = (
        "2026-03-02T14:00:00Z".parse::<DateTime<Utc>>()?,
        "2026-03-09T13:00:00Z".parse::<DateTime<Utc>>()?,
        hours("2026-03-04T14:00", "2026-03-04T22:00"),
    );
    let said = |name: &str, at: &(DateTime<Utc>, DateTime<Utc>, Value)| {
        (name.to_string(), at.0, at.1, at.2.clone())
    };
    assert_eq!(
        layers,
        [
            said("First", &in_new_york),
            said("Stuck", &in_warsaw),
            said("Last", &in_new_york),
        ]
    );
    Ok(())
}
