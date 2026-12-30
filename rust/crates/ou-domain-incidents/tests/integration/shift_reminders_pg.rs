//! `OnCallDutySchedule:SendShiftReminders` as the server runs it, on schedules, policies,
//! overrides and people seeded the way the product writes them: each person who chose a lead
//! time is reminded once of every shift of theirs that starts within it - their own turn in a
//! rotation, or a turn they cover for somebody else - through their own notification settings
//! (the email they get, the text sent to Twilio); a schedule no policy pages from reminds
//! nobody; and a reminder sent is not sent again. A change of the schedule tells whoever lost
//! or got a shift by it, and nobody else (#18123).

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration as ChronoDuration, DurationRound, Utc};
use http_body_util::BodyExt;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::pg::PgOnCallStore;
use ou_domain_incidents::policy_runs::shift_reminders::{
    format_instant, propagate_shift_config_change, run_shift_reminder_sweep, ShiftReminderDeps,
    EVENT_BEFORE_SHIFT_STARTS, EVENT_SHIFT_REASSIGNED, WATERMARK_KEY,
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
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::notices_on_their_way;
use ou_workers::user_notifications::{ChannelDispatcher, UserNotificationService};
use parking_lot::Mutex;
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const JOB: &str = "OnCallDutySchedule:SendShiftReminders";

/// The emails the sweep sent, as the mail server would have received them.
#[derive(Debug, Default)]
struct Mailbox {
    sent: Mutex<Vec<EmailMessage>>,
}

impl Mailbox {
    /// What was sent since the last look, as (to, subject, body), sorted.
    fn take(&self) -> Vec<(String, String, String)> {
        let mut sent: Vec<(String, String, String)> = std::mem::take(&mut *self.sent.lock())
            .into_iter()
            .map(|email| (email.to, email.subject, email.html))
            .collect();
        sent.sort();
        sent
    }

    /// What was sent since the last look, as (to, subject), sorted.
    fn take_subjects(&self) -> Vec<(String, String)> {
        let sent = self.take().into_iter();
        sent.map(|(to, subject, _)| (to, subject)).collect()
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

type Texts = Arc<Mutex<Vec<(String, String)>>>;

/// A Twilio that takes every text it is sent: what it was sent, as (to, body).
async fn start_twilio() -> TestResult<(String, Texts)> {
    let texts: Texts = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&texts);
    let app = Router::new().fallback(move |request: Request<Body>| {
        let kept = Arc::clone(&kept);
        async move {
            let path = request.uri().path().to_owned();
            let bytes = request
                .into_body()
                .collect()
                .await
                .map(|body| body.to_bytes().to_vec())
                .unwrap_or_default();
            if path.ends_with("/Messages.json") {
                let form: Vec<(String, String)> =
                    url::form_urlencoded::parse(&bytes).into_owned().collect();
                let field = |name: &str| {
                    form.iter()
                        .find(|(key, _)| key == name)
                        .map(|(_, value)| value.clone())
                        .unwrap_or_default()
                };
                kept.lock().push((field("To"), field("Body")));
            }
            (
                StatusCode::CREATED,
                format!(r#"{{"sid":"SM{}"}}"#, Uuid::new_v4().simple()),
            )
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{address}"), texts))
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
        ("GLOBAL_TWILIO_ACCOUNT_SID", "ACreminders"),
        ("GLOBAL_TWILIO_AUTH_TOKEN", "reminders-token"),
        ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+15550009999"),
    ])))
    .with_mail_service(mail)
}

/// What the reminders work with, texting through `twilio`.
struct Reminders {
    pool: PgPool,
    store: PgOnCallStore,
    notifications: UserNotificationService,
    public_base_url: String,
}

impl Reminders {
    fn new(deps: &ExecutorDeps, twilio: &str) -> Self {
        Self {
            pool: deps.pool.clone(),
            store: PgOnCallStore::new(deps.pool.clone(), String::new(), None),
            notifications: UserNotificationService::new(
                ChannelDispatcher::from_executor_deps(deps).with_twilio_base_url(twilio),
            ),
            public_base_url: deps.public_base_url(),
        }
    }

    fn deps<'a>(&'a self, cache: Option<&'a dyn CacheBackend>) -> ShiftReminderDeps<'a> {
        ShiftReminderDeps {
            pool: &self.pool,
            oncall_store: &self.store,
            notifications: &self.notifications,
            public_base_url: &self.public_base_url,
            cache,
        }
    }
}

/// Runs the sweep at `now`, texting through `twilio`, with `cache` keeping its watermark, until
/// all are told.
async fn sweep_at(
    deps: &ExecutorDeps,
    twilio: &str,
    cache: &dyn CacheBackend,
    now: DateTime<Utc>,
) -> TestResult<u64> {
    let reminders = Reminders::new(deps, twilio);
    let before = reminder_outcomes();
    let stats = run_shift_reminder_sweep(&reminders.deps(Some(cache)), now, &|| false).await?;
    notices_on_their_way::finish().await;
    assert_eq!(stats.errors, 0, "{stats:?}");
    // Each reminder is counted by how it went, as the sweep tells it
    // (`OnCallShiftReminderRunner.recordMetric`). The counts are this process's, and nextest runs
    // each test in a process of its own.
    let counted: Vec<f64> = reminder_outcomes()
        .iter()
        .zip(before)
        .map(|(after, before)| after - before)
        .collect();
    let told = [
        stats.sent,
        stats.skipped_late,
        stats.skipped_already_sent,
        stats.skipped_in_flight,
        stats.skipped_no_policy,
        stats.claim_collisions,
        stats.send_failures,
    ];
    assert_eq!(counted, told.map(|count| count as f64), "{stats:?}");
    Ok(stats.sent)
}

/// What `oncall_shift_reminders` holds so far of each outcome a sweep tells.
fn reminder_outcomes() -> [f64; 7] {
    [
        "sent",
        "skipped_late",
        "skipped_already_sent",
        "skipped_in_flight",
        "skipped_no_policy",
        "claim_collision",
        "send_failed",
    ]
    .map(|outcome| {
        ON_CALL_SHIFT_REMINDERS.sum_of(&[("oneuptime.oncall_shift_reminder.outcome", outcome)])
    })
}

async fn exec(pool: &PgPool, sql: &'static str, ids: &[Uuid]) -> TestResult {
    let mut query = sqlx::query(sql);
    for id in ids {
        query = query.bind(*id);
    }
    query.execute(pool).await?;
    Ok(())
}

/// A project that may text, and a team of it, on a server with a mail server of its own.
async fn project_with_team(pool: &PgPool) -> TestResult<(Uuid, Uuid)> {
    exec(pool, r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version") VALUES ($1, NOW(), NOW(), 1) ON CONFLICT ("_id") DO NOTHING"#, &[Uuid::nil()]).await?;
    exec(pool, r#"UPDATE "GlobalConfig" SET "emailServerType" = 'Custom SMTP', "smtpHost" = 'smtp.test.local', "smtpPort" = 587, "smtpFromEmail" = 'alerts@oneuptime.com', "smtpFromName" = 'OneUptime' WHERE "_id" = $1"#, &[Uuid::nil()]).await?;
    let (project, team) = (Uuid::new_v4(), Uuid::new_v4());
    exec(pool, r#"INSERT INTO "Project" ("_id", "name", "slug", "enableSmsNotifications", "createdAt", "updatedAt", "version") VALUES ($1, 'Acme', 'acme-' || $1::text, TRUE, NOW(), NOW(), 1)"#, &[project]).await?;
    exec(pool, r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'Responders', 'responders-' || $1::text, NOW(), NOW(), 1)"#, &[team, project]).await?;
    Ok((project, team))
}

/// A member of the project with a verified email and phone, who is told of their shifts, and of
/// those that are theirs no more, by email and text, and has `leads` minutes as their reminder
/// lead times.
async fn person(
    pool: &PgPool,
    project: Uuid,
    team: Uuid,
    (name, email, phone): (&str, &str, &str),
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
    for (table, column, value) in [("UserEmail", "email", email), ("UserSMS", "phone", phone)] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("_id", "projectId", "userId", "{column}", "isVerified",
                                     "verificationCode", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, TRUE, '000000', NOW(), NOW(), 1)"#
        )))
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(user)
        .bind(value)
        .execute(pool)
        .await?;
    }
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
    for event in [EVENT_BEFORE_SHIFT_STARTS, EVENT_SHIFT_REASSIGNED] {
        sqlx::query(
            r#"INSERT INTO "UserNotificationSetting" ("_id", "projectId", "userId", "eventType",
                                                     "alertByEmail", "alertBySMS",
                                                     "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, TRUE, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(user)
        .bind(event)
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

/// A schedule named `name` with one layer: a daily rotation of `people` whose first turn
/// started at `started`.
async fn schedule(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    started: DateTime<Utc>,
    people: &[Uuid],
) -> TestResult<Uuid> {
    let (schedule, layer) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "timezone",
               "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, 'UTC', 1, 'User', NOW(), NOW())"#,
    )
    .bind(schedule)
    .bind(project)
    .bind(name)
    .bind(format!("{}-{}", name.to_lowercase(), schedule.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", "projectId", "onCallDutyPolicyScheduleId",
               "name", "order", "startsAt", "handOffTime", "rotation", "version",
               "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'Layer 1', 1, $4, $4, $5, 1, 'User', NOW(), NOW())"#,
    )
    .bind(layer)
    .bind(project)
    .bind(schedule)
    .bind(started)
    .bind(json!({"_type": "Recurring", "value": {"intervalType": "Day", "intervalCount": {"_type": "PositiveNumber", "value": 1}}}))
    .execute(pool)
    .await?;
    for (order, user) in people.iter().enumerate() {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyScheduleLayerUser" ("_id", "projectId", "onCallDutyPolicyScheduleId",
                   "onCallDutyPolicyScheduleLayerId", "userId", "order", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, 1, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(schedule)
        .bind(layer)
        .bind(*user)
        .bind(i32::try_from(order)? + 1)
        .execute(pool)
        .await?;
    }
    Ok(schedule)
}

/// `cover` takes the shifts of `away` over, on every schedule, from `starts` to `ends`.
async fn covered_by(
    pool: &PgPool,
    project: Uuid,
    people: (Uuid, Uuid),
    window: (DateTime<Utc>, DateTime<Utc>),
) -> TestResult {
    covered_on(pool, project, None, people, window).await
}

/// The same, on `schedule` only when one is named.
async fn covered_on(
    pool: &PgPool,
    project: Uuid,
    schedule: Option<Uuid>,
    (away, cover): (Uuid, Uuid),
    (starts, ends): (DateTime<Utc>, DateTime<Utc>),
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyUserOverride" ("_id", "projectId", "onCallDutyPolicyScheduleId",
               "overrideUserId", "routeAlertsToUserId", "startsAt", "endsAt", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, $6, $7, 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(schedule)
    .bind(away)
    .bind(cover)
    .bind(starts)
    .bind(ends)
    .execute(pool)
    .await?;
    Ok(())
}

/// A policy named `name` whose first rule pages whoever is on call in `schedule`.
async fn policy_paging(pool: &PgPool, project: Uuid, name: &str, schedule: Uuid) -> TestResult {
    let (policy, rule) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, 1, NOW(), NOW())"#,
    )
    .bind(policy)
    .bind(project)
    .bind(name)
    .bind(format!("{}-{}", name.to_lowercase(), policy.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "projectId", "onCallDutyPolicyId",
                   "name", "order", "escalateAfterInMinutes", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'First line', 1, 10, 1, NOW(), NOW())"#,
    )
    .bind(rule)
    .bind(project)
    .bind(policy)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleSchedule" ("_id", "projectId",
                   "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                   "onCallDutyPolicyScheduleId", "pageNextInRotation", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, FALSE, 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(policy)
    .bind(rule)
    .bind(schedule)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn each_person_is_reminded_once_of_each_shift_they_hold_within_their_lead() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project, team) = project_with_team(&pool).await?;

    // Each person wants to hear an hour before a shift; Bob a day before too.
    let ana = person(
        &pool,
        project,
        team,
        ("Ana", "ana@acme.test", "+15550100001"),
        &[60],
    )
    .await?;
    let bob = person(
        &pool,
        project,
        team,
        ("Bob", "bob@acme.test", "+15550100002"),
        &[60, 1440],
    )
    .await?;
    let dan = person(
        &pool,
        project,
        team,
        ("Dan", "dan@acme.test", "+15550100004"),
        &[60],
    )
    .await?;
    let eve = person(
        &pool,
        project,
        team,
        ("Eve", "eve@acme.test", "+15550100005"),
        &[],
    )
    .await?;
    let fay = person(
        &pool,
        project,
        team,
        ("Fay", "fay@acme.test", "+15550100006"),
        &[60],
    )
    .await?;

    // Primary: Ana's turn ends in an hour, then Bob's starts. Backup: Eve's turn starts in an
    // hour, and Dan covers its first two hours for her. Lab: Fay's turn starts in an hour, but
    // no policy pages the schedule.
    let now = Utc::now().duration_trunc(ChronoDuration::minutes(1))?;
    let starts = now + ChronoDuration::hours(1);
    let primary = schedule(
        &pool,
        project,
        "Primary",
        starts - ChronoDuration::days(1),
        &[ana, bob],
    )
    .await?;
    policy_paging(&pool, project, "Payments", primary).await?;
    let backup = schedule(
        &pool,
        project,
        "Backup",
        starts - ChronoDuration::days(1),
        &[ana, eve],
    )
    .await?;
    policy_paging(&pool, project, "Search", backup).await?;
    let two_hours = (starts, starts + ChronoDuration::hours(2));
    covered_by(&pool, project, (eve, dan), two_hours).await?;
    schedule(
        &pool,
        project,
        "Lab",
        starts - ChronoDuration::days(1),
        &[ana, fay],
    )
    .await?;

    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(&pool, &mailbox);
    let (twilio, texts) = start_twilio().await?;
    let cache = LocalCacheBackend::new(1_000);

    // The job runs on the server.
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_workers::register_executors(&mut registry, &deps);
    ou_domain_incidents::register_executors(&mut registry, &deps);
    let spec = find_job_spec(JOB, false).ok_or("the job is in the catalog")?;
    assert!(registry.runs(spec), "{JOB} runs on the server");

    assert_eq!(sweep_at(&deps, &twilio, &cache, now).await?, 2);
    let when = format_instant(starts, "Europe/Berlin", false);
    let emails = mailbox.take();
    let subjects: Vec<(&str, &str)> = emails
        .iter()
        .map(|(to, subject, _)| (to.as_str(), subject.as_str()))
        .collect();
    assert_eq!(
        subjects,
        vec![
            ("bob@acme.test", "On-call in 1 hour: Primary"),
            ("dan@acme.test", "On-call in 1 hour: Backup"),
        ]
    );
    let body_of = |to: &str| {
        emails
            .iter()
            .find(|(address, _, _)| address == to)
            .map(|(_, _, body)| body.clone())
            .unwrap_or_default()
    };
    let bob_body = body_of("bob@acme.test");
    assert!(
        bob_body.contains("Your on-call shift on Primary starts in 1 hour"),
        "{bob_body}"
    );
    assert!(bob_body.contains(&when), "{bob_body}");
    assert!(bob_body.contains("Payments"), "{bob_body}");
    assert!(bob_body.contains("Get Cover"), "{bob_body}");
    let dan_body = body_of("dan@acme.test");
    assert!(dan_body.contains("you are covering for Eve"), "{dan_body}");
    assert!(dan_body.contains("Search"), "{dan_body}");
    assert!(!dan_body.contains("Get Cover"), "{dan_body}");
    let mut sent_texts = std::mem::take(&mut *texts.lock());
    sent_texts.sort();
    assert_eq!(sent_texts.len(), 2, "{sent_texts:?}");
    assert_eq!(sent_texts[0].0, "+15550100002");
    assert!(
        sent_texts[0].1.contains(&format!(
            "Your on-call shift on Primary for Payments starts in 1 hour ({when})"
        )),
        "{sent_texts:?}"
    );
    assert_eq!(sent_texts[1].0, "+15550100004");
    assert!(
        sent_texts[1].1.contains("(you are covering for Eve)"),
        "{sent_texts:?}"
    );

    // The ledger holds one sent reminder each, for the shift's start and the lead.
    let ledger: Vec<(Uuid, Uuid, DateTime<Utc>, i32, String, bool)> = sqlx::query_as(
        r#"SELECT "userId", "onCallDutyPolicyScheduleId", "shiftStartsAt", "minutesBeforeShift",
                  "kind", "sentAt" IS NOT NULL
           FROM "UserOnCallShiftReminderLog" ORDER BY "minutesBeforeShift", "kind""#,
    )
    .fetch_all(&pool)
    .await?;
    let mut ledger = ledger;
    ledger.sort();
    let mut expected = vec![
        (bob, primary, starts, 60, "reminder".to_string(), true),
        (dan, backup, starts, 60, "reminder".to_string(), true),
    ];
    expected.sort();
    assert_eq!(ledger, expected);
    assert!(
        cache.get(WATERMARK_KEY).await?.is_some(),
        "the sweep keeps its watermark"
    );

    // The next sweeps remind nobody again: the reminder went out.
    assert_eq!(sweep_at(&deps, &twilio, &cache, now).await?, 0);
    assert_eq!(
        sweep_at(&deps, &twilio, &cache, now + ChronoDuration::minutes(5)).await?,
        0
    );
    assert!(mailbox.take().is_empty());
    assert!(texts.lock().is_empty());
    Ok(())
}

/// A schedule begun at 52 seconds past a minute changes hands at that second ever since.
#[tokio::test]
async fn a_change_tells_only_who_lost_or_got_a_shift_off_the_minute() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project, team) = project_with_team(&pool).await?;
    let ana = ("Ana", "ana@acme.test", "+15550100001");
    let ana = person(&pool, project, team, ana, &[60]).await?;
    let bob = ("Bob", "bob@acme.test", "+15550100002");
    let bob = person(&pool, project, team, bob, &[60]).await?;
    let dan = ("Dan", "dan@acme.test", "+15550100004");
    let dan = person(&pool, project, team, dan, &[60]).await?;

    // Ana's turn ends in an hour, then Bob's starts, and he is reminded of it.
    let now = Utc::now().duration_trunc(ChronoDuration::minutes(1))?;
    let the_minute = now + ChronoDuration::minutes(59);
    let starts = the_minute + ChronoDuration::milliseconds(52_345);
    let begun = starts - ChronoDuration::days(1);
    let primary = schedule(&pool, project, "Primary", begun, &[ana, bob]).await?;
    policy_paging(&pool, project, "Payments", primary).await?;
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(&pool, &mailbox);
    let (twilio, _texts) = start_twilio().await?;
    let cache = LocalCacheBackend::new(1_000);
    let sent = |to: &str, subject: &str| (to.to_owned(), subject.to_owned());
    let nothing: [(String, String); 0] = [];
    assert_eq!(sweep_at(&deps, &twilio, &cache, now).await?, 1);
    assert_eq!(
        mailbox.take_subjects(),
        [sent("bob@acme.test", "On-call in 1 hour: Primary")]
    );

    let reminders = Reminders::new(&deps, &twilio);
    let changed = |at: DateTime<Utc>| {
        let (reminders, mailbox) = (&reminders, &mailbox);
        async move {
            let people = [bob, dan];
            let stats = propagate_shift_config_change(
                &reminders.deps(None),
                &[primary],
                Some(project),
                &people,
                at,
            )
            .await;
            assert_eq!((stats.errors, stats.skipped_reason), (0, None), "{stats:?}");
            // Somebody told by one method may still be told by another.
            notices_on_their_way::finish().await;
            mailbox.take_subjects()
        }
    };
    let minutes = |minutes: i64| now + ChronoDuration::minutes(minutes);

    // Something else about the schedule changes: the shift is Bob's as before, and he knows of
    // it. So does he half a minute before it starts, within the minute that it starts in.
    assert_eq!(changed(minutes(1)).await, nothing);
    let just_before = the_minute + ChronoDuration::seconds(30);
    assert_eq!(changed(just_before).await, nothing);

    // Dan takes the shift over: each of the two hears of it, once.
    covered_by(&pool, project, (bob, dan), (now, minutes(2 * 24 * 60))).await?;
    assert_eq!(
        changed(minutes(10)).await,
        [
            sent(
                "bob@acme.test",
                "Your on-call shift on Primary is now covered by Dan"
            ),
            sent("dan@acme.test", "Heads up: on-call in 50 minutes: Primary"),
        ]
    );
    assert_eq!(changed(minutes(11)).await, nothing);

    // Bob is not away after all: the shift is his again, and both hear of that.
    exec(
        &pool,
        r#"DELETE FROM "OnCallDutyPolicyUserOverride" WHERE "projectId" = $1"#,
        &[project],
    )
    .await?;
    assert_eq!(
        changed(minutes(20)).await,
        [
            sent("bob@acme.test", "Heads up: on-call in 40 minutes: Primary"),
            sent(
                "dan@acme.test",
                "Your on-call shift on Primary is now covered by Bob"
            ),
        ]
    );
    assert_eq!(changed(minutes(21)).await, nothing);
    Ok(())
}

