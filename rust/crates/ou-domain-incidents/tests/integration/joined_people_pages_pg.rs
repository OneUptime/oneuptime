//! Whom a page reaches after they joined a project and added ways to be reached (#17130), and
//! where it goes when none of their rules is for it (#18279): the first pass of an on-call run and
//! the pass of every minute after it, over PostgreSQL.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use axum::{Json, Router};
use chrono::{Duration, Utc};
use ou_auth::default_notification_settings::seed_default_notification_settings_for_user;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::escalation::{
    EscalationEngine, StartExecutionRequest, TestedKind, TriggeredRecordKind,
};
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::pg::PgOnCallStore;
use ou_domain_incidents::policy_runs::user_on_call_pending::{
    execute_pending_user_on_call_logs, UserOnCallPendingDeps,
};
use ou_domain_incidents::readiness;
use ou_domain_incidents::state::{
    EscalationRuleRecord, ManualClock, NotificationDispatcher, OnCallPolicyRecord, OnCallStore,
};
use ou_domain_incidents::twilio::InMemoryTwilioAccounts;
use ou_domain_incidents::who_is_told::model::Channel;
use ou_domain_incidents::who_is_told::people::{read_fallback_channels, FallbackChannels};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, EmailServerType, SendGridConfig, ServerEmailEnvironmentReading,
    ServerEmailSettings,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::messaging_push::ExpoPushClient;
use ou_notifications::user_notification_rule_defaults::{
    add_default_notification_rules_for_verified_method, VerifiedNotificationMethod,
};
use ou_testkit::TestPgDatabase;
use serde_json::json;
use sqlx::PgPool;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "joined-people-test-secret";
const PHONE: &str = "ExponentPushToken[ann-phone]";

/// A mail server that takes every email.
#[derive(Debug, Clone, Copy)]
struct Mail;

#[async_trait]
impl MailTransport for Mail {
    fn provider_name(&self) -> &'static str {
        "Test"
    }

    async fn send_mail(&self, _message: &EmailMessage) -> Result<Option<String>, EmailError> {
        Ok(Some("message-id".to_string()))
    }
}

#[async_trait]
impl MailTransports for Mail {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<StdDuration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(Self))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(Self)
    }
}

struct World {
    pool: PgPool,
    /// Where the push services of phones and browsers answer.
    push: String,
    project: Uuid,
    service: Arc<PgService>,
    cache: Arc<dyn CacheBackend>,
    live: Arc<LiveNotificationDispatcher>,
    store: Arc<dyn OnCallStore>,
    engine: EscalationEngine,
    _database: TestPgDatabase,
}

