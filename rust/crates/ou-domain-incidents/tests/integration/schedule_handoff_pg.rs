//! `OnCallDutySchedule:RefreshHandoffTime` as the server runs it, on a schedule, policies and
//! people seeded the way the product writes them: each hand-off tells whoever is no longer
//! on call, on call now and next, once for each policy that pages the schedule, through each
//! person's own notification settings (the email they get, the text sent to Twilio), keeps
//! each rule's time logs, and tells each policy's feed and channels - and an unchanged roster
//! tells nobody.

use async_trait::async_trait;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{Request, StatusCode, Uri};
use axum::response::IntoResponse;
use axum::{Json, Router};
use chrono::{DateTime, Duration as ChronoDuration, DurationRound, Months, Utc};
use http_body_util::BodyExt;
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::workspace_messaging::{
    WorkspaceAccount, WorkspaceEventType, WorkspaceMessage, WorkspaceMessaging, WorkspaceType,
    WorkspaceUpdateKind,
};
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::node_dates::{dates_in_timezones, prefers_twelve_hour};
use ou_domain_incidents::pg::PgOnCallStore;
use ou_domain_incidents::policy_runs::chat_people::PolicyChannels;
use ou_domain_incidents::policy_runs::schedule_handoff::{
    HandoffDeps, EVENT_NEXT_ON_CALL_ROSTER, EVENT_NO_LONGER_ON_CALL_ROSTER, EVENT_ON_CALL_ROSTER,
};
use ou_domain_incidents::policy_runs::schedule_roster;
use ou_domain_incidents::policy_runs::schedule_roster::run_refresh_handoff_time;
use ou_model_hooks::feed::{GREEN_500, RED_500, YELLOW_500};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::slack::SlackClient;
use ou_notifications::workspace_user_groups::WorkspaceUserGroupSync;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::notices_on_their_way;
use ou_workers::user_notifications::{ChannelDispatcher, UserNotificationService};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const JOB: &str = "OnCallDutySchedule:RefreshHandoffTime";

/// The emails the hand-offs sent, as the mail server would have received them.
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

/// A Twilio that takes every text it is sent: what it was sent, as (to, body).
async fn start_twilio() -> TestResult<(String, Arc<Mutex<Vec<(String, String)>>>)> {
    let texts: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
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

fn env() -> EnvSource {
    EnvSource::from_pairs([
        ("HTTP_PROTOCOL", "https"),
        ("HOST", "app.example.com"),
        ("GLOBAL_TWILIO_ACCOUNT_SID", "AChandoff"),
        ("GLOBAL_TWILIO_AUTH_TOKEN", "handoff-token"),
        ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+15550009999"),
    ])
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
    .with_env(Arc::new(env()))
    .with_mail_service(mail)
}

/// Runs the job as the server's registry resolves it, until all are told.
async fn run_from_the_registry(deps: &ExecutorDeps) -> TestResult<u64> {
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_workers::register_executors(&mut registry, deps);
    ou_domain_incidents::register_executors(&mut registry, deps);
    let spec = find_job_spec(JOB, false).ok_or("the job is in the catalog")?;
    assert!(registry.runs(spec), "{JOB} runs on the server");
    let ctx = WorkerJobContext::new(JOB, spec.queue, json!({}), JobDeadline::none());
    let ran = registry.resolve(spec).execute(spec, &ctx).await?;
    notices_on_their_way::finish().await;
    Ok(ran.records_processed)
}

/// Runs the job's work at `now`, texting through `twilio`, until all are told.
async fn run_at(deps: &ExecutorDeps, twilio: &str, now: DateTime<Utc>) -> TestResult<u64> {
    let store = PgOnCallStore::new(deps.pool.clone(), String::new(), None);
    let notifications = UserNotificationService::new(
        ChannelDispatcher::from_executor_deps(deps).with_twilio_base_url(twilio),
    );
    let public_base_url = deps.public_base_url();
    let handoff = HandoffDeps {
        pool: &deps.pool,
        oncall_store: &store,
        notifications: &notifications,
        public_base_url: &public_base_url,
        locks: &Semaphore::in_process(),
        channels: &PolicyChannels::from_executor_deps(deps),
        user_groups: deps.workspace_user_groups.as_ref(),
    };
    let handed_over = run_refresh_handoff_time(&handoff, now, &|| false).await?;
    notices_on_their_way::finish().await;
    Ok(handed_over)
}

async fn exec(pool: &PgPool, sql: &'static str, ids: &[Uuid]) -> TestResult {
    let mut query = sqlx::query(sql);
    for id in ids {
        query = query.bind(*id);
    }
    query.execute(pool).await?;
    Ok(())
}

/// A person of the project: their account, email, phone and the notification settings of
/// the three hand-off events, as (email, text) each.
async fn person(
    pool: &PgPool,
    project: Uuid,
    team: Uuid,
    (name, email, phone): (&str, &str, &str),
    accepted_invitation: bool,
    settings: [(&str, bool, bool); 3],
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
           VALUES ($1, $2, $3, $4, $5, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team)
    .bind(user)
    .bind(accepted_invitation)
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
        r#"INSERT INTO "UserSMS" ("_id", "projectId", "userId", "phone", "isVerified",
                                 "verificationCode", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, '000000', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(user)
    .bind(phone)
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
    for (event_type, by_email, by_text) in settings {
        sqlx::query(
            r#"INSERT INTO "UserNotificationSetting" ("_id", "projectId", "userId", "eventType",
                                                     "alertByEmail", "alertBySMS",
                                                     "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, $5, $6, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(user)
        .bind(event_type)
        .bind(by_email)
        .bind(by_text)
        .execute(pool)
        .await?;
    }
    Ok(user)
}

/// A rule of `policy`, `order`th.
async fn rule(
    pool: &PgPool,
    project: Uuid,
    policy: Uuid,
    name: &str,
    order: i32,
) -> TestResult<Uuid> {
    let rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "projectId", "onCallDutyPolicyId",
                   "name", "order", "escalateAfterInMinutes", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, 10, 1, NOW(), NOW())"#,
    )
    .bind(rule)
    .bind(project)
    .bind(policy)
    .bind(name)
    .bind(order)
    .execute(pool)
    .await?;
    Ok(rule)
}

/// `rule` of `policy` pages `schedule`: whoever is on call, or the next in its rotation.
async fn pages_schedule(
    pool: &PgPool,
    project: Uuid,
    policy: Uuid,
    rule: Uuid,
    schedule: Uuid,
    next_in_rotation: bool,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleSchedule" ("_id", "projectId",
                   "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                   "onCallDutyPolicyScheduleId", "pageNextInRotation", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, $6, 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(policy)
    .bind(rule)
    .bind(schedule)
    .bind(next_in_rotation)
    .execute(pool)
    .await?;
    Ok(())
}