/// Bob's turn on Primary and on Secondary starts in an hour, and Dan covers it on Secondary alone:
/// each is reminded of the schedule on which they are on call (#16273).
#[tokio::test]
async fn a_shift_covered_on_one_schedule_is_reminded_of_there_to_whoever_covers() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project, team) = project_with_team(&pool).await?;
    let ana = ("Ana", "ana@acme.test", "+15550100001");
    let ana = person(&pool, project, team, ana, &[]).await?;
    let bob = ("Bob", "bob@acme.test", "+15550100002");
    let bob = person(&pool, project, team, bob, &[60]).await?;
    let dan = ("Dan", "dan@acme.test", "+15550100004");
    let dan = person(&pool, project, team, dan, &[60]).await?;
    let now = Utc::now().duration_trunc(ChronoDuration::minutes(1))?;
    let starts = now + ChronoDuration::hours(1);
    let begun = starts - ChronoDuration::days(1);
    let primary = schedule(&pool, project, "Primary", begun, &[ana, bob]).await?;
    let secondary = schedule(&pool, project, "Secondary", begun, &[ana, bob]).await?;
    for (policy, pages) in [
        ("Payments", primary),
        ("Search", secondary),
        ("Billing", secondary),
    ] {
        policy_paging(&pool, project, policy, pages).await?;
    }
    let the_day = (starts, starts + ChronoDuration::days(1));
    covered_on(&pool, project, Some(secondary), (bob, dan), the_day).await?;

    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(&pool, &mailbox);
    let (twilio, _texts) = start_twilio().await?;
    let cache = LocalCacheBackend::new(1_000);
    assert_eq!(sweep_at(&deps, &twilio, &cache, now).await?, 2);
    let emails = mailbox.take();
    let sent: Vec<(&str, &str)> = emails
        .iter()
        .map(|(to, subject, _)| (to.as_str(), subject.as_str()))
        .collect();
    assert_eq!(
        sent,
        [
            ("bob@acme.test", "On-call in 1 hour: Primary"),
            ("dan@acme.test", "On-call in 1 hour: Secondary"),
        ]
    );
    // Each names the policies that page them, and only whoever has their own turn needs cover: on
    // the page of the schedule it is on.
    let (_, _, bobs) = &emails[0];
    assert!(
        bobs.contains("Payments") && !bobs.contains("Search"),
        "{bobs}"
    );
    assert!(
        bobs.contains(&format!(
            "/dashboard/{project}/on-call-duty/schedules/{primary}/overrides?coverStartsAt"
        )),
        "{bobs}"
    );
    let (_, _, dans) = &emails[1];
    for says in ["you are covering for Bob", "Search", "Billing"] {
        assert!(dans.contains(says), "{says}: {dans}");
    }
    assert!(!dans.contains("Get Cover"), "{dans}");
    Ok(())
}
