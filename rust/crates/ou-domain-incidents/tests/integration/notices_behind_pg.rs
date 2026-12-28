//! Nobody who changes who is on call waits for a provider, and neither does a job that tells people
//! of their shifts, missed deadlines and open incidents (#17663). The mail service here takes each
//! message and never answers, and neither does the chat: everybody is told by push and by SMS all
//! the same, at once.
//!
//! And who is on call now, whose shift begins soon and which deadline was missed is emailed at once,
//! however many emails came before (#17032).

use crate::on_call_world::{
    run_sql, Kind, Level, OnCallWorld, Severity, TestResult, ADA, BOB, CAT, DAN, PROJECT,
};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::{Json, Router};
use chrono::{Duration as ChronoDuration, SecondsFormat, Utc};
use ou_config::EnvSource;
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::workspace_messaging::{WorkspaceType, WorkspaceUpdateKind};
use ou_domain_incidents::policy_runs::schedule_handoff::{
    EVENT_NO_LONGER_ON_CALL_ROSTER, EVENT_ON_CALL_ROSTER,
};
use ou_domain_incidents::policy_runs::shift_reminders::EVENT_BEFORE_SHIFT_STARTS;
use ou_domain_incidents::sla_breach_notice::TELL_OWNERS_OF_BREACH_JOB;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::saved_telephony::save_server_telephony;
use ou_notifications::telephony_config::{record_or_defer_owner_email, EmailRollupDecision};
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::user_notifications::{EVENT_INCIDENT_REMINDER, EVENT_INCIDENT_SLA_BREACHED};
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::cell::Cell;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::OwnedRwLockWriteGuard;
use tokio::time::{sleep, timeout};
use uuid::Uuid;

const HAND_OVER: &str = "OnCallDutySchedule:RefreshHandoffTime";
const OVERRIDES: &str = "OnCallDutyPolicyUserOverride";
const RULE_SCHEDULES: &str = "OnCallDutyPolicyEscalationRuleSchedule";

const STARTED: &str = "On-Call Shift Started";
const ENDED: &str = "On-Call Shift Ended";
const BEGINS_SOON: &str = "On-call shift reminder";
const MISSED: &str = "SLA breached: Incident #1";

/// Long enough for a busy machine.
const SOON: Duration = Duration::from_secs(20);
const WAITS: &str = "it waits for a provider";

/// Everybody here is told of everything by email, by SMS and by push.
const PEOPLE: [(Uuid, &str, &str); 4] = [
    (ADA, "ada", "+14155550101"),
    (BOB, "bob", "+14155550102"),
    (CAT, "cat", "+14155550103"),
    (DAN, "dan", "+14155550104"),
];

fn device(name: &str) -> String {
    format!("ExponentPushToken[{name}]")
}

/// The server's push relay and its SMS gateway, which answer at once.
#[derive(Debug, Clone, Default)]
struct Outside {
    /// Whom each push went to, and its title.
    pushes: Arc<Mutex<Vec<(String, String)>>>,
    /// Whom each SMS went to.
    texts: Arc<Mutex<Vec<String>>>,
}

async fn answers(State(outside): State<Outside>, uri: Uri, body: Bytes) -> Json<Value> {
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let to = body["to"].as_str().unwrap_or_default();
    let person = PEOPLE
        .iter()
        .find(|(_, name, phone)| to == *phone || to == device(name));
    let person = person.map_or(to, |(_, name, _)| *name).to_string();
    if uri.path() == "/push" {
        let title = body["title"].as_str().unwrap_or_default().to_string();
        outside.pushes.lock().push((person, title));
    } else {
        outside.texts.lock().push(person);
    }
    Json(json!({}))
}

struct World {
    on_call: OnCallWorld,
    /// What the jobs run on.
    workers: ExecutorDeps,
    outside: Outside,
    chats: Arc<RecordedChannels>,
    /// How many emails the mail service was handed so far.
    emails: Cell<usize>,
    /// The mail service answers nobody while this is held.
    mail: OwnedRwLockWriteGuard<()>,
}