/// The time logs of `user`: (policy, rule, open) each, sorted.
async fn time_logs(pool: &PgPool, user: Uuid) -> TestResult<Vec<(Uuid, Uuid, bool)>> {
    let mut logs: Vec<(Uuid, Uuid, bool)> = sqlx::query_as(
        r#"SELECT "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "endsAt" IS NULL
           FROM "OnCallDutyPolicyTimeLog" WHERE "userId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(user)
    .fetch_all(pool)
    .await?;
    logs.sort();
    Ok(logs)
}

fn sorted<T: Ord>(mut items: Vec<T>) -> Vec<T> {
    items.sort();
    items
}

/// What [`seed`] made.
struct Seeded {
    project: Uuid,
    schedule: Uuid,
    started: DateTime<Utc>,
    ana: Uuid,
    bob: Uuid,
    ivy: Uuid,
    payments: Uuid,
    search: Uuid,
    escalate: Uuid,
    first_line: Uuid,
    search_line: Uuid,
}

/// The product as it stores itself: a project that can send email and texts, three people
/// of a daily rotation that started two hours ago (Ana on call, Bob next, Ivy invited but
/// not joined), and two policies that page the schedule.
async fn seed(pool: &PgPool) -> TestResult<Seeded> {
    exec(pool, r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version") VALUES ($1, NOW(), NOW(), 1) ON CONFLICT ("_id") DO NOTHING"#, &[Uuid::nil()]).await?;
    exec(pool, r#"UPDATE "GlobalConfig" SET "emailServerType" = 'Custom SMTP', "smtpHost" = 'smtp.test.local', "smtpPort" = 587, "smtpFromEmail" = 'alerts@oneuptime.com', "smtpFromName" = 'OneUptime' WHERE "_id" = $1"#, &[Uuid::nil()]).await?;

    let (project, team, schedule) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    exec(pool, r#"INSERT INTO "Project" ("_id", "name", "slug", "enableSmsNotifications", "createdAt", "updatedAt", "version") VALUES ($1, 'Acme', 'acme-' || $1::text, TRUE, NOW(), NOW(), 1)"#, &[project]).await?;
    exec(pool, r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'Responders', 'responders-' || $1::text, NOW(), NOW(), 1)"#, &[team, project]).await?;

    // Ana hears of each hand-off by email. Bob hears he is on call by text only, and that he
    // is next by email. Ivy was invited and has not joined: nothing pages her, so nothing
    // tells her either, whatever her settings say.
    let every_event = |by_email: bool, by_text: bool| {
        [
            (EVENT_ON_CALL_ROSTER, by_email, by_text),
            (EVENT_NEXT_ON_CALL_ROSTER, by_email, by_text),
            (EVENT_NO_LONGER_ON_CALL_ROSTER, by_email, by_text),
        ]
    };
    let ana = person(
        pool,
        project,
        team,
        ("Ana", "ana@acme.test", "+15550100001"),
        true,
        every_event(true, false),
    )
    .await?;
    let bob = person(
        pool,
        project,
        team,
        ("Bob", "bob@acme.test", "+15550100002"),
        true,
        [
            (EVENT_ON_CALL_ROSTER, false, true),
            (EVENT_NEXT_ON_CALL_ROSTER, true, false),
            (EVENT_NO_LONGER_ON_CALL_ROSTER, true, false),
        ],
    )
    .await?;
    let ivy = person(
        pool,
        project,
        team,
        ("Ivy", "ivy@acme.test", "+15550100003"),
        false,
        every_event(true, true),
    )
    .await?;

    // Schedule Primary: one layer, a daily rotation of Ana, Bob and Ivy that started two
    // hours ago - Ana is on call, Bob is next.
    let started =
        (Utc::now() - ChronoDuration::hours(2)).duration_trunc(ChronoDuration::minutes(1))?;
    exec(pool, r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "timezone", "version", "createdByActorType", "createdAt", "updatedAt") VALUES ($1, $2, 'Primary', 'primary-' || $1::text, 'UTC', 1, 'User', NOW(), NOW())"#, &[schedule, project]).await?;
    let layer = Uuid::new_v4();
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
    for (order, user) in [(1, ana), (2, bob), (3, ivy)] {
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

    // Payments pages whoever is on call from two of its rules, and the next in the rotation
    // from a third. Search pages whoever is on call, and names Ana on another rule.
    let (payments, search) = (Uuid::new_v4(), Uuid::new_v4());
    for (policy, name) in [(payments, "Payments"), (search, "Search")] {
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
    }
    let escalate = rule(pool, project, payments, "Escalate", 2).await?;
    let first_line = rule(pool, project, payments, "First line", 1).await?;
    let backup = rule(pool, project, payments, "Backup", 3).await?;
    pages_schedule(pool, project, payments, escalate, schedule, false).await?;
    pages_schedule(pool, project, payments, first_line, schedule, false).await?;
    pages_schedule(pool, project, payments, backup, schedule, true).await?;
    let search_line = rule(pool, project, search, "Search line", 1).await?;
    let search_named = rule(pool, project, search, "Search named", 2).await?;
    pages_schedule(pool, project, search, search_line, schedule, false).await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleUser" ("_id", "projectId", "onCallDutyPolicyId",
               "onCallDutyPolicyEscalationRuleId", "userId", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(search)
    .bind(search_named)
    .bind(ana)
    .execute(pool)
    .await?;

    Ok(Seeded {
        project,
        schedule,
        started,
        ana,
        bob,
        ivy,
        payments,
        search,
        escalate,
        first_line,
        search_line,
    })
}

#[tokio::test]
async fn a_hand_off_tells_each_person_once_per_policy_through_their_settings_and_keeps_each_rules_time_logs(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool;
    let Seeded {
        project,
        schedule,
        started,
        ana,
        bob,
        ivy,
        payments,
        search,
        escalate,
        first_line,
        search_line,
    } = seed(pool).await?;

    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(pool, &mailbox);
    let (twilio, texts) = start_twilio().await?;
    let link = |policy: Uuid| {
        format!("https://app.example.com/dashboard/{project}/on-call-duty/policies/{policy}")
    };
    // A Slack user group follows the schedule, next looked at in ten minutes.
    let user_group = Uuid::new_v4();
    exec(
        pool,
        r#"INSERT INTO "WorkspaceUserGroup" ("_id", "projectId", "workspaceType", "workspaceGroupId",
               "nextSyncAt", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Slack', 'S0PAY', NOW() + INTERVAL '10 minutes', NOW(), NOW(), 1)"#,
        &[user_group, project],
    )
    .await?;
    exec(
        pool,
        r#"INSERT INTO "WorkspaceUserGroupOnCallDutyPolicySchedule" ("workspaceUserGroupId", "onCallDutyPolicyScheduleId")
           VALUES ($1, $2)"#,
        &[user_group, schedule],
    )
    .await?;

    // 1. The schedule's first roster: Ana is told she is on call and Bob that he is next,
    //    once for each policy, by email - Payments' naming both its rules that page her.
    run_from_the_registry(&deps).await?;
    // Somebody else is on call: the user group that follows the schedule is due now
    // (Node's requestSyncForSchedules).
    let due: bool = sqlx::query_scalar(
        r#"SELECT "nextSyncAt" <= NOW() FROM "WorkspaceUserGroup" WHERE "_id" = $1"#,
    )
    .bind(user_group)
    .fetch_one(pool)
    .await?;
    assert!(
        due,
        "a hand-off makes the user groups that follow the schedule due"
    );
    let sent = mailbox.take();
    let subjects: Vec<(String, String)> = sent
        .iter()
        .map(|(to, subject, _)| (to.clone(), subject.clone()))
        .collect();
    assert_eq!(
        subjects,
        vec![
            (
                "ana@acme.test".to_string(),
                "You are now on-call for Payments".to_string()
            ),
            (
                "ana@acme.test".to_string(),
                "You are now on-call for Search".to_string()
            ),
            (
                "bob@acme.test".to_string(),
                "You are next on-call for Payments".to_string()
            ),
            (
                "bob@acme.test".to_string(),
                "You are next on-call for Search".to_string()
            ),
        ]
    );
    let now_on_call = &sent[0].2;
    for said in [
        "First line and Escalate",
        "1 and 2",
        "You are now on-call for the policy Payments because you are now on the roster for schedule Primary.",
        link(payments).as_str(),
    ] {
        assert!(now_on_call.contains(said), "{said:?} in {now_on_call}");
    }
    // In her zone, on her clock.
    let starts =
        dates_in_timezones(started, &["Europe/Berlin"], prefers_twelve_hour(None)).join("<br/>");
    assert!(now_on_call.contains(&starts), "{starts:?} in {now_on_call}");
    let next_on_call = &sent[2].2;
    // Get Cover opens the Overrides of the schedule his shift is on, filled with it (#16273) -
    // its link as the email holds it, escaped as the template escapes every link.
    let iso = |at: DateTime<Utc>| {
        at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            .replace(':', "%3A")
    };
    let cover = format!(
        "https://app.example.com/dashboard/{project}/on-call-duty/schedules/{schedule}/overrides?coverStartsAt&#x3D;{}&amp;coverEndsAt&#x3D;{}",
        iso(started + ChronoDuration::days(1)),
        iso(started + ChronoDuration::days(2)),
    );
    assert!(next_on_call.contains("Get Cover"), "{next_on_call}");
    assert!(next_on_call.contains(&cover), "{cover:?} in {next_on_call}");
    assert!(texts.lock().is_empty(), "nobody chose texts for these");
    // Ana is on call for each rule of each policy that pages her through the schedule: never
    // for the rule that pages the next in the rotation.
    assert_eq!(
        time_logs(pool, ana).await?,
        sorted(vec![
            (payments, escalate, true),
            (payments, first_line, true),
            (search, search_line, true),
        ])
    );
    assert!(time_logs(pool, bob).await?.is_empty());

    // 2. The same roster a minute later is nobody's news.
    run_at(&deps, &twilio, Utc::now() + ChronoDuration::minutes(1)).await?;
    assert!(mailbox.take().is_empty());
    assert!(texts.lock().is_empty());

    // 3. The hand-off a day on: Bob is on call, Ivy next.
    let handoff = started + ChronoDuration::days(1);
    run_at(&deps, &twilio, handoff + ChronoDuration::minutes(1)).await?;
    // Ana hears her shift ended for Payments - not for Search, which still pages her by
    // name. Bob is told by text, as his settings ask, once for each policy. Ivy is told
    // nothing: she has not joined.
    let sent = mailbox.take();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let (to, subject, body) = &sent[0];
    assert_eq!(to, "ana@acme.test");
    assert_eq!(subject, "You are no longer on-call for Payments");
    assert!(
        body.contains("Your on-call roster on schedule Primary just ended."),
        "{body}"
    );
    let ended =
        dates_in_timezones(handoff, &["Europe/Berlin"], prefers_twelve_hour(None)).join("<br/>");
    assert!(body.contains(&ended), "{ended:?} in {body}");
    assert_eq!(
        sorted(texts.lock().clone()),
        vec![
            (
                "+15550100002".to_string(),
                "You are now on-call for Payments because you are now on the roster for schedule Primary.".to_string()
            ),
            (
                "+15550100002".to_string(),
                "You are now on-call for Search because you are now on the roster for schedule Primary.".to_string()
            ),
        ]
        .into_iter()
        .map(|(to, body)| (to, ou_notifications::telephony_config::build_notification_sms(&body)))
        .collect::<Vec<_>>()
    );
    // Ana's time logs ended, Bob's started; Ivy is logged nowhere.
    assert_eq!(
        time_logs(pool, ana).await?,
        sorted(vec![
            (payments, escalate, false),
            (payments, first_line, false),
            (search, search_line, false),
        ])
    );
    assert_eq!(
        time_logs(pool, bob).await?,
        sorted(vec![
            (payments, escalate, true),
            (payments, first_line, true),
            (search, search_line, true),
        ])
    );
    assert!(time_logs(pool, ivy).await?.is_empty());
    let (current, next): (Option<Uuid>, Option<Uuid>) = sqlx::query_as(
        r#"SELECT "currentUserIdOnRoster", "nextUserIdOnRoster" FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
    )
    .bind(schedule)
    .fetch_one(pool)
    .await?;
    assert_eq!((current, next), (Some(bob), Some(ivy)));
    Ok(())
}

/// Ana is on call for three months, of which a month and a half are over. The roster names the
/// whole of it, and a day later finds it as it was: nobody is told again, and nothing is written.
#[tokio::test]
async fn the_roster_of_a_turn_of_three_months_is_written_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let seeded = seed(&pool).await?;
    let began = seeded.started - ChronoDuration::days(45);
    let three_months = json!({"_type": "Recurring", "value": {"intervalType": "Month", "intervalCount": {"_type": "PositiveNumber", "value": 3}}});
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyScheduleLayer"
           SET "startsAt" = $2, "handOffTime" = $2, "rotation" = $3
           WHERE "onCallDutyPolicyScheduleId" = $1"#,
    )
    .bind(seeded.schedule)
    .bind(began)
    .bind(three_months)
    .execute(&pool)
    .await?;
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(&pool, &mailbox);
    let (twilio, _texts) = start_twilio().await?;
    let public_base_url = deps.public_base_url();
    let handoff = HandoffDeps {
        pool: &pool,
        oncall_store: &PgOnCallStore::new(pool.clone(), String::new(), None),
        notifications: &UserNotificationService::new(
            ChannelDispatcher::from_executor_deps(&deps).with_twilio_base_url(&twilio),
        ),
        public_base_url: &public_base_url,
        locks: &Semaphore::in_process(),
        channels: &PolicyChannels::from_executor_deps(&deps),
        user_groups: None,
    };
    let roster = || async {
        sqlx::query_as::<_, (Option<Uuid>, Vec<Option<DateTime<Utc>>>, i32)>(
            r#"SELECT "currentUserIdOnRoster",
                      ARRAY["rosterStartAt", "rosterHandoffAt", "rosterNextStartAt", "rosterNextHandoffAt"],
                      "version"
               FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
        )
        .bind(seeded.schedule)
        .fetch_one(&pool)
        .await
    };

    let read = |now| schedule_roster::refresh_one_schedule_roster(&handoff, seeded.schedule, now);
    let now = Utc::now();
    assert_eq!(read(now).await?, schedule_roster::RosterRefresh::Changed);
    notices_on_their_way::finish().await;
    assert!(!mailbox.take().is_empty());
    let three_months_after = |at: DateTime<Utc>| at.checked_add_months(Months::new(3));
    let ends = three_months_after(began).ok_or("no such day")?;
    let written = roster().await?;
    assert_eq!(written.0, Some(seeded.ana));
    assert_eq!(
        written.1,
        [
            Some(began),
            Some(ends),
            Some(ends),
            three_months_after(ends)
        ]
    );

    let tomorrow = now + ChronoDuration::days(1);
    assert_eq!(
        read(tomorrow).await?,
        schedule_roster::RosterRefresh::Unchanged
    );
    notices_on_their_way::finish().await;
    assert!(mailbox.take().is_empty());
    assert_eq!(roster().await?, written);
    Ok(())
}

/// A change to a schedule's layers made through the API is told once it has been quiet
/// (`rosterRefreshDueAt`): not while it waits, and then once - its people told as a
/// hand-off tells them - after which it is let go.
#[tokio::test]
async fn a_layer_change_made_through_the_api_is_told_once_it_is_quiet_then_let_go() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool;
    let seeded = seed(pool).await?;
    let mailbox = Arc::new(Mailbox::default());
    let deps = deps(pool, &mailbox);
    let hold = |at: DateTime<Utc>| async move {
        sqlx::query(
            r#"UPDATE "OnCallDutyPolicySchedule" SET "rosterRefreshDueAt" = $2 WHERE "_id" = $1"#,
        )
        .bind(seeded.schedule)
        .bind(at)
        .execute(pool)
        .await
    };
    let waiting = || async {
        sqlx::query_as::<_, (bool, Option<Uuid>)>(
            r#"SELECT "rosterRefreshDueAt" IS NOT NULL, "currentUserIdOnRoster" FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
        )
        .bind(seeded.schedule)
        .fetch_one(pool)
        .await
    };

    // Still quiet: nothing is told yet.
    hold(Utc::now() + ChronoDuration::seconds(30)).await?;
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_workers::register_executors(&mut registry, &deps);
    ou_domain_incidents::register_executors(&mut registry, &deps);
    let job = "OnCallDutySchedule:TellLayerChanges";
    let spec = find_job_spec(job, false).ok_or("the job is in the catalog")?;
    assert!(registry.runs(spec), "{job} runs on the server");
    let run = || async {
        let ctx = WorkerJobContext::new(job, spec.queue, json!({}), JobDeadline::none());
        let ran = registry.resolve(spec).execute(spec, &ctx).await;
        notices_on_their_way::finish().await;
        ran
    };
    assert_eq!(run().await?.records_processed, 0);
    assert!(mailbox.take().is_empty());
    assert_eq!(waiting().await?, (true, None));

    // Quiet for long enough: Ana is told she is on call and Bob that he is next, once for
    // each policy, and the change is let go.
    hold(Utc::now() - ChronoDuration::seconds(1)).await?;
    assert_eq!(run().await?.records_processed, 1);
    let subjects: Vec<(String, String)> = mailbox
        .take()
        .into_iter()
        .map(|(to, subject, _)| (to, subject))
        .collect();
    assert_eq!(
        subjects,
        vec![
            (
                "ana@acme.test".to_string(),
                "You are now on-call for Payments".to_string()
            ),
            (
                "ana@acme.test".to_string(),
                "You are now on-call for Search".to_string()
            ),
            (
                "bob@acme.test".to_string(),
                "You are next on-call for Payments".to_string()
            ),
            (
                "bob@acme.test".to_string(),
                "You are next on-call for Search".to_string()
            ),
        ]
    );
    assert_eq!(waiting().await?, (false, Some(seeded.ana)));
    assert_eq!(run().await?.records_processed, 0);
    assert!(mailbox.take().is_empty());
    Ok(())
}

/// The entries of `policy`'s feed, oldest first, as (event, color, who it is about, text).
async fn feed(
    pool: &PgPool,
    policy: Uuid,
) -> TestResult<Vec<(String, String, Option<Uuid>, String)>> {
    Ok(sqlx::query_as(
        r#"SELECT "onCallDutyPolicyFeedEventType", "displayColor", "userId", "feedInfoInMarkdown"
           FROM "OnCallDutyPolicyFeed" WHERE "onCallDutyPolicyId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC"#,
    )
    .bind(policy)
    .fetch_all(pool)
    .await?)
}

/// What one channel's words are for, and what they are in Slack and in Mattermost.
pub(crate) type Said = (
    Vec<WorkspaceUpdateKind>,
    Option<Vec<WorkspaceUpdateKind>>,
    Option<Vec<WorkspaceUpdateKind>>,
    Option<bool>,
    String,
    String,
);

/// What `messages` said of `policy`, in order.
pub(crate) fn said_of(messages: &[WorkspaceMessage], policy: Uuid) -> Vec<Said> {
    messages
        .iter()
        .filter(|message| message.record.id == policy.to_string())
        .map(|message| {
            assert_eq!(
                message.record.event_type,
                WorkspaceEventType::OnCallDutyPolicy
            );
            let words = |workspace: WorkspaceType| {
                message
                    .markdown_by_workspace_type
                    .iter()
                    .find(|(of, _)| *of == workspace)
                    .map(|(_, words)| words.clone())
                    .unwrap_or_default()
            };
            (
                message.update_kinds.clone().unwrap_or_default(),
                message.also_wanted_update_kinds.clone(),
                message.not_wanted_update_kinds.clone(),
                message.mentioning,
                words(WorkspaceType::Slack),
                words(WorkspaceType::Mattermost),
            )
        })
        .collect()
}

/// Each hand-off is one entry in the feed of each policy that pages the schedule, and one line
/// in each of its channels, in the words the channel's rules chose - whoever comes on call
/// mentioned where a rule asks for it. A turn of somebody nothing pages is the gap it is, and
/// says why.
#[tokio::test]
async fn each_policys_feed_and_channels_are_told_a_hand_off_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool;
    let seeded = seed(pool).await?;
    let (ana, bob, ivy, payments) = (seeded.ana, seeded.bob, seeded.ivy, seeded.payments);
    exec(
        pool,
        r#"UPDATE "TeamMember" SET "inviteeName" = 'Ivy Doe' WHERE "userId" = $1"#,
        &[ivy],
    )
    .await?;
    // The schedule's hand-offs are set in Berlin; Payments pages another schedule too, so its
    // lines say which one changed hands.
    exec(
        pool,
        r#"UPDATE "OnCallDutyPolicySchedule" SET "timezone" = 'Europe/Berlin' WHERE "_id" = $1"#,
        &[seeded.schedule],
    )
    .await?;
    let other = Uuid::new_v4();
    exec(pool, r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "timezone", "version", "createdByActorType", "rosterHandoffAt", "createdAt", "updatedAt") VALUES ($1, $2, 'Secondary', 'secondary-' || $1::text, 'UTC', 1, 'User', NOW() + INTERVAL '300 days', NOW(), NOW())"#, &[other, seeded.project]).await?;
    pages_schedule(
        pool,
        seeded.project,
        payments,
        seeded.escalate,
        other,
        false,
    )
    .await?;

    let in_slack = |user: Uuid, id: &str, name: &str| {
        let account = WorkspaceAccount {
            id: id.to_string(),
            name: Some(name.to_string()),
            connected_as: None,
        };
        (user.to_string(), WorkspaceType::Slack, account)
    };
    let channels = Arc::new(RecordedChannels::connected_to(
        vec![WorkspaceType::Slack, WorkspaceType::Mattermost],
        vec![
            in_slack(ana, "U0ANA", "ana.lee"),
            in_slack(bob, "U0BOB", "bobby"),
        ],
    ));
    let deps = deps(pool, &Arc::new(Mailbox::default()))
        .with_workspace_messaging(Arc::clone(&channels) as Arc<dyn WorkspaceMessaging>);
    let (twilio, _texts) = start_twilio().await?;
    let base = format!("https://app.example.com/dashboard/{}", seeded.project);
    let policy = format!("[Payments]({base}/on-call-duty/policies/{payments}) (Primary)");
    let search = format!("[Search]({base}/on-call-duty/policies/{})", seeded.search);
    let person = |name: &str, user: Uuid| format!("[{name}]({base}/users/{user})");
    let (ana_named, bob_named) = (person("Ana", ana), person("Bob", bob));
    // A moment as Slack is handed it, as Mattermost reads it, and as the feed writes it.
    let token = |at: DateTime<Utc>| {
        let at = at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        format!("{{{{DATE({at}, SHORT)}}}} at {{{{TIME({at})}}}}")
    };
    // Around New Year the words name the year of `at` when the message is of another one.
    let words = |at: DateTime<Utc>, said_at: DateTime<Utc>| {
        ou_notifications::workspace_message_time::date_and_time_in_zone(
            at,
            Some("Europe/Berlin"),
            said_at,
        )
        .into_string()
    };
    let in_feed = |at: DateTime<Utc>| dates_in_timezones(at, &["Europe/Berlin"], true).join("");
    let day = |days: i64| seeded.started + ChronoDuration::days(days);
    let (now_kind, next_kind) = (
        WorkspaceUpdateKind::OnCallNow,
        WorkspaceUpdateKind::OnCallNext,
    );

    // 1. Ana is on call, Bob next: each policy's feed says so once, about Ana.
    let said_at = seeded.started + ChronoDuration::hours(2);
    run_at(&deps, &twilio, said_at).await?;
    let line = |policy: &str| {
        format!(
            "📞 **{ana_named}** is now on call for {policy} until {}, then **{bob_named}**.",
            in_feed(day(1))
        )
    };
    let on_call = |policy: &str| {
        (
            "RosterHandoff".to_string(),
            GREEN_500.to_string(),
            Some(ana),
            line(policy),
        )
    };
    assert_eq!(feed(pool, payments).await?, vec![on_call(&policy)]);
    assert_eq!(feed(pool, seeded.search).await?, vec![on_call(&search)]);
    // And its channels: who is on call and then next, who is on call alone, who is next alone,
    // each where the rules want it said so; the first two with Ana mentioned, for the rules
    // that mention who comes on call. Slack calls her by her account and shows each reader the
    // time in their zone; Mattermost, where she has none, by her name, in the schedule's.
    let posted = channels.take();
    let both = |ana_is: &str| {
        format!(
            "📞 {ana_is} is now on call for {policy} until {}, then @bobby.",
            token(day(1))
        )
    };
    let both_there = format!(
        "📞 {ana_named} is now on call for {policy} until {}, then {bob_named}.",
        words(day(1), said_at)
    );
    let alone = |ana_is: &str| {
        format!(
            "📞 {ana_is} is now on call for {policy} until {}.",
            token(day(1))
        )
    };
    let alone_there = format!(
        "📞 {ana_named} is now on call for {policy} until {}.",
        words(day(1), said_at)
    );
    let (mentioned, named) = ("<@U0ANA>", "@ana.lee");
    let expected: Vec<Said> = vec![
        (
            vec![now_kind],
            Some(vec![next_kind]),
            None,
            Some(true),
            both(mentioned),
            both_there.clone(),
        ),
        (
            vec![now_kind],
            Some(vec![next_kind]),
            None,
            Some(false),
            both(named),
            both_there,
        ),
        (
            vec![now_kind],
            None,
            Some(vec![next_kind]),
            Some(true),
            alone(mentioned),
            alone_there.clone(),
        ),
        (
            vec![now_kind],
            None,
            Some(vec![next_kind]),
            Some(false),
            alone(named),
            alone_there,
        ),
        (
            vec![next_kind],
            None,
            Some(vec![now_kind]),
            None,
            format!(
                "➡️ @bobby is next on call for {policy}, from {}.",
                token(day(1))
            ),
            format!(
                "➡️ {bob_named} is next on call for {policy}, from {}.",
                words(day(1), said_at)
            ),
        ),
    ];
    assert_eq!(said_of(&posted, payments), expected);
    assert_eq!(said_of(&posted, seeded.search).len(), 5);
    let mentions = |message: &WorkspaceMessage| {
        message
            .mentions_by_workspace_type
            .iter()
            .flat_map(|(workspace, mentions)| {
                mentions
                    .iter()
                    .map(|mention| {
                        (
                            *workspace,
                            mention.workspace_user_id.clone(),
                            mention.name.clone(),
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    };
    for message in &posted {
        let expected = if message.mentioning == Some(true) {
            vec![(WorkspaceType::Slack, "U0ANA".to_string(), "Ana".to_string())]
        } else {
            Vec::new()
        };
        assert_eq!(mentions(message), expected);
    }

    // 2. The same roster a minute later is nobody's news.
    run_at(&deps, &twilio, seeded.started + ChronoDuration::hours(3)).await?;
    assert_eq!(feed(pool, payments).await?.len(), 1);
    assert!(channels.take().is_empty());

    // 3. Bob takes over, and Ivy, who has not joined, is next: nobody is paged after him.
    run_at(&deps, &twilio, day(1) + ChronoDuration::minutes(1)).await?;
    let entry = feed(pool, payments).await?.pop().ok_or("an entry")?;
    assert_eq!(
        entry,
        (
            "RosterHandoff".to_string(),
            GREEN_500.to_string(),
            Some(bob),
            format!(
                "📞 **{bob_named}** is now on call for {policy} until {}, then nobody: **Ivy Doe** is next but hasn't joined the project yet.",
                in_feed(day(2))
            ),
        )
    );
    let posted = channels.take();
    let next_only = said_of(&posted, payments).pop().ok_or("who is next")?;
    assert_eq!(
        (next_only.0, next_only.4),
        (
            vec![next_kind],
            format!(
                "⚠️ Nobody will be paged for [Payments]({base}/on-call-duty/policies/{payments}) through schedule Primary from {}: **Ivy Doe** is next but hasn't joined the project yet.",
                token(day(2))
            ),
        )
    );

    // 4. Ivy's turn is a gap: the feed says so in red, and the channels that hear of nobody on
    //    call why nobody is paged, and until when. Nobody is mentioned.
    let said_at = day(2) + ChronoDuration::minutes(1);
    run_at(&deps, &twilio, said_at).await?;
    let gap = |ana_is: &str, until: &str| {
        format!("⚠️ Nobody is paged for [Payments]({base}/on-call-duty/policies/{payments}) through schedule Primary until {until}, when {ana_is} takes over: **Ivy Doe** is on call but hasn't joined the project yet.")
    };
    let entry = feed(pool, payments).await?.pop().ok_or("an entry")?;
    assert_eq!(
        entry,
        (
            "CoverageGapStarted".to_string(),
            RED_500.to_string(),
            None,
            gap(&format!("**{ana_named}**"), &in_feed(day(3))),
        )
    );
    let posted = channels.take();
    assert_eq!(
        said_of(&posted, payments),
        vec![(
            vec![WorkspaceUpdateKind::NobodyOnCall],
            None,
            None,
            None,
            gap("@ana.lee", &token(day(3))),
            gap(&ana_named, &words(day(3), said_at)),
        )]
    );
    Ok(())
}

/// What channels were told, with the kinds of news it was.
type Told = Vec<(Vec<WorkspaceUpdateKind>, String)>;

/// A schedule in UTC that covers only the hours in which Ana, its only person, is on call: 08:00 to
/// 16:00 each day from tomorrow.
struct Office {
    pool: PgPool,
    seeded: Seeded,
    /// Midnight before the schedule's first day.
    begins: DateTime<Utc>,
    deps: ExecutorDeps,
    twilio: String,
    mailbox: Arc<Mailbox>,
    channels: Arc<RecordedChannels>,
}

impl Office {
    async fn open(pool: &PgPool) -> TestResult<Self> {
        let seeded = seed(pool).await?;
        let begins = Utc::now().duration_trunc(ChronoDuration::days(1))? + ChronoDuration::days(1);
        exec(
            pool,
            r#"DELETE FROM "OnCallDutyPolicyScheduleLayerUser" WHERE "userId" <> $1"#,
            &[seeded.ana],
        )
        .await?;
        exec(
            pool,
            r#"UPDATE "OnCallDutyPolicySchedule" SET "coversOnlyActiveHours" = TRUE WHERE "_id" = $1"#,
            &[seeded.schedule],
        )
        .await?;
        sqlx::query(
            r#"UPDATE "OnCallDutyPolicyScheduleLayer"
               SET "startsAt" = $2, "handOffTime" = $2, "restrictionTimes" = $3
               WHERE "onCallDutyPolicyScheduleId" = $1"#,
        )
        .bind(seeded.schedule)
        .bind(begins)
        .bind(json!({"_type": "RestrictionTimes", "value": {
            "restictionType": "Daily",
            "dayRestrictionTimes": {
                "startTime": {"_type": "DateTime", "value": "2026-01-01T08:00:00.000Z"},
                "endTime": {"_type": "DateTime", "value": "2026-01-01T16:00:00.000Z"}
            },
            "weeklyRestrictionTimes": []
        }}))
        .execute(pool)
        .await?;
        let account = WorkspaceAccount {
            id: "U0ANA".to_string(),
            name: Some("ana.lee".to_string()),
            connected_as: None,
        };
        let channels = Arc::new(RecordedChannels::connected_to(
            vec![WorkspaceType::Slack],
            vec![(seeded.ana.to_string(), WorkspaceType::Slack, account)],
        ));
        let mailbox = Arc::new(Mailbox::default());
        let deps = deps(pool, &mailbox)
            .with_workspace_messaging(Arc::clone(&channels) as Arc<dyn WorkspaceMessaging>);
        let (twilio, _texts) = start_twilio().await?;
        Ok(Self {
            pool: pool.clone(),
            seeded,
            begins,
            deps,
            twilio,
            mailbox,
            channels,
        })
    }

    /// `hour`:00 of the schedule's `day`, the first being 0.
    fn at(&self, day: i64, hour: i64) -> DateTime<Utc> {
        self.begins + ChronoDuration::hours(day * 24 + hour)
    }

    /// Ana is away from `from` to `until`, and nobody covers for her.
    async fn is_away(&self, from: DateTime<Utc>, until: DateTime<Utc>) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyUserOverride" ("_id", "projectId", "overrideUserId",
                   "startsAt", "endsAt", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, 1, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.seeded.project)
        .bind(self.seeded.ana)
        .bind(from)
        .bind(until)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The job's run at `now`: whether Ana is on call then, until when nobody is meant to be, and
    /// what the channels of Payments were told, with what it was about.
    async fn runs_at(&self, now: DateTime<Utc>) -> TestResult<(bool, Option<DateTime<Utc>>, Told)> {
        run_at(&self.deps, &self.twilio, now).await?;
        let (on_call, off_hours_until): (Option<Uuid>, Option<DateTime<Utc>>) = sqlx::query_as(
            r#"SELECT "currentUserIdOnRoster", "rosterOffHoursUntil"
               FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
        )
        .bind(self.seeded.schedule)
        .fetch_one(&self.pool)
        .await?;
        let told = said_of(&self.channels.take(), self.seeded.payments)
            .into_iter()
            .map(|(kinds, .., in_slack, _)| (kinds, in_slack))
            .collect();
        Ok((on_call.is_some(), off_hours_until, told))
    }

    /// The last entry of Payments' feed, as (event, color, text), and how many there are.
    async fn last_entry(&self) -> TestResult<((String, String, String), usize)> {
        let mut entries = feed(&self.pool, self.seeded.payments).await?;
        let count = entries.len();
        let (event, color, _, text) = entries.pop().ok_or("no entry")?;
        Ok(((event, color, text), count))
    }

    /// Payments, as the lines about it link it.
    fn payments(&self) -> String {
        format!(
            "[Payments](https://app.example.com/dashboard/{}/on-call-duty/policies/{})",
            self.seeded.project, self.seeded.payments
        )
    }

    /// Ana, as the feed links her.
    fn ana(&self) -> String {
        format!(
            "**[Ana](https://app.example.com/dashboard/{}/users/{})**",
            self.seeded.project, self.seeded.ana
        )
    }
}

/// `at`, as Slack is handed it.
fn in_slack(at: DateTime<Utc>) -> String {
    let at = at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    format!("{{{{DATE({at}, SHORT)}}}} at {{{{TIME({at})}}}}")
}

/// `at`, as the feed of a policy of a schedule in UTC writes it.
fn in_feed(at: DateTime<Utc>) -> String {
    dates_in_timezones(at, &["UTC"], true).join("")
}

/// Ana is away for two days. While the hours of the schedule run, nobody on call is a gap, told as
/// it starts; the evening between is off hours. The roster follows from the one to the other and
/// back by itself, and tells nobody anything again.
#[tokio::test]
async fn nobody_on_call_is_a_gap_while_the_hours_run_and_off_hours_until_they_do() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let office = Office::open(&pool).await?;
    let at = |day, hour| office.at(day, hour);
    let a_minute_past = |day, hour| at(day, hour) + ChronoDuration::minutes(1);
    office.is_away(at(1, 9), at(3, 7)).await?;

    let (is_on_call, off_hours_until, _) = office.runs_at(a_minute_past(1, 8)).await?;
    assert_eq!((is_on_call, off_hours_until), (true, None));
    let (is_on_call, off_hours_until, told) = office.runs_at(a_minute_past(1, 9)).await?;
    assert_eq!((is_on_call, off_hours_until), (false, None));
    let gap = |until: &str, ana: &str| {
        let payments = office.payments();
        format!("⚠️ Nobody is on call for {payments} until {until}, when {ana} takes over.")
    };
    assert_eq!(
        told,
        [(
            vec![WorkspaceUpdateKind::NobodyOnCall],
            gap(&in_slack(at(3, 8)), "@ana.lee")
        )]
    );
    let (entry, entries) = office.last_entry().await?;
    assert_eq!(
        entry,
        (
            "CoverageGapStarted".to_string(),
            RED_500.to_string(),
            gap(&in_feed(at(3, 8)), &office.ana())
        )
    );
    office.mailbox.take();

    for (now, off_hours_until) in [
        (a_minute_past(1, 12), None),
        (a_minute_past(1, 16), Some(at(2, 8))),
        (a_minute_past(1, 23), Some(at(2, 8))),
        (a_minute_past(2, 8), None),
        (a_minute_past(2, 16), Some(at(3, 8))),
    ] {
        let roster = office.runs_at(now).await?;
        assert_eq!(roster, (false, off_hours_until, Vec::new()), "{now}");
        assert!(office.mailbox.take().is_empty(), "{now}");
        assert_eq!(office.last_entry().await?.1, entries, "{now}");
    }
    let (is_on_call, off_hours_until, told) = office.runs_at(a_minute_past(3, 8)).await?;
    assert_eq!((is_on_call, off_hours_until), (true, None));
    assert_eq!(told.len(), 2, "with Ana mentioned, and without: {told:?}");
    Ok(())
}

/// Ana is away on the second day. The evening before, the channels are told not only that it is off
/// hours but also that nobody is on call as they end, while somebody can still be found; the
/// morning tells them nothing more.
#[tokio::test]
async fn a_gap_with_which_the_on_call_hours_begin_is_told_with_the_off_hours_before() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let office = Office::open(&pool).await?;
    let at = |day, hour| office.at(day, hour);
    let a_minute_past = |day, hour| at(day, hour) + ChronoDuration::minutes(1);
    office.is_away(at(1, 7), at(2, 7)).await?;

    office.runs_at(a_minute_past(0, 8)).await?;
    let (is_on_call, off_hours_until, told) = office.runs_at(a_minute_past(0, 16)).await?;
    assert_eq!((is_on_call, off_hours_until), (false, Some(at(1, 8))));
    let line = |until: &str, back_at: &str, ana: &str| {
        let payments = office.payments();
        format!("🌙 Off hours for {payments} until {until}. ⚠️ Nobody is on call from then until {back_at}, when {ana} takes over.")
    };
    assert_eq!(
        told,
        [(
            vec![WorkspaceUpdateKind::NobodyOnCall],
            line(&in_slack(at(1, 8)), &in_slack(at(2, 8)), "@ana.lee")
        )]
    );
    let (entry, entries) = office.last_entry().await?;
    assert_eq!(
        entry,
        (
            "RosterHandoff".to_string(),
            YELLOW_500.to_string(),
            line(&in_feed(at(1, 8)), &in_feed(at(2, 8)), &office.ana())
        )
    );

    let morning = office.runs_at(a_minute_past(1, 8)).await?;
    assert_eq!(morning, (false, None, Vec::new()));
    assert_eq!(office.last_entry().await?.1, entries);
    // The evening before a day on which somebody is there says when they take over, as ever.
    office.runs_at(a_minute_past(2, 8)).await?;
    let (_, off_hours_until, told) = office.runs_at(a_minute_past(2, 16)).await?;
    assert_eq!(off_hours_until, Some(at(3, 8)));
    let expected = format!(
        "🌙 Off hours for {} until {}, when @ana.lee takes over. Pages that reach nobody wait until then.",
        office.payments(),
        in_slack(at(3, 8))
    );
    assert_eq!(told, [(vec![WorkspaceUpdateKind::NobodyOnCall], expected)]);
    Ok(())
}

/// What the fake Slack was asked: each Web API method with its form.
type SlackCalls = Arc<Mutex<Vec<(String, Vec<(String, String)>)>>>;

/// A Slack that knows one user group, `S0PAY`, holding Carol, and answers each change of it.
async fn fake_slack(calls: SlackCalls) -> TestResult<String> {
    let answer = |State(calls): State<SlackCalls>, uri: Uri, body: Bytes| async move {
        let method = uri.path().trim_start_matches("/api/").to_string();
        let form: Vec<(String, String)> = url::form_urlencoded::parse(&body)
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        calls.lock().push((method.clone(), form));
        let group = json!({ "id": "S0PAY", "name": "Payments on-call", "handle": "payments-oncall", "date_delete": 0 });
        Json(match method.as_str() {
            "usergroups.list" => json!({ "ok": true, "usergroups": [group] }),
            "users.info" => json!({ "ok": true, "user": { "id": "U0ANA" } }),
            "usergroups.users.list" => json!({ "ok": true, "users": ["U0CAROL"] }),
            "usergroups.users.update" => json!({ "ok": true, "usergroup": group }),
            _ => json!({ "ok": false, "error": "unknown_method" }),
        })
        .into_response()
    };
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let router = Router::new().fallback(answer).with_state(calls);
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok(format!("http://{address}/api"))
}

/// A hand-off puts whoever comes on call in the Slack user groups that follow the schedule at
/// once, as Node's `requestSyncForSchedules` did: the job's run asks Slack to make the group
/// hold Ana, without the user groups' own job, and the group says she is in it.
#[tokio::test]
async fn a_hand_off_puts_whoever_comes_on_call_in_the_user_groups_that_follow_the_schedule_at_once(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool;
    let seeded = seed(pool).await?;
    let deps = deps(pool, &Arc::new(Mailbox::default()));

    // The project is connected to Slack, Ana's Slack account is U0ANA, and the Payments
    // on-call group follows the schedule, next looked at in ten minutes.
    let table = find_table("WorkspaceProjectAuthToken").ok_or("WorkspaceProjectAuthToken")?;
    let mut row = Map::new();
    row.insert("projectId".into(), json!(seeded.project.to_string()));
    row.insert("workspaceType".into(), json!("Slack"));
    row.insert("workspaceProjectId".into(), json!("T0ACME"));
    row.insert("authToken".into(), json!("xoxb-acme"));
    row.insert("miscData".into(), json!({ "teamId": "T0ACME" }));
    deps.service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await?;
    exec(
        pool,
        r#"INSERT INTO "WorkspaceUserAuthToken" ("_id", "version", "projectId", "userId",
               "workspaceType", "workspaceUserId", "authToken", "miscData")
           VALUES ($1, 1, $2, $3, 'Slack', 'U0ANA', 'user-token', '{}'::jsonb)"#,
        &[Uuid::new_v4(), seeded.project, seeded.ana],
    )
    .await?;
    let group = Uuid::new_v4();
    exec(
        pool,
        r#"INSERT INTO "WorkspaceUserGroup" ("_id", "projectId", "workspaceType", "workspaceGroupId",
               "name", "nextSyncAt", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Slack', 'S0PAY', 'Payments on-call', NOW() + INTERVAL '10 minutes', NOW(), NOW(), 1)"#,
        &[group, seeded.project],
    )
    .await?;
    exec(
        pool,
        r#"INSERT INTO "WorkspaceUserGroupOnCallDutyPolicySchedule" ("workspaceUserGroupId", "onCallDutyPolicyScheduleId")
           VALUES ($1, $2)"#,
        &[group, seeded.schedule],
    )
    .await?;
    let calls: SlackCalls = Arc::default();
    let slack = fake_slack(Arc::clone(&calls)).await?;
    let engine = WorkspaceUserGroupSync::new(pool.clone(), Arc::clone(&deps.service))
        .with_slack(&SlackClient::new(slack, false));
    let deps = deps.with_workspace_user_groups(Arc::new(engine));

    // The schedule's first roster puts Ana on call.
    run_from_the_registry(&deps).await?;

    // Slack is asked to make the group hold Ana, and the group's row says she is in it.
    let mut members = Value::Null;
    for _ in 0..200 {
        let state: Option<Value> =
            sqlx::query_scalar(r#"SELECT "syncState" FROM "WorkspaceUserGroup" WHERE "_id" = $1"#)
                .bind(group)
                .fetch_one(pool)
                .await?;
        members = state.map_or(Value::Null, |state| state["members"].clone());
        if members.is_array() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        members,
        json!([{ "userId": seeded.ana.to_string(), "workspaceUserId": "U0ANA" }]),
        "the group that follows the schedule holds whoever came on call"
    );
    let updates: Vec<Vec<(String, String)>> = calls
        .lock()
        .iter()
        .filter(|(method, _)| method == "usergroups.users.update")
        .map(|(_, form)| form.clone())
        .collect();
    assert_eq!(updates.len(), 1, "Slack is asked once: {updates:?}");
    assert!(updates[0].contains(&("usergroup".to_string(), "S0PAY".to_string())));
    assert!(updates[0].contains(&("users".to_string(), "U0ANA".to_string())));
    Ok(())
}