impl World {
    /// A project with two severities of incidents and of alerts, and providers that take
    /// every message.
    async fn new() -> TestResult<Option<Self>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let project = Uuid::new_v4();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version")
               VALUES ('{project}', 'Acme', 'acme', 1);
               INSERT INTO "IncidentState" ("projectId", "name", "slug", "color", "order", "isCreatedState", "version")
               VALUES ('{project}', 'Identified', 'identified', '#dc2626', 1, true, 1);
               INSERT INTO "AlertState" ("projectId", "name", "color", "order", "isCreatedState", "version")
               VALUES ('{project}', 'Identified', '#dc2626', 1, true, 1);
               INSERT INTO "IncidentSeverity" ("projectId", "name", "slug", "color", "order", "version")
               VALUES ('{project}', 'Critical', 'critical', '#dc2626', 1, 1),
                      ('{project}', 'Minor', 'minor', '#dc2626', 2, 1);
               INSERT INTO "AlertSeverity" ("projectId", "name", "slug", "color", "order", "version")
               VALUES ('{project}', 'High', 'high', '#dc2626', 1, 1),
                      ('{project}', 'Low', 'low', '#dc2626', 2, 1);"#
        )))
        .execute(&pool)
        .await?;

        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: SECRET.to_string(),
                ..PgServiceConfig::default()
            },
        ));
        let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(500));
        let mail = MailService::new(
            Arc::new(PgEmailStore::new(Arc::clone(&service))),
            Arc::new(Mail),
            ServerEmailEnvironmentReading {
                is_set: true,
                server_type: Some(EmailServerType::Sendgrid),
                settings: Some(ServerEmailSettings {
                    email_server_type: Some("Sendgrid".to_string()),
                    sendgrid_api_key: Some("SG.test-key".to_string()),
                    sendgrid_from_email: Some("noreply@example.com".to_string()),
                    sendgrid_from_name: Some("OneUptime".to_string()),
                    ..ServerEmailSettings::default()
                }),
                problems: Vec::new(),
                ignored: Vec::new(),
            },
            EmailRenderSettings::default(),
            "https://admin.example.com".to_string(),
        );
        let push = push_services().await?;
        let live = Arc::new(
            LiveNotificationDispatcher::new(
                pool.clone(),
                Some(Arc::new(mail)),
                Arc::new(InMemoryTwilioAccounts::new()),
                SECRET,
                None,
            )
            .with_cache(Arc::clone(&cache))
            .with_expo_push_client(ExpoPushClient::new(
                format!("{push}/send"),
                format!("{push}/receipts"),
                Some("expo-test-token".to_string()),
            ))
            .with_webhook_ssrf_policy(SsrfPolicy {
                allow_private_networks: true,
                allowed_protocols: vec!["http".to_string(), "https".to_string()],
                allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
                ..SsrfPolicy::default()
            }),
        );
        let store: Arc<dyn OnCallStore> = Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None));
        let dispatcher: Arc<dyn NotificationDispatcher> = live.clone();
        let engine = EscalationEngine::new(
            Arc::clone(&store),
            dispatcher,
            Arc::new(ManualClock::new(Utc::now())),
        );
        Ok(Some(Self {
            pool,
            push,
            project,
            service,
            cache,
            live,
            store,
            engine,
            _database: database,
        }))
    }

    /// Somebody with a verified account who joins the project.
    async fn joined(&self, email: &str) -> TestResult<Uuid> {
        let person: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "User" ("version", "name", "email", "slug", "isEmailVerified")
               VALUES (1, 'Somebody', $1, $1, true) RETURNING "_id""#,
        )
        .bind(email)
        .fetch_one(&self.pool)
        .await?;
        let team: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Team" ("version", "projectId", "name", "slug")
               VALUES (1, $1, 'On-Call', $2) RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(email)
        .fetch_one(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES (1, $1, $2, $3, true)"#,
        )
        .bind(self.project)
        .bind(team)
        .bind(person)
        .execute(&self.pool)
        .await?;
        seed_default_notification_settings_for_user(&self.pool, self.project, person).await?;
        Ok(person)
    }

    /// Another way to reach `person`, verified as its route does.
    async fn adds(&self, person: Uuid, method: VerifiedNotificationMethod) -> TestResult {
        add_default_notification_rules_for_verified_method(
            &self.pool,
            &self.service,
            self.project,
            person,
            method,
        )
        .await?;
        Ok(())
    }

    async fn address(&self, person: Uuid, email: &str) -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "UserEmail" ("version", "projectId", "userId", "email", "isVerified", "verificationCode")
               VALUES (1, $1, $2, $3, true, '') RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(person)
        .bind(email)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn phone(&self, person: Uuid) -> TestResult<Uuid> {
        self.device(person, "iOS", PHONE).await
    }

    async fn device(&self, person: Uuid, kind: &str, token: &str) -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "UserPush" ("version", "projectId", "userId", "deviceToken", "deviceType", "deviceName", "isVerified")
               VALUES (1, $1, $2, $3, $4, 'Device', true) RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(person)
        .bind(token)
        .bind(kind)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Opens an incident or alert of `severity` whose policy pages `person`, and answers the
    /// ways the pages went by within two minutes, and those of the half hour after.
    async fn page(
        &self,
        kind: TriggeredRecordKind,
        severity: &str,
        person: Uuid,
    ) -> TestResult<(Vec<String>, Vec<String>)> {
        let of = if kind == TriggeredRecordKind::Alert {
            r#"INSERT INTO "Alert" ("version", "projectId", "title", "currentAlertStateId", "alertSeverityId")
               SELECT 1, $1, 'Checkout fails', state."_id", severity."_id"
               FROM "AlertState" AS state, "AlertSeverity" AS severity
               WHERE severity."name" = $2 RETURNING "_id""#
        } else {
            r#"INSERT INTO "Incident" ("version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
               SELECT 1, $1, 'Checkout fails', gen_random_uuid(), state."_id", severity."_id"
               FROM "IncidentState" AS state, "IncidentSeverity" AS severity
               WHERE severity."name" = $2 RETURNING "_id""#
        };
        let record: Uuid = sqlx::query_scalar(of)
            .bind(self.project)
            .bind(severity)
            .fetch_one(&self.pool)
            .await?;
        let policy = Uuid::new_v4();
        self.store
            .upsert_policy(OnCallPolicyRecord {
                id: policy.to_string(),
                project_id: self.project.to_string(),
                name: "Checkout".to_string(),
                repeat_policy_if_no_one_acknowledges: false,
                repeat_policy_if_no_one_acknowledges_no_of_times: 0,
                owner_team_ids: Vec::new(),
            })
            .await?;
        self.store
            .upsert_escalation_rule(EscalationRuleRecord {
                id: Uuid::new_v4().to_string(),
                project_id: self.project.to_string(),
                on_call_duty_policy_id: policy.to_string(),
                name: "First level".to_string(),
                order: 1,
                escalate_after_in_minutes: 60,
                user_ids: vec![person.to_string()],
                team_ids: Vec::new(),
                schedule_ids: Vec::new(),
                next_in_rotation_schedule_ids: Vec::new(),
            })
            .await?;
        let started = Utc::now();
        self.engine
            .start_execution(StartExecutionRequest {
                project_id: self.project.to_string(),
                on_call_duty_policy_id: policy.to_string(),
                record_kind: kind,
                record_id: record.to_string(),
                trigger_title: "Checkout fails".to_string(),
                is_test_page: false,
            })
            .await?;
        self.minute_pass(started + Duration::minutes(1)).await?;
        self.minute_pass(started + Duration::minutes(2)).await?;
        let soon = self.pages_of(policy).await?;
        self.minute_pass(started + Duration::minutes(31)).await?;
        let mut later = self.pages_of(policy).await?;
        for way in &soon {
            if let Some(sent) = later.iter().position(|page| page == way) {
                later.remove(sent);
            }
        }
        Ok((soon, later))
    }

    async fn minute_pass(&self, now: chrono::DateTime<Utc>) -> TestResult {
        execute_pending_user_on_call_logs(
            UserOnCallPendingDeps {
                pool: &self.pool,
                service: &self.service,
                cache: self.cache.as_ref(),
                dispatcher: &self.live,
            },
            now,
            &|| false,
        )
        .await?;
        Ok(())
    }

    /// The address or phone of each page of the policy that was sent, one entry a page.
    async fn pages_of(&self, policy: Uuid) -> TestResult<Vec<String>> {
        // Pages are sent behind whoever pages.
        on_their_way::finish().await;
        let mut pages: Vec<String> = sqlx::query_scalar(
            r#"SELECT COALESCE(email."email", phone."deviceToken", 'another way')::text
               FROM "UserOnCallLogTimeline" AS page
               LEFT JOIN "UserEmail" AS email ON email."_id" = page."userEmailId"
               LEFT JOIN "UserPush" AS phone ON phone."_id" = page."userPushId"
               WHERE page."onCallDutyPolicyId" = $1 AND page."status" = 'Sent'"#,
        )
        .bind(policy)
        .fetch_all(&self.pool)
        .await?;
        pages.sort();
        Ok(pages)
    }

    async fn rule_of_critical_incidents(
        &self,
        person: Uuid,
        address: Uuid,
        wait: i32,
    ) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType", "incidentSeverityId", "userEmailId", "notifyAfterMinutes")
               SELECT 1, $1, $2, 'When incident on-call policy is executed', "_id", $3, $4
               FROM "IncidentSeverity" WHERE "name" = 'Critical'"#,
        )
        .bind(self.project)
        .bind(person)
        .bind(address)
        .bind(wait)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