/// What `work` comes to, which waits for no provider.
async fn at_once<T>(work: impl Future<Output = TestResult<T>>) -> TestResult<T> {
    timeout(SOON, work).await.map_err(|_| WAITS)?
}

impl World {
    async fn new() -> TestResult<Option<Self>> {
        let Some(on_call) = OnCallWorld::new().await? else {
            return Ok(None);
        };
        let outside = Outside::default();
        let app = Router::new().fallback(answers).with_state(outside.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        tokio::spawn(async move { axum::serve(listener, app).await });
        let gateway = json!({
            "callAndSmsProvider": "Gateway",
            "callAndSmsGatewayUrl": format!("http://{address}/sms"),
            "callAndSmsGatewaySecret": "gateway-secret",
        });
        save_server_telephony(&on_call.pool, &gateway).await?;
        run_sql(&on_call.pool, listening()).await?;

        let slack = vec![WorkspaceType::Slack];
        let chats = RecordedChannels::connected_to(slack, Vec::new()).that_never_answer();
        let chats = Arc::new(chats);
        on_call.chats.fill(chats.clone());
        let relay = format!("http://{address}/push");
        let env = EnvSource::from_pairs([
            ("HOST", "oneuptime.example.com"),
            ("HTTP_PROTOCOL", "https"),
            ("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1"),
            ("PUSH_NOTIFICATION_RELAY_URL", relay.as_str()),
        ]);
        let workers = on_call
            .workers()
            .with_env(env)
            .with_workspace_messaging(chats.clone());
        on_call.tell_schedule_changes(&workers);
        let mail = Arc::clone(&on_call.mail.mail_service).write_owned().await;
        Ok(Some(Self {
            on_call,
            workers,
            outside,
            chats,
            emails: Cell::new(0),
            mail,
        }))
    }

    /// A schedule of `rotation`, whose first is on call today, and the policy that pages it.
    async fn paged(&self, name: &str, rotation: &[Uuid]) -> TestResult<(Uuid, Uuid)> {
        let schedule = self.on_call.schedule(name, rotation).await?;
        let level = Level {
            schedules: &[schedule],
            minutes: 5,
            ..Level::default()
        };
        let policy = self.on_call.policy_of(name, &[level]).await?;
        Ok((schedule, policy))
    }

    /// The schedules hand over: whoever is next is on call.
    async fn a_day_passes(&self) -> TestResult {
        let a_day_later = r#"
            UPDATE "OnCallDutyPolicyScheduleLayer"
            SET "startsAt" = "startsAt" - interval '1 day', "handOffTime" = "handOffTime" - interval '1 day';
            UPDATE "OnCallDutyPolicySchedule" SET "rosterHandoffAt" = now() - interval '1 minute';"#;
        run_sql(&self.on_call.pool, a_day_later.to_string()).await
    }

    /// `people` take over in 23 hours, and are reminded that long before.
    async fn reminded(&self, people: &[Uuid]) -> TestResult {
        for person in people {
            let reminder = format!(
                r#"INSERT INTO "UserOnCallShiftReminder" ("version", "projectId", "userId", "minutesBeforeShift")
                   VALUES (1, '{PROJECT}', '{person}', 1380)"#
            );
            run_sql(&self.on_call.pool, reminder).await?;
        }
        let job = "OnCallDutySchedule:SendShiftReminders";
        self.run(job, json!({})).await?;
        Ok(())
    }

    /// Nobody acknowledges an incident of `owners` in time.
    async fn acknowledged_too_late(&self, owners: &[Uuid]) -> TestResult {
        let pool = &self.on_call.pool;
        let critical = Kind::Incident.severity(Severity::Critical);
        let rule = Uuid::new_v4();
        let rules = format!(
            r#"INSERT INTO "IncidentSlaRule"
                   ("_id", "version", "projectId", "name", "order", "isEnabled", "responseTimeInMinutes", "resolutionTimeInMinutes")
               VALUES ('{rule}', 1, '{PROJECT}', 'Critical SLA', 1, TRUE, 10, 60);
               INSERT INTO "IncidentSlaRuleIncidentSeverity" ("incidentSlaRuleId", "incidentSeverityId")
               VALUES ('{rule}', '{critical}');"#
        );
        run_sql(pool, rules).await?;
        let opened = self.on_call.open(Kind::Incident, Severity::Critical, &[]);
        let incident = at_once(opened).await?;
        for owner in owners {
            let owner = format!(
                r#"INSERT INTO "IncidentOwnerUser" ("version", "projectId", "incidentId", "userId", "isOwnerNotified")
                   VALUES (1, '{PROJECT}', '{incident}', '{owner}', TRUE)"#
            );
            run_sql(pool, owner).await?;
        }
        let too_late = r#"
            UPDATE "IncidentSla" SET "slaStartedAt" = now() - interval '20 minutes',
                "responseDeadline" = now() - interval '10 minutes',
                "resolutionDeadline" = now() + interval '40 minutes'"#;
        run_sql(pool, too_late.to_string()).await?;
        self.run("IncidentSla:CheckSlaBreaches", json!({})).await?;
        let notice: Value = sqlx::query_scalar(
            r#"DELETE FROM "ou_jobs" WHERE "payload"->>'jobName' = $1 RETURNING "payload""#,
        )
        .bind(TELL_OWNERS_OF_BREACH_JOB)
        .fetch_one(pool)
        .await?;
        let told = self.run(TELL_OWNERS_OF_BREACH_JOB, notice).await?;
        assert_eq!(told, u64::try_from(owners.len())?);
        Ok(())
    }

    /// Everybody just had four emails about incidents and four about policies. A fifth of either
    /// is held back, to go out with others.
    async fn had_many_emails(&self) -> TestResult {
        let pool = &self.on_call.pool;
        let collected = r#"UPDATE "UserNotificationEmailRollupSetting" SET "isEnabled" = TRUE"#;
        run_sql(pool, collected.to_string()).await?;
        let envelope = EmailEnvelope::default();
        for (person, name, _) in PEOPLE {
            let address = format!("{name}@oncall.example.com");
            for event in [
                EVENT_INCIDENT_REMINDER,
                "When user is added to on-call policy",
            ] {
                for nth in 1..=5 {
                    let now = Utc::now();
                    let sent = record_or_defer_owner_email(
                        pool, PROJECT, person, &address, event, &envelope, now,
                    );
                    let is_held_back = sent.await == EmailRollupDecision::DeferredToRollup;
                    assert_eq!(is_held_back, nth == 5, "{event}");
                }
            }
        }
        Ok(())
    }

    /// Lets the mail service answer. Whom each email went to, and its subject.
    async fn emails(self) -> TestResult<Vec<(String, String)>> {
        let (mail, handed) = (self.on_call.mail.clone(), self.emails.get());
        drop(self.mail);
        until(|| mail.sent().len() >= handed).await?;
        Ok(mail.sent())
    }

    /// Runs `job` as the workers do. How many it was about.
    async fn run(&self, job: &str, payload: Value) -> TestResult<u64> {
        let mut registry = DomainExecutorRegistry::ported_only();
        ou_workers::register_executors(&mut registry, &self.workers);
        ou_domain_incidents::register_executors(&mut registry, &self.workers);
        let of_its_own = || (registry.extra_jobs().iter().copied()).find(|spec| spec.name == job);
        let spec = find_job_spec(job, false)
            .or_else(of_its_own)
            .ok_or("no such job")?;
        let context = WorkerJobContext::new(spec.name, spec.queue, payload, JobDeadline::none());
        let ran = timeout(SOON, registry.resolve(spec).execute(spec, &context)).await;
        Ok(ran.map_err(|_| WAITS)??.records_processed)
    }

    /// Waits until everybody whom `expected` names was told so by push, was sent an SMS as often
    /// and nobody else was since the last look, while the emails that say so wait for an answer.
    async fn are_told(&self, expected: &[(&str, &str)]) -> TestResult {
        let mut pushes: Vec<(String, String)> = expected
            .iter()
            .map(|(person, title)| ((*person).to_string(), (*title).to_string()))
            .collect();
        pushes.sort();
        let texts: Vec<String> = pushes.iter().map(|(person, _)| person.clone()).collect();
        self.emails.set(self.emails.get() + expected.len());
        let expected = (pushes, texts, self.emails.get());
        let told = || {
            let mut pushes = self.outside.pushes.lock().clone();
            let mut texts = self.outside.texts.lock().clone();
            pushes.sort();
            texts.sort();
            (pushes, texts, self.on_call.mail.in_hand())
        };
        until(|| told() == expected)
            .await
            .map_err(|_| format!("told: {:?}, not {expected:?}", told()))?;
        self.outside.pushes.lock().clear();
        self.outside.texts.lock().clear();
        Ok(())
    }
}

/// Waits until `is_so`.
async fn until(is_so: impl Fn() -> bool) -> TestResult {
    let waiting = async {
        while !is_so() {
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(SOON, waiting).await?;
    Ok(())
}

/// Has everybody told of their shifts and incidents by email, by SMS and by push.
fn listening() -> String {
    let mut sql = format!(
        r#"UPDATE "Project" SET "enableSmsNotifications" = TRUE WHERE "_id" = '{PROJECT}';"#
    );
    for (person, name, phone) in PEOPLE {
        let device = device(name);
        sql.push_str(&format!(
            r#"INSERT INTO "UserSMS" ("version", "projectId", "userId", "phone", "isVerified", "verificationCode")
               VALUES (1, '{PROJECT}', '{person}', '{phone}', TRUE, '000000');
               INSERT INTO "UserPush" ("version", "projectId", "userId", "deviceToken", "deviceType", "deviceName", "isVerified")
               VALUES (1, '{PROJECT}', '{person}', '{device}', 'ios', 'Phone', TRUE);
               INSERT INTO "UserNotificationEmailRollupSetting" ("version", "projectId", "userId", "isEnabled")
               VALUES (1, '{PROJECT}', '{person}', FALSE);"#
        ));
        for event in [
            EVENT_ON_CALL_ROSTER,
            EVENT_NO_LONGER_ON_CALL_ROSTER,
            EVENT_BEFORE_SHIFT_STARTS,
            EVENT_INCIDENT_SLA_BREACHED,
            EVENT_INCIDENT_REMINDER,
        ] {
            let event = event.replace('\'', "''");
            sql.push_str(&format!(
                r#"INSERT INTO "UserNotificationSetting"
                       ("version", "projectId", "userId", "eventType", "alertByEmail", "alertBySMS", "alertByPush")
                   VALUES (1, '{PROJECT}', '{person}', '{event}', TRUE, TRUE, TRUE);"#
            ));
        }
    }
    sql
}

/// Whoever's shift begins hears so at once, whoever's ended once, the new roster is stored, and
/// the next schedule has its hand-over.
#[tokio::test]
async fn a_hand_over_waits_for_no_provider() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let pool = &world.on_call.pool;
    world.paged("Days", &[ADA, BOB]).await?;
    world.paged("Nights", &[CAT, DAN]).await?;
    assert_eq!(world.run(HAND_OVER, json!({})).await?, 2);
    world
        .are_told(&[("ada", STARTED), ("cat", STARTED)])
        .await?;

    world.a_day_passes().await?;
    assert_eq!(world.run(HAND_OVER, json!({})).await?, 2);
    world
        .are_told(&[
            ("ada", ENDED),
            ("bob", STARTED),
            ("cat", ENDED),
            ("dan", STARTED),
        ])
        .await?;
    let on_call: Vec<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "currentUserIdOnRoster" FROM "OnCallDutyPolicySchedule" ORDER BY "name""#,
    )
    .fetch_all(pool)
    .await?;
    assert_eq!(on_call, [Some(BOB), Some(DAN)]);

    assert_eq!(world.run(HAND_OVER, json!({})).await?, 0, "nothing is left");
    Ok(())
}

#[tokio::test]
async fn an_override_is_added_changed_and_deleted_without_waiting_for_a_provider() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let (_, policy) = world.paged("Days", &[ADA, BOB]).await?;
    world.run(HAND_OVER, json!({})).await?;
    world.are_told(&[("ada", STARTED)]).await?;