/// Expo's push service and a browser's, which take every message.
async fn push_services() -> TestResult<String> {
    let app = Router::new()
        .fallback(|| async { Json(json!({ "data": [{ "status": "ok", "id": "ticket" }] })) });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok(base)
}

#[tokio::test]
async fn a_page_goes_to_the_first_address_and_every_way_added_later() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let ann = world.joined("ann@example.com").await?;
    let kinds = [
        (TriggeredRecordKind::Incident, "Minor"),
        (TriggeredRecordKind::Alert, "Low"),
    ];
    for (kind, severity) in kinds {
        let pages = world.page(kind, severity, ann).await?;
        assert_eq!(pages, (vec!["ann@example.com".to_string()], Vec::new()));
    }

    let second = world.address(ann, "ann.second@example.com").await?;
    world
        .adds(ann, VerifiedNotificationMethod::Email(second))
        .await?;
    let mut ways = vec![
        "ann.second@example.com".to_string(),
        "ann@example.com".to_string(),
    ];
    for (kind, severity) in kinds {
        let pages = world.page(kind, severity, ann).await?;
        assert_eq!(pages, (ways.clone(), Vec::new()), "{kind:?}");
    }

    let phone = world.phone(ann).await?;
    world
        .adds(ann, VerifiedNotificationMethod::Push(phone))
        .await?;
    ways.push(PHONE.to_string());
    ways.sort();
    for (kind, severity) in kinds {
        let pages = world.page(kind, severity, ann).await?;
        assert_eq!(pages, (ways.clone(), Vec::new()), "{kind:?}");
    }
    Ok(())
}