    let at = |minutes: i64| {
        (Utc::now() + ChronoDuration::minutes(minutes)).to_rfc3339_opts(SecondsFormat::Millis, true)
    };
    let away = json!({
        "projectId": PROJECT,
        "onCallDutyPolicyId": policy,
        "overrideUserId": ADA,
        "routeAlertsToUserId": DAN,
        "startsAt": at(-1),
        "endsAt": at(120),
    });
    let away = at_once(world.on_call.create_row(OVERRIDES, away)).await?;
    world.are_told(&[("ada", ENDED), ("dan", STARTED)]).await?;

    let bob_covers = json!({ "routeAlertsToUserId": BOB });
    at_once(world.on_call.change(OVERRIDES, away, bob_covers)).await?;
    world.are_told(&[("dan", ENDED), ("bob", STARTED)]).await?;

    at_once(world.on_call.delete(OVERRIDES, away)).await?;
    world.are_told(&[("bob", ENDED), ("ada", STARTED)]).await
}

#[tokio::test]
async fn the_layers_of_a_schedule_are_saved_without_waiting_for_a_provider() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let (schedule, _) = world.paged("Days", &[ADA, BOB]).await?;
    world.run(HAND_OVER, json!({})).await?;
    world.are_told(&[("ada", STARTED)]).await?;

    let path = format!("/on-call-duty-policy-schedule/{schedule}");
    let read = format!("{path}/layers");
    let mut layers = world.on_call.request(ADA, Method::GET, &read).await?;
    let users = layers["layers"][0]["users"].as_array_mut();
    users.ok_or("the layer's users")?.reverse();
    let save = format!("{path}/save-layers");
    let saved = world.on_call.send(ADA, Method::POST, &save, Some(&layers));
    let (status, saved) = at_once(saved).await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    world.are_told(&[("ada", ENDED), ("bob", STARTED)]).await
}

#[tokio::test]
async fn a_schedule_is_put_on_a_rule_and_taken_off_without_waiting_for_a_provider() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let pool = &world.on_call.pool;
    let schedule = world.on_call.schedule("Days", &[ADA, BOB]).await?;
    let level = Level {
        minutes: 5,
        ..Level::default()
    };
    let policy = world.on_call.policy_of("Payments", &[level]).await?;
    let rule: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "OnCallDutyPolicyEscalationRule""#)
        .fetch_one(pool)
        .await?;

    let row = json!({
        "projectId": PROJECT,
        "onCallDutyPolicyId": policy,
        "onCallDutyPolicyEscalationRuleId": rule,
        "onCallDutyPolicyScheduleId": schedule,
    });
    let row = at_once(world.on_call.create_row(RULE_SCHEDULES, row)).await?;
    world.are_told(&[("ada", STARTED)]).await?;
    at_once(world.on_call.delete(RULE_SCHEDULES, row)).await?;

    // The policy's feed tells all of it, whatever its chat does.
    let told: Vec<String> = sqlx::query_scalar(
        r#"SELECT "onCallDutyPolicyFeedEventType" FROM "OnCallDutyPolicyFeed" ORDER BY "createdAt""#,
    )
    .fetch_all(pool)
    .await?;
    let expected = [
        "RosterHandoff",
        "OnCallDutyScheduleAdded",
        "OnCallDutyScheduleRemoved",
    ];
    assert_eq!(told, expected);
    until(|| !world.chats.posted().is_empty()).await
}