/// A page that none of its person's rules is for goes to every phone, browser and address they
/// have: which of them is at hand is not known. What says beforehand how they are paged - the
/// dialog of a test page, "Who is told" and Readiness - names the same, and the log names each
/// channel once.
#[tokio::test]
async fn a_page_without_a_rule_goes_to_every_device_and_address() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let ann = world.joined("ann@example.com").await?;
    let second = world.address(ann, "ann.second@example.com").await?;
    let old_phone = "ExponentPushToken[ann-old-phone]";
    let browser = json!({
        "endpoint": format!("{}/browser", world.push),
        "keys": {
            "p256dh": "BNcRdreALRFXTkOOUHK1EtK2wtaz5Ry4YfYCA_0QTpQtUbVlUls0VJXg7A8u-Ts1XbjhazAkj7I99e8QcYP7DkM",
            "auth": "tBHItJI5svbpez7KI4CCXg"
        }
    })
    .to_string();
    for (kind, token) in [("Android", old_phone), ("iOS", PHONE), ("Web", &browser)] {
        world.device(ann, kind, token).await?;
    }
    sqlx::query(r#"DELETE FROM "UserNotificationRule" WHERE "userId" = $1"#)
        .bind(ann)
        .execute(&world.pool)
        .await?;

    let mut ways = [
        "ann@example.com",
        "ann.second@example.com",
        old_phone,
        PHONE,
        &browser,
    ]
    .map(str::to_string)
    .to_vec();
    ways.sort();
    let pages = world
        .page(TriggeredRecordKind::Incident, "Minor", ann)
        .await?;
    assert_eq!(pages, (ways, Vec::new()));
    let said: Vec<String> =
        sqlx::query_scalar(r#"SELECT "statusMessage" FROM "OnCallDutyPolicyExecutionLogTimeline""#)
            .fetch_all(&world.pool)
            .await?;
    assert_eq!(
        said,
        ["No notification rule configured for Minor; notified via fallback (Push, Email)."]
    );

    // The dialog of a test page.
    let (project, person) = (world.project.to_string(), ann.to_string());
    let minor: Uuid =
        sqlx::query_scalar(r#"SELECT "_id" FROM "IncidentSeverity" WHERE "name" = 'Minor'"#)
            .fetch_one(&world.pool)
            .await?;
    let shown = world
        .store
        .list_user_paging_rules_for_severity(
            &project,
            &person,
            TestedKind::Incident,
            Some(&minor.to_string()),
        )
        .await?;
    let shown: Vec<_> = shown.fallback.iter().map(|m| m.channel.as_str()).collect();
    assert_eq!(shown, ["Push", "Push", "Push", "Email", "Email"]);

    // "Who is told": email reaches them until the pages to both addresses do not arrive.
    let first: Uuid =
        sqlx::query_scalar(r#"SELECT "_id" FROM "UserEmail" WHERE "email" = 'ann@example.com'"#)
            .fetch_one(&world.pool)
            .await?;
    for (not_arrived, undelivered) in [
        (vec![], vec![]),
        (vec![first], vec![]),
        (vec![first, second], vec![Channel::Email]),
    ] {
        let not_arrived: HashSet<String> = not_arrived.iter().map(Uuid::to_string).collect();
        let told =
            read_fallback_channels(&world.pool, world.project, ann, false, false, &not_arrived);
        assert_eq!(
            told.await?,
            FallbackChannels {
                channels: vec![Channel::Push, Channel::Email],
                undelivered,
            }
        );
    }

    // Readiness.
    let facts = world.store.readiness_facts(&project, &[person]).await?;
    let settings = world.store.get_project_readiness_settings(&project).await?;
    let ready = readiness::assess(
        facts.first().ok_or("nothing is known of her")?,
        &settings,
        Vec::new(),
        Vec::new(),
    );
    assert!(
        ready
            .reasons
            .iter()
            .any(|reason| reason.ends_with(" - pages fall back to Push, Email")),
        "{:?}",
        ready.reasons
    );
    Ok(())
}

#[tokio::test]
async fn a_page_with_a_later_step_comes_once_at_the_start() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let dan = world.joined("dan@example.com").await?;
    let address: Uuid =
        sqlx::query_scalar(r#"SELECT "_id" FROM "UserEmail" WHERE "email" = 'dan@example.com'"#)
            .fetch_one(&world.pool)
            .await?;
    let once = || vec!["dan@example.com".to_string()];

    // Only the later step is his own: the first one is of joining.
    world.rule_of_critical_incidents(dan, address, 30).await?;
    let critical = (TriggeredRecordKind::Incident, "Critical");
    assert_eq!(
        world.page(critical.0, critical.1, dan).await?,
        (once(), once())
    );

    // A rule that names no severity, which only the API can still make, is for no page that has
    // one: neither at the start nor by the pass of the next minute.
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType", "userEmailId", "notifyAfterMinutes")
           VALUES (1, $1, $2, 'When incident on-call policy is executed', $3, 0)"#,
    )
    .bind(world.project)
    .bind(dan)
    .bind(address)
    .execute(&world.pool)
    .await?;
    assert_eq!(
        world.page(critical.0, critical.1, dan).await?,
        (once(), once())
    );
    Ok(())
}

/// Somebody who turned minor incidents and low alerts off is not paged for them by a phone they add
/// either, and the log says why. The other severities page both.
#[tokio::test]
async fn a_severity_turned_off_on_purpose_does_not_page_a_new_phone() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let eve = world.joined("eve@example.com").await?;
    sqlx::query(
        r#"UPDATE "UserNotificationRule" SET "isOptOut" = true, "userEmailId" = NULL
           WHERE "userId" = $1
             AND ("incidentSeverityId" IN (SELECT "_id" FROM "IncidentSeverity" WHERE "name" = 'Minor')
               OR "alertSeverityId" IN (SELECT "_id" FROM "AlertSeverity" WHERE "name" = 'Low'))"#,
    )
    .bind(eve)
    .execute(&world.pool)
    .await?;
    let phone = world.phone(eve).await?;
    world
        .adds(eve, VerifiedNotificationMethod::Push(phone))
        .await?;

    let minor = (TriggeredRecordKind::Incident, "Minor");
    let low = (TriggeredRecordKind::Alert, "Low");
    for (kind, severity) in [minor, low] {
        let pages = world.page(kind, severity, eve).await?;
        assert_eq!(pages, (Vec::new(), Vec::new()), "{kind:?}");
    }
    let mut said: Vec<String> = sqlx::query_scalar(
        r#"SELECT "statusMessage" FROM "OnCallDutyPolicyExecutionLogTimeline"
           WHERE "alertSentToUserId" = $1"#,
    )
    .bind(eve)
    .fetch_all(&world.pool)
    .await?;
    said.sort();
    assert_eq!(
        said,
        [
            "You have opted out of notifications for Low alerts.",
            "You have opted out of notifications for Minor incidents.",
        ]
    );

    let mut both = vec!["eve@example.com".to_string(), PHONE.to_string()];
    both.sort();
    let critical = (TriggeredRecordKind::Incident, "Critical");
    let pages = world.page(critical.0, critical.1, eve).await?;
    assert_eq!(pages, (both, Vec::new()));
    Ok(())
}