#[tokio::test]
async fn reminders_and_missed_deadlines_wait_for_no_provider() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let pool = &world.on_call.pool;

    world.paged("Days", &[ADA, BOB]).await?;
    world.paged("Nights", &[CAT, DAN]).await?;
    world.reminded(&[BOB, DAN]).await?;
    let told = [("bob", BEGINS_SOON), ("dan", BEGINS_SOON)];
    world.are_told(&told).await?;

    let every_half_hour = format!(
        r#"INSERT INTO "IncidentReminderRule"
               ("version", "projectId", "name", "order", "isEnabled", "reminderIntervalInMinutes",
                "stopRemindersOnState", "reminderTarget")
           VALUES (1, '{PROJECT}', 'Every half hour', 1, TRUE, 30, 'Resolved', 'OwnersAndWorkspaceChannels')"#
    );
    run_sql(pool, every_half_hour).await?;
    world.acknowledged_too_late(&[ADA, CAT]).await?;
    world.are_told(&[("ada", MISSED), ("cat", MISSED)]).await?;

    // It is still open, and its channels hear so too.
    let due = r#"UPDATE "Incident" SET "nextReminderNotificationAt" = now() - interval '1 minute'"#;
    run_sql(pool, due.to_string()).await?;
    world
        .run(
            "IncidentOwner:SendUnresolvedReminderNotification",
            json!({}),
        )
        .await?;
    let open = "Reminder: Incident #1 is still open";
    world.are_told(&[("ada", open), ("cat", open)]).await?;
    let reminders = Some(vec![WorkspaceUpdateKind::Reminders]);
    until(|| {
        let posted = world.chats.posted();
        posted.iter().any(|post| post.update_kinds == reminders)
    })
    .await
}

/// Six schedules hand over at the same moment, a shift begins soon and a deadline was missed: each
/// is an email of its own, at once, and none of them waits for the others.
#[tokio::test]
async fn what_cannot_wait_is_emailed_at_once_however_many_emails_came_before() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.had_many_emails().await?;
    let teams = ["A1", "A2", "A3", "A4", "A5", "A6"];
    for team in teams {
        world.paged(team, &[ADA, BOB]).await?;
    }
    assert_eq!(world.run(HAND_OVER, json!({})).await?, 6);
    world.are_told(&[("ada", STARTED); 6]).await?;
    world.a_day_passes().await?;
    assert_eq!(world.run(HAND_OVER, json!({})).await?, 6);
    let handed_over = [[("ada", ENDED), ("bob", STARTED)]; 6].concat();
    world.are_told(&handed_over).await?;

    // Ada is on call again tomorrow.
    world.reminded(&[ADA]).await?;
    world.are_told(&[("ada", BEGINS_SOON); 6]).await?;
    world.acknowledged_too_late(&[ADA]).await?;
    world.are_told(&[("ada", MISSED)]).await?;

    // Only the others are collected.
    let collected: Vec<String> = sqlx::query_scalar(
        r#"SELECT DISTINCT "eventType" FROM "UserNotificationEmailRollupItem" ORDER BY 1"#,
    )
    .fetch_all(&world.on_call.pool)
    .await?;
    let others = [
        EVENT_INCIDENT_REMINDER,
        "When user is added to on-call policy",
    ];
    assert_eq!(collected, others);
    let emails = world.emails().await?;
    for (person, begins, count) in [
        ("ada", "You are now on-call for", 6),
        ("ada", "You are no longer on-call for", 6),
        ("bob", "You are now on-call for", 6),
        ("ada", "On-call in 23 hours", 6),
        ("ada", "[SLA breached] Incident", 1),
    ] {
        let said = emails
            .iter()
            .filter(|(to, subject)| to == person && subject.starts_with(begins));
        assert_eq!(said.count(), count, "{person}: {begins}: {emails:?}");
    }
    assert_eq!(emails.len(), 25);
    Ok(())
}
